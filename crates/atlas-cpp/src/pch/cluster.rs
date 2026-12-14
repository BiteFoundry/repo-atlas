//! Opt-in agglomerative macro-isolated cluster PCH selection (`--fast-pch` / `[cpp] fast_pch`).
use super::prefix::{directive, guard_macro, include_literal, lines, valid_header};
use super::{BTreeMap, BTreeSet, HashMap, Path, PathBuf, Scope, Unit};
use std::collections::{BinaryHeap, HashSet};

const MAX_CLUSTERS: usize = 8;
const MIN_CLUSTER_UNITS: usize = 3;
const MIN_CLUSTER_BYTES: usize = 64 * 1024;
/// Fixed header-byte equivalent cost of compiling/loading one extra cluster PCH slot.
const PCH_SLOT_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct ClusterPlan {
    pub(super) text: String,
    pub(super) matches: Vec<usize>,
}

#[derive(Default)]
struct FileScan {
    size: usize,
    guard: Option<Option<String>>,
    uncond_local: Vec<String>,
    all_local: Vec<String>,
    defines: BTreeSet<String>,
    undefs: BTreeSet<String>,
    tested: BTreeSet<String>,
    has_macro_before_include: bool,
    has_computed_include: bool,
}

fn is_skip_ident(ident: &str) -> bool {
    ident.starts_with("__")
        || matches!(
            ident,
            "defined"
                | "and"
                | "or"
                | "not"
                | "bitand"
                | "bitor"
                | "xor"
                | "compl"
                | "true"
                | "false"
        )
}

fn collect_idents(expr: &str, out: &mut BTreeSet<String>) {
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &expr[start..i];
            if !is_skip_ident(ident) {
                out.insert(ident.to_owned());
            }
        } else {
            i += 1;
        }
    }
}

fn first_ident(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if b.is_empty() || !(b[0].is_ascii_alphabetic() || b[0] == b'_') {
        return None;
    }
    let len = b
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
        .count();
    Some(&s[..len])
}

fn scan_directives(source: &str, is_unit: bool, guard: &Option<Option<String>>) -> FileScan {
    let joined = source.replace("\\\r\n", "").replace("\\\n", "");
    let mut scan = FileScan {
        size: source.len(),
        guard: guard.clone(),
        ..FileScan::default()
    };
    let guard_name = guard.as_ref().and_then(|g| g.as_deref());
    let mut depth = 0usize;
    let mut seen_macro_since_top = false;
    let skip_lines = match (is_unit, guard) {
        (false, Some(Some(_))) => 2,
        (false, Some(None)) => 1,
        _ => 0,
    };
    for line in lines(&joined).skip(skip_lines) {
        let Some(d) = directive(&line) else { continue };
        let name = d.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap();
        let arg = d[name.len()..].trim_ascii();
        match name {
            "include" => {
                if seen_macro_since_top && is_unit {
                    scan.has_macro_before_include = true;
                }
                match include_literal(&line) {
                    Some((true, lit)) => {
                        let inner = lit[1..lit.len() - 1].to_owned();
                        if depth == 0 {
                            scan.uncond_local.push(inner.clone());
                        }
                        scan.all_local.push(inner);
                    }
                    Some((false, _)) => {}
                    None => scan.has_computed_include = true,
                }
            }
            "define" => {
                seen_macro_since_top = true;
                if let Some(id) = first_ident(arg)
                    && Some(id) != guard_name
                {
                    scan.defines.insert(id.to_owned());
                }
            }
            "undef" => {
                seen_macro_since_top = true;
                if let Some(id) = first_ident(arg) {
                    scan.undefs.insert(id.to_owned());
                }
            }
            "if" | "ifdef" | "ifndef" => {
                depth += 1;
                collect_idents(arg, &mut scan.tested);
            }
            "elif" => collect_idents(arg, &mut scan.tested),
            "endif" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    scan
}

fn scan_file(path: &Path, is_unit: bool, scope: &Scope) -> Option<FileScan> {
    let src = scope.read_to_string(path).ok()?;
    let guard = (!is_unit).then(|| guard_macro(&src)).flatten();
    Some(scan_directives(&src, is_unit, &guard))
}

fn cmd_macros(args: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let val = if arg == "-D" || arg == "-U" {
            it.next().map(String::as_str)
        } else {
            arg.strip_prefix("-D").or_else(|| arg.strip_prefix("-U"))
        };
        if let Some(v) = val.and_then(|s| s.split('=').next())
            && !v.is_empty()
        {
            out.insert(v.to_owned());
        }
    }
    out
}

fn resolve_local(from: &Path, inc: &str, dirs: &[PathBuf], scope: &Scope) -> Option<PathBuf> {
    std::iter::once(from.parent()?.to_path_buf())
        .chain(dirs.iter().cloned())
        .map(|d| d.join(inc))
        .find(|p| scope.exists(p))
        .map(|p| scope.normalize(&p))
}

fn resolves_via_dirs(inc: &str, target: &Path, dirs: &[PathBuf], scope: &Scope) -> bool {
    dirs.iter()
        .map(|d| d.join(inc))
        .find(|p| scope.exists(p))
        .is_some_and(|p| scope.normalize(&p) == target)
}

struct GroupGraph {
    scans: HashMap<PathBuf, FileScan>,
    uncond_deps: HashMap<PathBuf, BTreeSet<PathBuf>>,
    all_deps: HashMap<PathBuf, BTreeSet<PathBuf>>,
    spellings: HashMap<PathBuf, BTreeMap<String, usize>>,
    eligible_tus: Vec<(usize, BTreeSet<PathBuf>)>,
    all_headers: BTreeSet<PathBuf>,
}

impl GroupGraph {
    fn explore_header(&mut self, h: &Path, dirs: &[PathBuf], scope: &Scope) {
        if self.uncond_deps.contains_key(h) {
            return;
        }
        let scan = match scan_file(h, false, scope) {
            Some(s) => s,
            None => {
                self.uncond_deps.insert(h.to_path_buf(), BTreeSet::new());
                self.all_deps.insert(h.to_path_buf(), BTreeSet::new());
                return;
            }
        };
        let mut u_deps = BTreeSet::new();
        for inc in &scan.uncond_local {
            if let Some(r) = resolve_local(h, inc, dirs, scope)
                && r != h
            {
                *self
                    .spellings
                    .entry(r.clone())
                    .or_default()
                    .entry(inc.clone())
                    .or_insert(0) += 1;
                u_deps.insert(r);
            }
        }
        let mut a_deps = u_deps.clone();
        for inc in &scan.all_local {
            if let Some(r) = resolve_local(h, inc, dirs, scope)
                && r != h
            {
                *self
                    .spellings
                    .entry(r.clone())
                    .or_default()
                    .entry(inc.clone())
                    .or_insert(0) += 1;
                a_deps.insert(r);
            }
        }
        let next: Vec<PathBuf> = a_deps.iter().cloned().collect();
        self.scans.insert(h.to_path_buf(), scan);
        self.uncond_deps.insert(h.to_path_buf(), u_deps);
        self.all_deps.insert(h.to_path_buf(), a_deps);
        for d in next {
            self.explore_header(&d, dirs, scope);
        }
    }

    fn closure(&self, roots: &BTreeSet<PathBuf>, use_all: bool) -> BTreeSet<PathBuf> {
        let map = if use_all {
            &self.all_deps
        } else {
            &self.uncond_deps
        };
        let mut vis = roots.clone();
        let mut stack: Vec<PathBuf> = roots.iter().cloned().collect();
        while let Some(x) = stack.pop() {
            if let Some(deps) = map.get(&x) {
                for d in deps {
                    if vis.insert(d.clone()) {
                        stack.push(d.clone());
                    }
                }
            }
        }
        vis
    }

    fn best_spelling(&self, h: &Path) -> Option<String> {
        self.spellings
            .get(h)?
            .iter()
            .max_by(|(ka, va), (kb, vb)| va.cmp(vb).then_with(|| kb.cmp(ka)))
            .map(|(k, _)| k.clone())
    }
}

fn build_graph(
    units: &[Unit],
    indices: &[usize],
    dirs: &[PathBuf],
    cmd_defs: &BTreeSet<String>,
    scope: &Scope,
) -> GroupGraph {
    let mut g = GroupGraph {
        scans: HashMap::new(),
        uncond_deps: HashMap::new(),
        all_deps: HashMap::new(),
        spellings: HashMap::new(),
        eligible_tus: Vec::new(),
        all_headers: BTreeSet::new(),
    };
    for &ui in indices {
        let path = scope.normalize(&units[ui].file);
        let Some(scan) = scan_file(&path, true, scope) else {
            continue;
        };
        let undefs_cmd = scan.undefs.iter().any(|m| cmd_defs.contains(m));
        let ok = !scan.has_macro_before_include && !scan.has_computed_include && !undefs_cmd;
        let mut direct = Vec::new();
        for inc in &scan.uncond_local {
            if let Some(r) = resolve_local(&path, inc, dirs, scope) {
                *g.spellings
                    .entry(r.clone())
                    .or_default()
                    .entry(inc.clone())
                    .or_insert(0) += 1;
                direct.push(r);
            }
        }
        g.scans.insert(path, scan);
        if !ok {
            continue;
        }
        let mut visited = BTreeSet::new();
        let mut stack = direct;
        while let Some(h) = stack.pop() {
            if visited.insert(h.clone()) {
                g.explore_header(&h, dirs, scope);
                if let Some(deps) = g.uncond_deps.get(&h) {
                    for d in deps {
                        if !visited.contains(d) {
                            stack.push(d.clone());
                        }
                    }
                }
            }
        }
        g.all_headers.extend(visited.iter().cloned());
        g.eligible_tus.push((ui, visited));
    }
    g
}

struct MacroIndex {
    /// Macro -> files that `#define` it (or `#undef` a macro defined by repo or CLI).
    definers: HashMap<String, HashSet<PathBuf>>,
    /// Macro -> files that test it in `#if`/`#ifdef`/`#ifndef`/`#elif`.
    testers: HashMap<String, HashSet<PathBuf>>,
}

fn build_macro_index(g: &GroupGraph, cmd_defs: &BTreeSet<String>) -> MacroIndex {
    let mut repo_defined: HashSet<String> = HashSet::new();
    for scan in g.scans.values() {
        for m in &scan.defines {
            repo_defined.insert(m.clone());
        }
    }
    let mut definers: HashMap<String, HashSet<PathBuf>> = HashMap::new();
    let mut testers: HashMap<String, HashSet<PathBuf>> = HashMap::new();
    for (path, scan) in &g.scans {
        for m in &scan.defines {
            definers.entry(m.clone()).or_default().insert(path.clone());
        }
        // Ignore pure-#undef Windows guards (`#undef DeleteFile`) that no repo file or CLI defines.
        for m in &scan.undefs {
            if repo_defined.contains(m) || cmd_defs.contains(m) {
                definers.entry(m.clone()).or_default().insert(path.clone());
            }
        }
        for m in &scan.tested {
            testers.entry(m.clone()).or_default().insert(path.clone());
        }
    }
    MacroIndex { definers, testers }
}

fn is_header_structurally_safe(h: &Path, g: &GroupGraph, dirs: &[PathBuf], scope: &Scope) -> bool {
    let Some(scan) = g.scans.get(h) else {
        return false;
    };
    if scan.guard.is_none() || scan.has_computed_include {
        return false;
    }
    let Some(spell) = g.best_spelling(h) else {
        return false;
    };
    if !resolves_via_dirs(&spell, h, dirs, scope) {
        return false;
    }
    let cl = g.closure(&BTreeSet::from([h.to_path_buf()]), true);
    cl.iter()
        .all(|dep| g.scans.get(dep).is_none_or(|ds| !ds.has_computed_include))
}

/// Returns `(direct_tu_headers, all_reachable_files)` for the TUs in one cluster.
fn cluster_scope(
    units: &[Unit],
    matches: &[usize],
    g: &GroupGraph,
    dirs: &[PathBuf],
    scope: &Scope,
) -> (HashSet<PathBuf>, HashSet<PathBuf>) {
    let mut direct = HashSet::new();
    let mut roots = BTreeSet::new();
    let mut files = HashSet::new();
    for &ui in matches {
        let p = scope.normalize(&units[ui].file);
        if let Some(scan) = g.scans.get(&p) {
            for inc in &scan.all_local {
                if let Some(r) = resolve_local(&p, inc, dirs, scope) {
                    direct.insert(r.clone());
                    roots.insert(r);
                }
            }
        }
        files.insert(p);
    }
    files.extend(g.closure(&roots, true));
    (direct, files)
}

fn filter_unguarded_direct(
    mut pool: BTreeSet<PathBuf>,
    direct_tu_hdrs: &HashSet<PathBuf>,
    g: &GroupGraph,
) -> BTreeSet<PathBuf> {
    // Any unguarded helper inside a hoisted header's closure must stay private to this cluster
    // (never directly included by any TU that will load this cluster's PCH).
    pool.retain(|h| {
        let cl = g.closure(&BTreeSet::from([h.clone()]), true);
        cl.iter().all(|dep| {
            g.scans
                .get(dep)
                .is_none_or(|ds| ds.guard.is_some() || !direct_tu_hdrs.contains(dep))
        })
    });
    pool
}

fn filter_macro_isolated(
    mut pool: BTreeSet<PathBuf>,
    cluster_files: &HashSet<PathBuf>,
    g: &GroupGraph,
    macros: &MacroIndex,
    cmd_defs: &BTreeSet<String>,
) -> BTreeSet<PathBuf> {
    let cl = g.closure(&pool, true);
    pool.retain(|h| {
        let h_cl = g.closure(&BTreeSet::from([h.clone()]), true);
        let fwd_ok = h_cl.iter().all(|x| {
            g.scans.get(x).is_none_or(|s| {
                s.tested.iter().all(|m| {
                    cmd_defs.contains(m)
                        || macros.definers.get(m).is_none_or(|defs| {
                            defs.iter()
                                .all(|d| !cluster_files.contains(d) || cl.contains(d))
                        })
                })
            })
        });
        let rev_ok = h_cl.iter().all(|x| {
            g.scans.get(x).is_none_or(|s| {
                s.defines.iter().all(|m| {
                    macros.testers.get(m).is_none_or(|ts| {
                        ts.iter()
                            .all(|t| !cluster_files.contains(t) || cl.contains(t))
                    })
                })
            })
        });
        fwd_ok && rev_ok
    });
    pool
}

#[derive(Clone)]
struct BitSet(Vec<u64>);

impl BitSet {
    fn new(n_bits: usize) -> Self {
        Self(vec![0; n_bits.div_ceil(64)])
    }
    fn set(&mut self, bit: usize) {
        self.0[bit / 64] |= 1u64 << (bit % 64);
    }
    fn intersect(&self, other: &Self) -> Self {
        Self(self.0.iter().zip(&other.0).map(|(a, b)| a & b).collect())
    }
    fn weighted_sum(&self, weights: &[usize]) -> usize {
        let mut sum = 0usize;
        for (word_idx, &w) in self.0.iter().enumerate() {
            let mut m = w;
            while m != 0 {
                let tz = m.trailing_zeros() as usize;
                sum += weights[word_idx * 64 + tz];
                m &= m - 1;
            }
        }
        sum
    }
    fn indices(&self) -> Vec<usize> {
        let mut out = Vec::new();
        for (word_idx, &w) in self.0.iter().enumerate() {
            let mut m = w;
            while m != 0 {
                let tz = m.trailing_zeros() as usize;
                out.push(word_idx * 64 + tz);
                m &= m - 1;
            }
        }
        out
    }
}

struct Node {
    count: usize,
    bits: BitSet,
    bytes: usize,
    members: Vec<usize>,
}

fn score(count: usize, bytes: usize) -> usize {
    count.saturating_sub(1).saturating_mul(bytes)
}

fn init_nodes(
    eligible: &[(usize, BTreeSet<PathBuf>)],
    headers: &[PathBuf],
    weights: &[usize],
) -> Vec<Node> {
    let idx_of: HashMap<&Path, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_path(), i))
        .collect();
    eligible
        .iter()
        .map(|(ui, hset)| {
            let mut bits = BitSet::new(headers.len());
            for h in hset {
                if let Some(&hi) = idx_of.get(h.as_path()) {
                    bits.set(hi);
                }
            }
            let bytes = bits.weighted_sum(weights);
            Node {
                count: 1,
                bits,
                bytes,
                members: vec![*ui],
            }
        })
        .collect()
}

fn push_merges(
    nid: usize,
    nodes: &[Node],
    alive: &[bool],
    weights: &[usize],
    heap: &mut BinaryHeap<(usize, usize, usize)>,
) {
    let cur = &nodes[nid];
    let new_val = score(cur.count, cur.bytes);
    for (k, &is_alive) in alive.iter().enumerate() {
        if !is_alive {
            continue;
        }
        let bk = cur.bits.intersect(&nodes[k].bits).weighted_sum(weights);
        if bk < MIN_CLUSTER_BYTES {
            continue;
        }
        let slot_bonus = if cur.count >= 2 && nodes[k].count >= 2 {
            PCH_SLOT_BYTES
        } else {
            0
        };
        let combined = score(cur.count + nodes[k].count, bk).saturating_add(slot_bonus);
        let prev = new_val + score(nodes[k].count, nodes[k].bytes);
        if combined > prev {
            heap.push((combined - prev, nid, k));
        }
    }
}

fn agglomerate(
    eligible: &[(usize, BTreeSet<PathBuf>)],
    headers: &[PathBuf],
    weights: &[usize],
) -> Vec<(usize, Vec<usize>, Vec<usize>)> {
    let mut nodes = init_nodes(eligible, headers, weights);
    let mut alive: Vec<bool> = vec![true; nodes.len()];
    let mut heap: BinaryHeap<(usize, usize, usize)> = BinaryHeap::new();
    for i in 0..nodes.len() {
        for j in (i + 1)..nodes.len() {
            let inter_b = nodes[i]
                .bits
                .intersect(&nodes[j].bits)
                .weighted_sum(weights);
            if inter_b > 0 {
                heap.push((inter_b, i, j));
            }
        }
    }
    while let Some((delta, i, j)) = heap.pop() {
        if delta == 0 || !alive[i] || !alive[j] {
            continue;
        }
        alive[i] = false;
        alive[j] = false;
        let inter = nodes[i].bits.intersect(&nodes[j].bits);
        let bytes = inter.weighted_sum(weights);
        let count = nodes[i].count + nodes[j].count;
        let mut members = nodes[i].members.clone();
        members.extend_from_slice(&nodes[j].members);
        let nid = nodes.len();
        nodes.push(Node {
            count,
            bits: inter,
            bytes,
            members,
        });
        push_merges(nid, &nodes, &alive, weights, &mut heap);
        alive.push(true);
    }
    let mut out: Vec<(usize, Vec<usize>, Vec<usize>)> = nodes
        .into_iter()
        .enumerate()
        .filter(|(i, n)| alive[*i] && n.count >= MIN_CLUSTER_UNITS && n.bytes >= MIN_CLUSTER_BYTES)
        .map(|(_, mut n)| {
            n.members.sort_unstable();
            (score(n.count, n.bytes), n.members, n.bits.indices())
        })
        .collect();
    out.sort_by_key(|(sv, m, _)| (std::cmp::Reverse(*sv), m.first().copied().unwrap_or(0)));
    out.truncate(MAX_CLUSTERS);
    out
}

pub(super) fn select_clusters(
    units: &[Unit],
    indices: &[usize],
    dirs: &[PathBuf],
    args: &[String],
    scope: &Scope,
) -> Vec<ClusterPlan> {
    if indices.len() < MIN_CLUSTER_UNITS {
        return Vec::new();
    }
    let cmd_defs = cmd_macros(args);
    let g = build_graph(units, indices, dirs, &cmd_defs, scope);
    if g.eligible_tus.len() < MIN_CLUSTER_UNITS {
        return Vec::new();
    }
    let macros = build_macro_index(&g, &cmd_defs);
    let structural: BTreeSet<PathBuf> = g
        .all_headers
        .iter()
        .filter(|h| is_header_structurally_safe(h, &g, dirs, scope))
        .cloned()
        .collect();
    if structural.is_empty() {
        return Vec::new();
    }
    let headers: Vec<PathBuf> = structural.iter().cloned().collect();
    let weights: Vec<usize> = headers
        .iter()
        .map(|h| g.scans.get(h).map_or(0, |s| s.size))
        .collect();
    let raw_clusters = agglomerate(&g.eligible_tus, &headers, &weights);
    let mut plans = Vec::new();
    for (_, matches, h_idxs) in raw_clusters {
        let cluster_set: BTreeSet<PathBuf> = h_idxs.iter().map(|&hi| headers[hi].clone()).collect();
        let (c_direct, c_files) = cluster_scope(units, &matches, &g, dirs, scope);
        let priv_ok = filter_unguarded_direct(cluster_set, &c_direct, &g);
        let isolated = filter_macro_isolated(priv_ok, &c_files, &g, &macros, &cmd_defs);
        let kept_bytes: usize = isolated
            .iter()
            .map(|h| g.scans.get(h).map_or(0, |s| s.size))
            .sum();
        if kept_bytes < MIN_CLUSTER_BYTES {
            continue;
        }
        // Minimal root headers: those not unconditionally included by another header in `isolated`.
        let mut depended: HashSet<&Path> = HashSet::new();
        for h in &isolated {
            if let Some(deps) = g.uncond_deps.get(h) {
                for d in deps {
                    if isolated.contains(d) {
                        depended.insert(d.as_path());
                    }
                }
            }
        }
        let mut root_spells: Vec<String> = isolated
            .iter()
            .filter(|h| !depended.contains(h.as_path()))
            .filter_map(|h| g.best_spelling(h))
            .map(|sp| format!("\"{sp}\""))
            .filter(|quoted| valid_header(quoted, units, &matches, dirs, scope))
            .collect();
        root_spells.sort();
        root_spells.dedup();
        if root_spells.is_empty() {
            continue;
        }
        let text = root_spells
            .into_iter()
            .map(|h| format!("#include {h}\n"))
            .collect();
        plans.push(ClusterPlan { text, matches });
    }
    plans
}
