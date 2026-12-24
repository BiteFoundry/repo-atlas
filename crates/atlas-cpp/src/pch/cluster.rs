//! Opt-in agglomerative macro-isolated cluster PCH selection (`--fast-pch` / `[cpp] fast_pch`).
use super::prefix::{directive, guard_macro, include_literal, valid_header};
use super::{BTreeMap, BTreeSet, HashMap, Path, PathBuf, Scope, SearchDirs, Unit};
use std::cell::OnceCell;
use std::collections::{BinaryHeap, HashSet};

/// At least so many cluster PCHs may build for a group; a larger group may have more
/// ([`max_clusters`]).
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
    /// `"x.h"` and `<x.h>` includes outside any `#if`, in order
    uncond_local: Vec<String>,
    /// every `"x.h"` and `<x.h>` include outside `#if 0`, in order
    all_local: Vec<String>,
    defines: BTreeSet<String>,
    undefs: BTreeSet<String>,
    tested: BTreeSet<String>,
    has_macro_before_include: bool,
    has_computed_include: bool,
    /// what the standard headers it includes, found in no search folder, add to its size
    stl: usize,
}

/// At most so many cluster PCHs for a group of `units`: one per 32 units, and no fewer than
/// [`MAX_CLUSTERS`].
fn max_clusters(units: usize) -> usize {
    MAX_CLUSTERS.max(units / 32)
}

/// Roughly what a standard header no search folder holds preprocesses to: no file gives its size.
fn builtin_weight(lit: &str) -> usize {
    const K: usize = 1024;
    match &lit[1..lit.len() - 1] {
        "cassert" | "assert.h" => 0,
        "regex" | "iostream" | "filesystem" | "format" | "ranges" | "future" | "random" => 1024 * K,
        "string" | "map" | "set" | "unordered_map" | "unordered_set" | "functional" | "memory"
        | "algorithm" | "sstream" | "fstream" | "thread" | "mutex" | "chrono" | "variant" => {
            512 * K
        }
        name if !name.contains('.') => 128 * K,
        _ => 0,
    }
}

/// The directive lines of `source` in one pass over its bytes: a comment is a space (a line it
/// spans goes on after it), a backslash-newline joins two lines, a string or character literal is
/// kept whole.
pub(super) fn directive_lines(source: &str) -> Vec<String> {
    let b = source.as_bytes();
    let (mut out, mut line, mut i) = (Vec::new(), Vec::new(), 0);
    while i < b.len() {
        let rest = &b[i..];
        i += match rest {
            [b'\\', b'\n', ..] => 2,
            [b'\\', b'\r', b'\n', ..] => 3,
            [b'/', b'/', ..] => comment_end(rest),
            [b'/', b'*', ..] => {
                line.push(b' ');
                let close = rest.windows(2).skip(2).position(|w| w == b"*/");
                close.map_or(rest.len(), |p| p + 4)
            }
            [q @ (b'"' | b'\''), ..] => {
                let end = literal_end(rest, *q);
                line.extend_from_slice(&rest[..end]);
                end
            }
            [b'\n', ..] => {
                directive_line(&mut line, &mut out);
                1
            }
            _ => {
                line.push(rest[0]);
                1
            }
        };
    }
    directive_line(&mut line, &mut out);
    out
}

/// Where the line comment that starts `rest` ends: at a newline no backslash joins on.
fn comment_end(rest: &[u8]) -> usize {
    let mut end = 2;
    while let Some(n) = rest[end..].iter().position(|&c| c == b'\n') {
        let at = end + n;
        if !rest[..at].ends_with(b"\\") && !rest[..at].ends_with(b"\\\r") {
            return at;
        }
        end = at + 1;
    }
    rest.len()
}

/// The length of the literal quoted by `q` that starts `rest`: to its closing quote, or to the
/// end of the line without one.
fn literal_end(rest: &[u8], q: u8) -> usize {
    let mut j = 1;
    while j < rest.len() {
        match rest[j] {
            b'\\' => j += 2,
            b'\n' => return j,
            c if c == q => return j + 1,
            _ => j += 1,
        }
    }
    rest.len()
}

fn directive_line(line: &mut Vec<u8>, out: &mut Vec<String>) {
    if line.trim_ascii_start().starts_with(b"#") {
        out.push(String::from_utf8_lossy(line).into_owned());
    }
    line.clear();
}

fn is_skip_ident(ident: &str) -> bool {
    matches!(
        ident,
        "defined" | "and" | "or" | "not" | "bitand" | "bitor" | "xor" | "compl" | "true" | "false"
    )
}

/// What clang itself defines and no header does: an include it does not find here does not decide
/// them.
const PREDEFINED: [&str; 18] = [
    "__cplusplus",
    "__clang__",
    "__clang_major__",
    "__GNUC__",
    "__GNUC_MINOR__",
    "_MSC_VER",
    "_WIN32",
    "_WIN64",
    "__linux__",
    "__APPLE__",
    "__x86_64__",
    "__aarch64__",
    "__has_include",
    "__has_attribute",
    "__has_builtin",
    "__has_feature",
    "__has_extension",
    "__has_cpp_attribute",
];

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

/// `#if` nesting, and the depth of the `#if 0` whose lines are never compiled.
#[derive(Default)]
struct Nesting {
    depth: usize,
    dead: Option<usize>,
}

impl Nesting {
    /// Follows directive `name`; whether it and the lines after it can be compiled.
    fn live(&mut self, name: &str, arg: &str) -> bool {
        match name {
            "if" | "ifdef" | "ifndef" => {
                self.depth += 1;
                if self.dead.is_none() && name == "if" && arg == "0" {
                    self.dead = Some(self.depth);
                }
            }
            "elif" | "else" if self.dead == Some(self.depth) => self.dead = None,
            "endif" => {
                if self.dead == Some(self.depth) {
                    self.dead = None;
                }
                self.depth = self.depth.saturating_sub(1);
            }
            _ => {}
        }
        self.dead.is_none()
    }
}

fn scan_directives(source: &str, is_unit: bool, guard: &Option<Option<String>>) -> FileScan {
    let mut scan = FileScan {
        size: source.len(),
        guard: guard.clone(),
        ..FileScan::default()
    };
    let guard_name = guard.as_ref().and_then(|g| g.as_deref());
    let mut nest = Nesting::default();
    let mut seen_macro_since_top = false;
    let skip_lines = match (is_unit, guard) {
        (false, Some(Some(_))) => 2,
        (false, Some(None)) => 1,
        _ => 0,
    };
    for line in directive_lines(source).into_iter().skip(skip_lines) {
        let Some(d) = directive(&line) else { continue };
        let name = d.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap();
        let arg = d[name.len()..].trim_ascii();
        if !nest.live(name, arg) {
            continue;
        }
        match name {
            "include" => {
                if seen_macro_since_top && is_unit {
                    scan.has_macro_before_include = true;
                }
                match include_literal(&line) {
                    Some((_, lit)) => {
                        if nest.depth == 0 {
                            scan.uncond_local.push(lit.clone());
                        }
                        scan.all_local.push(lit);
                    }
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
            "if" | "ifdef" | "ifndef" | "elif" => collect_idents(arg, &mut scan.tested),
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

/// Effective macro definitions left active after applying `-D` and `-U` in command-line order.
fn cmd_defined_macros(args: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let (define, val) = if arg == "-D" {
            (true, it.next().map(String::as_str))
        } else if arg == "-U" {
            (false, it.next().map(String::as_str))
        } else if let Some(v) = arg.strip_prefix("-D") {
            (true, Some(v))
        } else if let Some(v) = arg.strip_prefix("-U") {
            (false, Some(v))
        } else {
            continue;
        };
        if let Some(name) = val.and_then(|s| s.split('=').next())
            && !name.is_empty()
        {
            if define {
                out.insert(name.to_owned());
            } else {
                out.remove(name);
            }
        }
    }
    out
}

/// The macros the options `flags` (`-D`, `-U`) of `args` name.
fn cmd_macros(args: &[String], flags: &[&str]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let val = if flags.contains(&arg.as_str()) {
            it.next().map(String::as_str)
        } else {
            flags.iter().find_map(|f| arg.strip_prefix(f))
        };
        if let Some(v) = val.and_then(|s| s.split('=').next())
            && !v.is_empty()
        {
            out.insert(v.to_owned());
        }
    }
    out
}

fn resolve_local(from: &Path, lit: &str, dirs: &SearchDirs, scope: &Scope) -> Option<PathBuf> {
    dirs.places(Some(from), lit)
        .find(|p| scope.exists(p))
        .map(|p| scope.normalize(&p))
}

fn resolves_via_dirs(lit: &str, target: &Path, dirs: &SearchDirs, scope: &Scope) -> bool {
    dirs.places(None, lit)
        .find(|p| scope.exists(p))
        .is_some_and(|p| scope.normalize(&p) == target)
}

/// Whether `file` is an include found in no search folder, which [`GroupGraph::all_deps`] keeps in
/// its place as it is spelled.
fn unresolved(file: &Path) -> bool {
    matches!(file.as_os_str().as_encoded_bytes(), [b'"' | b'<', ..])
}

struct GroupGraph {
    scans: HashMap<PathBuf, FileScan>,
    /// the files each file includes, in include order
    uncond_deps: HashMap<PathBuf, Vec<PathBuf>>,
    /// the same with those in an `#if` and the [`unresolved`] ones
    all_deps: HashMap<PathBuf, Vec<PathBuf>>,
    spellings: HashMap<PathBuf, BTreeMap<String, usize>>,
    eligible_tus: Vec<(usize, BTreeSet<PathBuf>)>,
    all_headers: BTreeSet<PathBuf>,
}

impl GroupGraph {
    fn explore_header(&mut self, h: &Path, dirs: &SearchDirs, scope: &Scope) {
        if self.uncond_deps.contains_key(h) {
            return;
        }
        let mut scan = match scan_file(h, false, scope) {
            Some(s) => s,
            None => {
                self.uncond_deps.insert(h.to_path_buf(), Vec::new());
                self.all_deps.insert(h.to_path_buf(), Vec::new());
                return;
            }
        };
        scan.stl = (scan.uncond_local.iter())
            .filter(|l| l.starts_with('<') && resolve_local(h, l, dirs, scope).is_none())
            .map(|l| builtin_weight(l))
            .sum();
        let mut u_deps = self.resolve_all(h, &scan.uncond_local, dirs, scope);
        u_deps.retain(|d| !unresolved(d));
        let a_deps = self.resolve_all(h, &scan.all_local, dirs, scope);
        let next = a_deps.clone();
        self.scans.insert(h.to_path_buf(), scan);
        self.uncond_deps.insert(h.to_path_buf(), u_deps);
        self.all_deps.insert(h.to_path_buf(), a_deps);
        for d in next.iter().filter(|d| !unresolved(d)) {
            self.explore_header(d, dirs, scope);
        }
    }

    /// The files `incs` of `from` name, once each in include order, [`unresolved`] ones too; each
    /// spelling of a file counted.
    fn resolve_all(
        &mut self,
        from: &Path,
        incs: &[String],
        dirs: &SearchDirs,
        scope: &Scope,
    ) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for inc in incs {
            let found = resolve_local(from, inc, dirs, scope);
            if found.as_deref() == Some(from) {
                continue;
            }
            if let Some(r) = &found {
                let spellings = self.spellings.entry(r.clone()).or_default();
                *spellings.entry(inc.clone()).or_insert(0) += 1;
            }
            let r = found.unwrap_or_else(|| inc.into());
            if !out.contains(&r) {
                out.push(r);
            }
        }
        out
    }

    /// `h` and what it includes, depth first in include order, each the first time it is seen.
    fn preorder(&self, h: &Path, seen: &mut HashSet<PathBuf>, order: &mut Vec<PathBuf>) {
        if !seen.insert(h.to_path_buf()) {
            return;
        }
        order.push(h.to_path_buf());
        for d in self.all_deps.get(h).into_iter().flatten() {
            self.preorder(d, seen, order);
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

    /// What `h` weighs in a PCH: its size and that of the standard headers it includes.
    fn weight(&self, h: &Path) -> usize {
        self.scans.get(h).map_or(0, |s| s.size + s.stl)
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
    dirs: &SearchDirs,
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
        let mut direct = g.resolve_all(&path, &scan.uncond_local, dirs, scope);
        direct.retain(|d| !unresolved(d));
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
    /// The macros of the command's `-D` options.
    given: BTreeSet<String>,
}

fn build_macro_index(
    g: &GroupGraph,
    cmd_defs: &BTreeSet<String>,
    given: BTreeSet<String>,
) -> MacroIndex {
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
    MacroIndex {
        definers,
        testers,
        given,
    }
}

fn is_header_structurally_safe(h: &Path, g: &GroupGraph, dirs: &SearchDirs, scope: &Scope) -> bool {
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

/// Returns `(direct_tu_headers, all_reachable_files)` for the TUs in one cluster, the files in the
/// order the units first include them.
fn cluster_scope(
    units: &[Unit],
    matches: &[usize],
    g: &GroupGraph,
    dirs: &SearchDirs,
    scope: &Scope,
) -> (HashSet<PathBuf>, Vec<PathBuf>) {
    let mut direct = HashSet::new();
    let (mut seen, mut files) = (HashSet::new(), Vec::new());
    for &ui in matches {
        let p = scope.normalize(&units[ui].file);
        if let Some(scan) = g.scans.get(&p) {
            for inc in &scan.all_local {
                if let Some(r) = resolve_local(&p, inc, dirs, scope) {
                    direct.insert(r.clone());
                    g.preorder(&r, &mut seen, &mut files);
                }
            }
        }
        if seen.insert(p.clone()) {
            files.push(p);
        }
    }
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

/// The place a unit first reads each of its files at, itself first.
struct UnitOrder {
    at: HashMap<PathBuf, usize>,
    /// the place of its first [`unresolved`] include
    unresolved: Option<usize>,
}

fn unit_orders(
    units: &[Unit],
    matches: &[usize],
    g: &GroupGraph,
    dirs: &SearchDirs,
    scope: &Scope,
) -> Vec<UnitOrder> {
    let order = |ui: usize| {
        let p = scope.normalize(&units[ui].file);
        let (mut seen, mut files) = (HashSet::from([p.clone()]), vec![p.clone()]);
        let scan = g.scans.get(&p);
        for inc in scan.into_iter().flat_map(|s| &s.all_local) {
            let r = resolve_local(&p, inc, dirs, scope).unwrap_or_else(|| inc.into());
            g.preorder(&r, &mut seen, &mut files);
        }
        UnitOrder {
            unresolved: files.iter().position(|f| unresolved(f)),
            at: files.into_iter().zip(0..).collect(),
        }
    };
    matches.iter().map(|&ui| order(ui)).collect()
}

/// `pool` without the headers whose macros a file of the cluster outside the PCH (and the base
/// PCH's files `base`) defines, `#undef`s or tests before them; again until nothing more goes,
/// as each header gone takes what only it included out of the PCH.
fn filter_macro_isolated<'o>(
    mut pool: BTreeSet<PathBuf>,
    base: &BTreeSet<PathBuf>,
    cluster_files: &HashSet<PathBuf>,
    g: &GroupGraph,
    macros: &MacroIndex,
    order: &dyn Fn() -> &'o [UnitOrder],
) -> BTreeSet<PathBuf> {
    loop {
        let before = pool.len();
        let mut cl = g.closure(&pool, true);
        cl.extend(base.iter().cloned());
        pool.retain(|h| macro_isolated(h, &cl, cluster_files, g, macros, order));
        if pool.len() == before {
            return pool;
        }
    }
}

/// Whether the macros `h` (with what it includes) tests are defined, and those it defines are
/// tested, only inside `cl`, outside the cluster, or in a header each unit reads after the file
/// that tests or defines them (`order`), which sees them as before; command-line macros count when
/// a cluster file `#undef`s or redefines them. Nor may a unit read an [`unresolved`] include, which
/// can define any macro, before a file that tests one neither `-D` nor a file of `cl` before it sets.
fn macro_isolated<'o>(
    h: &Path,
    cl: &BTreeSet<PathBuf>,
    cluster_files: &HashSet<PathBuf>,
    g: &GroupGraph,
    macros: &MacroIndex,
    order: &dyn Fn() -> &'o [UnitOrder],
) -> bool {
    // a unit reads itself first, so a unit file is never after
    let after = |f: &PathBuf, x: &Path| {
        (order().iter().map(|o| &o.at))
            .all(|o| o.get(f).is_none_or(|pf| o.get(x).is_some_and(|px| pf > px)))
    };
    let open = |m: &String, x: &Path| {
        let set = |o: &UnitOrder, px: usize| {
            let mut by = macros.definers.get(m).into_iter().flatten();
            by.any(|f| cl.contains(f) && o.at.get(f).is_some_and(|&pf| pf < px))
        };
        !macros.given.contains(m)
            && !PREDEFINED.contains(&m.as_str())
            && (order().iter()).any(|o| {
                let px = o.at.get(x).copied();
                px.is_some_and(|px| o.unresolved.is_some_and(|u| u < px) && !set(o, px))
            })
    };
    let inside = |files: &HashSet<PathBuf>, x: &Path| {
        (files.iter()).all(|f| !cluster_files.contains(f) || cl.contains(f) || after(f, x))
    };
    let h_cl = g.closure(&BTreeSet::from([h.to_path_buf()]), true);
    h_cl.iter()
        .filter_map(|x| Some((x, g.scans.get(x)?)))
        .all(|(x, s)| {
            (s.tested.iter())
                .all(|m| macros.definers.get(m).is_none_or(|fs| inside(fs, x)) && !open(m, x))
                && (s.defines.iter()).all(|m| macros.testers.get(m).is_none_or(|fs| inside(fs, x)))
        })
}

#[derive(Clone)]
pub(super) struct BitSet(Vec<u64>);

impl BitSet {
    pub(super) fn new(n_bits: usize) -> Self {
        Self(vec![0; n_bits.div_ceil(64)])
    }
    pub(super) fn set(&mut self, bit: usize) {
        self.0[bit / 64] |= 1u64 << (bit % 64);
    }
    pub(super) fn intersect(&self, other: &Self) -> Self {
        Self(self.0.iter().zip(&other.0).map(|(a, b)| a & b).collect())
    }
    pub(super) fn weighted_sum(&self, weights: &[usize]) -> usize {
        self.intersect_weighted_sum(self, weights)
    }
    /// `self.intersect(other).weighted_sum(weights)` without building the intersection.
    pub(super) fn intersect_weighted_sum(&self, other: &Self, weights: &[usize]) -> usize {
        let mut sum = 0usize;
        for (word_idx, (a, b)) in self.0.iter().zip(&other.0).enumerate() {
            let mut m = a & b;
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
        let bk = cur.bits.intersect_weighted_sum(&nodes[k].bits, weights);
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
                .intersect_weighted_sum(&nodes[j].bits, weights);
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
    out
}

/// The cluster PCHs for the units `indices`, on the PCH of the files `base` when there is one.
pub(super) fn select_clusters(
    units: &[Unit],
    indices: &[usize],
    dirs: &SearchDirs,
    args: &[String],
    scope: &Scope,
    base: &BTreeSet<PathBuf>,
) -> Vec<ClusterPlan> {
    if indices.len() < MIN_CLUSTER_UNITS {
        return Vec::new();
    }
    let cmd_defs = cmd_macros(args, &["-D", "-U"]);
    let g = build_graph(units, indices, dirs, &cmd_defs, scope);
    if g.eligible_tus.len() < MIN_CLUSTER_UNITS {
        return Vec::new();
    }
    let macros = build_macro_index(&g, &cmd_defs, cmd_defined_macros(args));
    let structural: BTreeSet<PathBuf> = g
        .all_headers
        .iter()
        .filter(|h| !base.contains(*h) && is_header_structurally_safe(h, &g, dirs, scope))
        .cloned()
        .collect();
    if structural.is_empty() {
        return Vec::new();
    }
    let headers: Vec<PathBuf> = structural.iter().cloned().collect();
    let weights: Vec<usize> = headers.iter().map(|h| g.weight(h)).collect();
    let raw_clusters = agglomerate(&g.eligible_tus, &headers, &weights);
    let mut plans = Vec::new();
    for (_, matches, h_idxs) in raw_clusters {
        let cluster_set: BTreeSet<PathBuf> = h_idxs.iter().map(|&hi| headers[hi].clone()).collect();
        let (c_direct, c_order) = cluster_scope(units, &matches, &g, dirs, scope);
        let c_files: HashSet<PathBuf> = c_order.iter().cloned().collect();
        let priv_ok = filter_unguarded_direct(cluster_set, &c_direct, &g);
        let orders = OnceCell::new();
        let order = || {
            orders
                .get_or_init(|| unit_orders(units, &matches, &g, dirs, scope))
                .as_slice()
        };
        let isolated = filter_macro_isolated(priv_ok, base, &c_files, &g, &macros, &order);
        let kept_bytes: usize = isolated.iter().map(|h| g.weight(h)).sum();
        if kept_bytes < MIN_CLUSTER_BYTES {
            continue;
        }
        let Some(text) = root_text(&isolated, &c_order, &g, units, &matches, dirs, scope) else {
            continue;
        };
        plans.push(ClusterPlan { text, matches });
        if plans.len() == max_clusters(indices.len()) {
            break;
        }
    }
    plans
}

/// The PCH text for `isolated`: an include of each header no other of them includes, in the
/// order the units first include them (`order`); none when no such header is validly spelled.
fn root_text(
    isolated: &BTreeSet<PathBuf>,
    order: &[PathBuf],
    g: &GroupGraph,
    units: &[Unit],
    matches: &[usize],
    dirs: &SearchDirs,
    scope: &Scope,
) -> Option<String> {
    let depended: HashSet<&PathBuf> = isolated
        .iter()
        .filter_map(|h| g.uncond_deps.get(h))
        .flatten()
        .filter(|d| isolated.contains(*d))
        .collect();
    let text: String = order
        .iter()
        .filter(|h| isolated.contains(*h) && !depended.contains(h))
        .filter_map(|h| g.best_spelling(h))
        .filter(|sp| valid_header(sp, units, matches, dirs.of(sp), scope))
        .map(|sp| format!("#include {sp}\n"))
        .collect();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_defined_macros_applies_d_and_u_in_order() {
        let args: Vec<String> = [
            "-DINT_MAX=9",
            "-UINT_MAX",
            "-UOTHER",
            "-DOTHER=1",
            "-D",
            "A",
            "-U",
            "A",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let defs = cmd_defined_macros(&args);
        assert!(!defs.contains("INT_MAX"));
        assert!(!defs.contains("A"));
        assert!(defs.contains("OTHER"));
    }
}
