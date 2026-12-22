//! Two atlases compared as call graphs (docs/DATA-SCHEMA.md 12장): which functions and edges were
//! added or removed, which bodies changed, and which functions kept their body while their direct
//! calls changed. Each atlas is read at its last snapshot. Nothing here does I/O.

use atlas_model::fx::{FxHashMap, FxHashSet};
use atlas_model::schema::{Atlas, CallSite, Confidence, Edge, EdgeKind, Function, SnapshotMeta};
use atlas_model::{History, Snapshot};
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphDiffOptions {
    /// a base function's symbol (USR) or id → the symbol or id it has in head
    pub renames: BTreeMap<String, String>,
    /// also check that the change is a refactoring (see [`graph_diff`])
    pub expect_refactor: bool,
}

/// Reached functions listed per command in `commands.reachabilityChanged`.
const SAMPLE: usize = 10;

/// Compare by the shared node numbers, then by the spelling of the kind. Numbers kept for every
/// edge have four bytes.
type NumberedEdge<'a> = (u32, u32, &'a Edge);

fn small(n: usize) -> u32 {
    u32::try_from(n).expect("fewer than 2^32 nodes and edges")
}

fn edge_key(&(from, to, e): &NumberedEdge<'_>) -> (u32, u32, &'static str) {
    (from, to, e.kind.as_str())
}

/// The declaration at the start of `code`, up to the body's `{`, on one line.
pub fn extract_signature(code: &str) -> String {
    let head = code.split('{').next().unwrap_or_default();
    head.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What [`compare_graphs`] found, ready to be written: the records stay in the two atlases, so a
/// line of the report costs a word or two until it is serialized. Fields are in the order of the JSON.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphDiff<'a> {
    base: Side<'a>,
    head: Side<'a>,
    common_file_count: usize,
    edge_metadata_changed: usize,
    functions: FunctionLists<'a>,
    edges: EdgeLists<'a>,
    commands: CommandLists<'a>,
    has_sem_hash: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    refactor_check: Option<RefactorCheck<'a>>,
}

impl GraphDiff<'_> {
    /// Whether the refactoring check ran and found a violation.
    pub fn refactor_failed(&self) -> bool {
        self.refactor_check.as_ref().is_some_and(|c| !c.ok)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Side<'a> {
    snapshot: &'a Option<SnapshotMeta>,
    commit: &'a str,
    function_count: usize,
    edge_count: usize,
    file_count: usize,
    crates: Vec<&'a str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FunctionLists<'a> {
    added: Vec<FunctionLine<'a>>,
    removed: Vec<FunctionLine<'a>>,
    body_changed: Vec<FunctionLine<'a>>,
    semantic_only: Vec<FunctionLine<'a>>,
    #[serde(flatten)]
    hashed: Option<HashLists<'a>>,
}

/// The lists that need `semHash` on both sides.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HashLists<'a> {
    sem_changed: Vec<FunctionLine<'a>>,
    dep_changed: Vec<FunctionLine<'a>>,
    cosmetic_only: Vec<FunctionLine<'a>>,
}

#[derive(Debug)]
struct FunctionLine<'a> {
    function: &'a Function,
    variants: usize,
}

impl Serialize for FunctionLine<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Fields<'a> {
            id: &'a str,
            name: &'a str,
            file: &'a str,
            line: u32,
            #[serde(skip_serializing_if = "Option::is_none")]
            variants: Option<usize>,
        }
        let f = self.function;
        Fields {
            id: &f.id,
            name: &f.name,
            file: &f.file,
            line: f.line,
            variants: (self.variants > 1).then_some(self.variants),
        }
        .serialize(s)
    }
}

#[derive(Debug, Serialize)]
struct EdgeLists<'a> {
    added: Vec<EdgeLine<'a>>,
    removed: Vec<EdgeLine<'a>>,
}

/// An edge as the report lists it: the record without its `cond` and `ctx`.
#[derive(Debug)]
struct EdgeLine<'a>(&'a Edge);

impl Serialize for EdgeLine<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Fields<'a> {
            from: &'a str,
            to: &'a str,
            kind: EdgeKind,
            #[serde(skip_serializing_if = "Option::is_none")]
            via: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            conf: Option<Confidence>,
            #[serde(skip_serializing_if = "Option::is_none")]
            sites: Option<&'a [CallSite]>,
            #[serde(skip_serializing_if = "Option::is_none")]
            candidates: Option<u32>,
        }
        // Every field by name: a new one has to be listed here or left out on purpose.
        let Edge {
            from,
            to,
            kind,
            cond: _,
            via,
            conf,
            ctx: _,
            sites,
            candidates,
        } = self.0;
        Fields {
            from,
            to,
            kind: *kind,
            via: via.as_deref(),
            conf: *conf,
            sites: sites.as_deref(),
            candidates: *candidates,
        }
        .serialize(s)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandLists<'a> {
    added: Vec<&'a str>,
    removed: Vec<&'a str>,
    reachability_changed: Vec<ReachChange<'a>>,
}

/// A command of both sides whose reach differs, with the first few functions of each difference.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReachChange<'a> {
    command: &'a str,
    added_count: usize,
    removed_count: usize,
    added: Vec<&'a str>,
    removed: Vec<&'a str>,
}

#[derive(Debug, Serialize)]
struct RefactorCheck<'a> {
    checked: &'static str,
    ok: bool,
    violations: Vec<Violation<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum Violation<'a> {
    Reach {
        from: &'a str,
        to: &'a str,
        only: &'static str,
    },
    Command(ReachChange<'a>),
}

/// Edges are already ordered by source. Each node's successors occupy a single slice.
struct Adjacent {
    offsets: Vec<u32>,
    targets: Vec<u32>,
}

fn adjacent(edges: &[NumberedEdge<'_>], nodes: usize, direct_only: bool) -> Adjacent {
    let mut offsets = Vec::with_capacity(nodes + 1);
    let mut targets = Vec::with_capacity(edges.len());
    for &(u, v, e) in edges {
        if !direct_only || e.conf.is_none() {
            offsets.resize(u as usize + 1, small(targets.len()));
            targets.push(v);
        }
    }
    offsets.resize(nodes + 1, small(targets.len()));
    Adjacent { offsets, targets }
}

impl Adjacent {
    fn walk(&self, start: usize, mut visit: impl FnMut(usize) -> bool) {
        let mut stack = vec![start];
        while let Some(u) = stack.pop() {
            let [from, to] = [u, u + 1].map(|i| self.offsets[i] as usize);
            for v in self.targets[from..to].iter().map(|&v| v as usize) {
                if visit(v) {
                    stack.push(v);
                }
            }
        }
    }

    /// Nodes one or more steps away, going on only through nodes allowed by `through`.
    fn reach(&self, start: usize, through: impl Fn(usize) -> bool) -> BTreeSet<usize> {
        let mut seen = BTreeSet::new();
        self.walk(start, |v| seen.insert(v) && through(v));
        seen
    }
}

/// Whether both sides have the hash and it differs.
fn differs(a: &Option<String>, b: &Option<String>) -> bool {
    a.is_some() && b.is_some() && a != b
}

struct Matches {
    of_base: Vec<Option<usize>>,
    of_head: Vec<Option<usize>>,
    b_variants: Vec<usize>,
    h_variants: Vec<usize>,
}

impl Matches {
    fn pairs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.of_base
            .iter()
            .enumerate()
            .filter_map(|(i, j)| j.map(|j| (i, j)))
    }
}

/// Most symbol/file keys have just one function per side.
#[derive(Default)]
enum Variants {
    #[default]
    Empty,
    One(usize),
    Many(Vec<usize>),
}

impl Variants {
    fn push(&mut self, i: usize) {
        match self {
            Self::Empty => *self = Self::One(i),
            Self::One(first) => *self = Self::Many(vec![*first, i]),
            Self::Many(indices) => indices.push(i),
        }
    }

    fn by_line(&mut self, functions: &[&Function]) -> &[usize] {
        match self {
            Self::Empty => &[],
            Self::One(i) => std::slice::from_ref(i),
            Self::Many(indices) => {
                indices.sort_by_key(|&i| functions[i].line);
                indices
            }
        }
    }
}

fn match_functions<'a>(bf: &[&'a Function], hf: &[&'a Function], o: &GraphDiffOptions) -> Matches {
    let (nb, nh) = (bf.len(), hf.len());

    // matching: of_base[i] is base function i's head function, of_head[j] the reverse
    let (mut of_base, mut of_head) = (vec![None; nb], vec![None; nh]);
    let (mut b_variants, mut h_variants) = (vec![0; nb], vec![0; nh]);
    for (i, f) in bf.iter().enumerate() {
        let to =
            (f.symbol.as_ref().and_then(|s| o.renames.get(s))).or_else(|| o.renames.get(&f.id));
        let found = to.and_then(|to| {
            (0..nh).find(|&j| {
                of_head[j].is_none() && (hf[j].id == *to || hf[j].symbol.as_ref() == Some(to))
            })
        });
        if let Some(j) = found {
            (of_base[i], of_head[j]) = (Some(j), Some(i));
        }
    }
    // by (symbol or id, file, crate), then what is left by (symbol, file) alone: a function whose
    // target, and with it its id, differs between two builds is still one function (A7)
    let mut groups: FxHashMap<_, [Variants; 2]> =
        FxHashMap::with_capacity_and_hasher(nb.max(nh), Default::default());
    for same_crate in [true, false] {
        let key = |f: &'a Function| match &f.symbol {
            Some(s) => Some((s.as_str(), f.file.as_str(), same_crate.then_some(&f.krate))),
            None => same_crate.then_some((f.id.as_str(), f.file.as_str(), Some(&f.krate))),
        };
        for (i, f) in bf.iter().enumerate().filter(|(i, _)| of_base[*i].is_none()) {
            if let Some(k) = key(f) {
                groups.entry(k).or_default()[0].push(i);
            }
        }
        for (j, f) in hf.iter().enumerate().filter(|(j, _)| of_head[*j].is_none()) {
            if let Some(k) = key(f) {
                groups.entry(k).or_default()[1].push(j);
            }
        }
        for (_, [mut bs, mut hs]) in groups.drain() {
            let (bs, hs) = (bs.by_line(bf), hs.by_line(hf));
            for (&i, &j) in bs.iter().zip(hs.iter()) {
                (of_base[i], of_head[j]) = (Some(j), Some(i));
            }
            let n = bs.len().max(hs.len());
            if n > 1 {
                bs.iter().for_each(|&i| b_variants[i] = n);
                hs.iter().for_each(|&j| h_variants[j] = n);
            }
        }
    }

    Matches {
        of_base,
        of_head,
        b_variants,
        h_variants,
    }
}

struct Numbered<'a> {
    ids: Vec<&'a str>,
    base_edges: Vec<NumberedEdge<'a>>,
    head_edges: Vec<NumberedEdge<'a>>,
    base_commands: BTreeMap<&'a str, usize>,
    head_commands: BTreeMap<&'a str, usize>,
}

fn number_graphs<'a>(
    b: &Snapshot<'a>,
    h: &Snapshot<'a>,
    bf: &[&'a Function],
    hf: &[&'a Function],
    of_head: &[Option<usize>],
) -> Numbered<'a> {
    let nb = bf.len();
    // nodes: a base function is its index, a head function its base function's or nb + its index,
    // any other id (an edge end that is no function) a number after those
    let mut ids: Vec<&str> = bf.iter().chain(hf).map(|f| f.id.as_str()).collect();
    let mut other: FxHashMap<&str, usize> = FxHashMap::default();
    let mut side = |s: &Snapshot<'a>, head: bool| {
        let mut number = |id: &'a str| {
            if let Some(i) = s.functions.get_index_of(id) {
                if head {
                    of_head[i].unwrap_or(nb + i)
                } else {
                    i
                }
            } else {
                *other.entry(id).or_insert_with(|| {
                    ids.push(id);
                    ids.len() - 1
                })
            }
        };
        let mut edges = Vec::with_capacity(s.edges.values().map(Vec::len).sum());
        for list in s.edges.values() {
            let Some(first) = list.first() else { continue };
            let from = small(number(&first.from));
            let start = edges.len();
            for &e in list {
                edges.push((from, small(number(&e.to)), e));
            }
            edges[start..].sort_by_key(edge_key);
        }
        // The sources mostly come in the order of their numbers, so with each list in order the
        // whole nearly is. Stable sorting keeps the first snapshot record for duplicate keys.
        edges.sort_by_key(edge_key);
        edges.dedup_by_key(|e| edge_key(e));
        let roots = s
            .commands
            .iter()
            .map(|c| (c.id.as_str(), number(&c.root)))
            .collect();
        (edges, roots)
    };

    let (base_edges, base_commands) = side(b, false);
    let (head_edges, head_commands) = side(h, true);
    Numbered {
        ids,
        base_edges,
        head_edges,
        base_commands,
        head_commands,
    }
}

impl<'a> Numbered<'a> {
    // per command of both sides: what its reach gained and lost, over the edges of adj and the
    // nodes keep passes
    fn reach_changes(
        &self,
        ba: &Adjacent,
        ha: &Adjacent,
        keep: &dyn Fn(&usize) -> bool,
    ) -> Vec<ReachChange<'a>> {
        let (bc, hc, ids) = (&self.base_commands, &self.head_commands, &self.ids);
        let mut out = Vec::new();
        // Each bit records a visit on one side. Reset only the nodes reached by this command.
        let mut seen = vec![0u8; ids.len()];
        let mut visited = Vec::new();
        let (mut added, mut removed) = (Vec::new(), Vec::new());
        for (&command, &br) in bc {
            let Some(&hr) = hc.get(command) else { continue };
            for (adj, root, bit) in [(ba, br, 1), (ha, hr, 2)] {
                let mut visit = |v: usize| {
                    if seen[v] == 0 {
                        visited.push(v);
                    }
                    let fresh = seen[v] & bit == 0;
                    seen[v] |= bit;
                    fresh
                };
                visit(root);
                adj.walk(root, visit);
            }
            added.clear();
            removed.clear();
            for n in visited.drain(..) {
                match std::mem::take(&mut seen[n]) {
                    1 if keep(&n) => removed.push(n),
                    2 if keep(&n) => added.push(n),
                    _ => {}
                }
            }
            let sample = |nodes: &mut [usize]| {
                let first = if nodes.len() > SAMPLE {
                    nodes.select_nth_unstable(SAMPLE).0
                } else {
                    nodes
                };
                first.sort_unstable();
                first.iter().map(|&n| ids[n]).collect::<Vec<_>>()
            };
            if !added.is_empty() || !removed.is_empty() {
                out.push(ReachChange {
                    command,
                    added_count: added.len(),
                    removed_count: removed.len(),
                    added: sample(&mut added),
                    removed: sample(&mut removed),
                });
            }
        }
        out
    }

    fn refactor_check(&self, matches: &Matches) -> RefactorCheck<'a> {
        let ids = &self.ids;
        let of_base = &matches.of_base;
        let (nb, nh) = (of_base.len(), matches.of_head.len());
        let gone = |n: usize| n < nb && of_base[n].is_none();
        let new = |n: usize| (nb..nb + nh).contains(&n);
        let kept = |n: &usize| !gone(*n) && !new(*n);
        let (ba, ha) = (
            adjacent(&self.base_edges, ids.len(), true),
            adjacent(&self.head_edges, ids.len(), true),
        );
        let mut violations = Vec::new();
        for u in matches.pairs().map(|(i, _)| i) {
            let was: BTreeSet<usize> = ba.reach(u, gone).into_iter().filter(kept).collect();
            let now: BTreeSet<usize> = ha.reach(u, new).into_iter().filter(kept).collect();
            for v in was.symmetric_difference(&now) {
                let only = if was.contains(v) { "base" } else { "head" };
                violations.push(Violation::Reach {
                    from: ids[u],
                    to: ids[*v],
                    only,
                });
            }
        }
        let commands = self.reach_changes(&ba, &ha, &kept);
        violations.extend(commands.into_iter().map(Violation::Command));
        RefactorCheck {
            checked: "call-graph (direct edges)",
            ok: violations.is_empty(),
            violations,
        }
    }
}

#[derive(Default)]
struct EdgeDiff<'a> {
    added: Vec<EdgeLine<'a>>,
    removed: Vec<EdgeLine<'a>>,
    metadata_changed: usize,
    touched: Vec<bool>,
}

/// Merge the ordered edge lists once. A switch between inferred and direct counts
/// as a metadata change and also affects both endpoints' direct neighborhoods.
fn edges_only<'a>(
    mut base: &[NumberedEdge<'a>],
    mut head: &[NumberedEdge<'a>],
    nodes: usize,
) -> EdgeDiff<'a> {
    use std::cmp::Ordering;
    let mut diff = EdgeDiff {
        touched: vec![false; nodes],
        ..EdgeDiff::default()
    };
    while !base.is_empty() || !head.is_empty() {
        let order = match (base.first(), head.first()) {
            (Some(b), Some(h)) => edge_key(b).cmp(&edge_key(h)),
            (Some(_), None) => Ordering::Less,
            _ => Ordering::Greater,
        };
        let (u, v, changed) = match order {
            Ordering::Less => {
                let (u, v, e) = base[0];
                base = &base[1..];
                diff.removed.push(EdgeLine(e));
                (u, v, e.conf.is_none())
            }
            Ordering::Greater => {
                let (u, v, e) = head[0];
                head = &head[1..];
                diff.added.push(EdgeLine(e));
                (u, v, e.conf.is_none())
            }
            Ordering::Equal => {
                let (u, v, e) = base[0];
                let g = head[0].2;
                base = &base[1..];
                head = &head[1..];
                if (e.conf, &e.via, &e.ctx) != (g.conf, &g.via, &g.ctx) {
                    diff.metadata_changed += 1;
                }
                (u, v, e.conf.is_none() != g.conf.is_none())
            }
        };
        if changed {
            diff.touched[u as usize] = true;
            diff.touched[v as usize] = true;
        }
    }
    diff
}

/// `head` against `base`. Functions are matched by `renames`, then by (symbol or id, file, crate),
/// then by (symbol, file); several records of one key (build variants) pair in line order. An edge is its (from, to, kind);
/// a change of `conf`, `via` or `ctx` alone is only counted. `semanticOnly` lists the functions with
/// the same body hash whose direct (not inferred) edges in or out changed.
///
/// `hasSemHash` says whether some matched pair has `semHash` on both sides (C/C++ atlases of
/// stage 3). Then `functions` also lists `semChanged` (the `semHash` differs), `depChanged` (the
/// `depHash` differs: a callee's signature or a referenced type, macro, field or global changed)
/// and `cosmeticOnly` (the body hash differs while `semHash` is equal and `depHash` does not differ).
///
/// With `expect_refactor`, `refactorCheck` says whether every matched function reaches the same
/// matched functions over direct edges once the paths through removed (base) or added (head)
/// functions are contracted, and whether each command still reaches the same matched functions.
pub fn graph_diff(base: &Atlas, head: &Atlas, o: &GraphDiffOptions) -> Value {
    serde_json::to_value(compare_graphs(base, head, o)).expect("a report is plain JSON")
}

/// [`graph_diff`] before it is made into JSON, for a caller that writes it out once.
pub fn compare_graphs<'a>(base: &'a Atlas, head: &'a Atlas, o: &GraphDiffOptions) -> GraphDiff<'a> {
    let (b, h) = (
        History::new(base).into_last(),
        History::new(head).into_last(),
    );
    let bf: Vec<&'a Function> = b.functions.values().copied().collect();
    let hf: Vec<&'a Function> = h.functions.values().copied().collect();

    let matches = match_functions(&bf, &hf, o);
    let graph = number_graphs(&b, &h, &bf, &hf, &matches.of_head);
    let changes = edges_only(&graph.base_edges, &graph.head_edges, graph.ids.len());

    // A file has many functions: collecting would make room for one file each.
    let files = |fs: &[&'a Function]| {
        let mut files = FxHashSet::default();
        fs.iter().for_each(|f| _ = files.insert(f.file.as_str()));
        files
    };
    let (b_files, h_files) = (files(&bf), files(&hf));
    let nodes = graph.ids.len();
    let commands = CommandLists {
        added: only_in(&graph.head_commands, &graph.base_commands),
        removed: only_in(&graph.base_commands, &graph.head_commands),
        reachability_changed: graph.reach_changes(
            &adjacent(&graph.base_edges, nodes, false),
            &adjacent(&graph.head_edges, nodes, false),
            &|_| true,
        ),
    };
    let functions = function_lists(&bf, &hf, &matches, &changes.touched);
    GraphDiff {
        base: side(base, &b, b_files.len()),
        head: side(head, &h, h_files.len()),
        common_file_count: b_files.intersection(&h_files).count(),
        edge_metadata_changed: changes.metadata_changed,
        has_sem_hash: functions.hashed.is_some(),
        functions,
        edges: EdgeLists {
            added: changes.added,
            removed: changes.removed,
        },
        commands,
        refactor_check: o.expect_refactor.then(|| graph.refactor_check(&matches)),
    }
}

fn side<'a>(a: &'a Atlas, s: &Snapshot<'a>, file_count: usize) -> Side<'a> {
    Side {
        snapshot: &a.snapshot,
        commit: a.commits().last().map_or(&a.base.commit.sha, |c| &c.sha),
        function_count: s.functions.len(),
        edge_count: s.edges.values().map(Vec::len).sum(),
        file_count,
        crates: a.crates.iter().map(|c| c.id.as_str()).collect(),
    }
}

/// The commands of `a` that `b` does not have.
fn only_in<'a>(a: &BTreeMap<&'a str, usize>, b: &BTreeMap<&'a str, usize>) -> Vec<&'a str> {
    a.keys().filter(|c| !b.contains_key(*c)).copied().collect()
}

fn function_lists<'a>(
    bf: &[&'a Function],
    hf: &[&'a Function],
    matches: &Matches,
    touched: &[bool],
) -> FunctionLists<'a> {
    let unmatched = |fs: &[&'a Function], of: &[Option<usize>], variants: &[usize]| {
        (0..fs.len())
            .filter(|&i| of[i].is_none())
            .map(|i| FunctionLine {
                function: fs[i],
                variants: variants[i],
            })
            .collect()
    };
    let listed = |keep: &dyn Fn(&Function, &Function, usize) -> bool| -> Vec<FunctionLine<'a>> {
        (matches.pairs())
            .filter(|&(i, j)| keep(bf[i], hf[j], i))
            .map(|(_, j)| FunctionLine {
                function: hf[j],
                variants: matches.h_variants[j],
            })
            .collect()
    };
    let has_sem_hash = matches
        .pairs()
        .any(|(i, j)| bf[i].sem_hash.is_some() && hf[j].sem_hash.is_some());
    FunctionLists {
        added: unmatched(hf, &matches.of_head, &matches.h_variants),
        removed: unmatched(bf, &matches.of_base, &matches.b_variants),
        body_changed: listed(&|b, h, _| b.hash != h.hash),
        semantic_only: listed(&|b, h, i| touched[i] && b.hash == h.hash),
        hashed: has_sem_hash.then(|| HashLists {
            sem_changed: listed(&|b, h, _| differs(&b.sem_hash, &h.sem_hash)),
            dep_changed: listed(&|b, h, _| differs(&b.dep_hash, &h.dep_hash)),
            cosmetic_only: listed(&|b, h, _| {
                b.hash != h.hash
                    && b.sem_hash.is_some()
                    && b.sem_hash == h.sem_hash
                    && !differs(&b.dep_hash, &h.dep_hash)
            }),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Functions `(id, line, code)` in src/a.cc of crate app (the symbol is the id up to a `#`), edges
    /// `(from, to, inferred)` and one command per root.
    fn atlas(
        functions: &[(&str, u32, &str)],
        edges: &[(&str, &str, bool)],
        roots: &[&str],
    ) -> Atlas {
        let functions: Vec<Value> = (functions.iter())
            .map(|(id, line, code)| {
                json!({"id": id, "symbol": id.split('#').next(), "crate": "app", "name": id, "file": "src/a.cc",
                       "line": line, "code": code, "hash": atlas_model::hash::body_hash(code)})
            })
            .collect();
        let edges: Vec<Value> = (edges.iter())
            .map(|(from, to, inferred)| {
                let mut e = json!({"from": from, "to": to, "kind": "call", "sites": [{"line": 3}]});
                if *inferred {
                    e["conf"] = json!("inferred");
                }
                e
            })
            .collect();
        let commands: Vec<Value> = (roots.iter())
            .map(|r| json!({"id": format!("bin:{r}"), "group": "bin", "verb": "RUN", "label": r, "root": r}))
            .collect();
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": commands},
        }))
        .expect("atlas")
    }

    fn ids(v: &Value) -> Vec<&str> {
        (v.as_array().expect("array").iter())
            .map(|x| x["id"].as_str().expect("id"))
            .collect()
    }

    fn check(base: &Atlas, head: &Atlas, renames: &[(&str, &str)]) -> Value {
        let renames = renames
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let o = GraphDiffOptions {
            renames,
            expect_refactor: true,
        };
        graph_diff(base, head, &o)["refactorCheck"].clone()
    }

    const BODIES: [(&str, u32, &str); 3] = [
        ("f", 1, "void f() { CALL(); }"),
        ("a", 5, "void a() {}"),
        ("b", 9, "void b() {}"),
    ];

    #[test]
    fn a_macro_swap_is_semantic_only_and_headers_are_always_there() {
        let base = atlas(&BODIES, &[("f", "a", false)], &["f"]);
        let mut head = atlas(&BODIES, &[("f", "b", false)], &["f"]);
        head.snapshot = Some(atlas_model::schema::SnapshotMeta {
            id: "P4:2".into(),
            label: None,
            tool_version: None,
        });
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        assert_eq!(ids(&d["functions"]["semanticOnly"]), ["f", "a", "b"]);
        for k in ["added", "removed", "bodyChanged"] {
            assert_eq!(d["functions"][k], json!([]), "{k}");
        }
        assert_eq!(
            d["edges"]["added"],
            json!([{"from": "f", "to": "b", "kind": "call", "sites": [{"line": 3}]}])
        );
        assert_eq!(
            d["edges"]["removed"],
            json!([{"from": "f", "to": "a", "kind": "call", "sites": [{"line": 3}]}])
        );
        assert_eq!(
            d["base"],
            json!({"snapshot": null, "commit": "abc", "functionCount": 3, "edgeCount": 1, "fileCount": 1, "crates": ["app"]})
        );
        assert_eq!(
            (&d["head"]["snapshot"], &d["commonFileCount"]),
            (&json!({"id": "P4:2"}), &json!(1))
        );
        assert_eq!(
            d["commands"],
            json!({"added": [], "removed": [], "reachabilityChanged": [
                {"command": "bin:f", "addedCount": 1, "removedCount": 1, "added": ["b"], "removed": ["a"]}]})
        );
        assert!(d.get("refactorCheck").is_none());
    }

    #[test]
    fn inferred_edges_and_edge_metadata_do_not_make_a_function_semantic_only() {
        let base = atlas(&BODIES, &[("f", "a", false), ("f", "b", true)], &[]);
        let head = atlas(&BODIES, &[("f", "a", true)], &[]);
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        // f → a became inferred: the same edge with other metadata, but one direct edge less
        assert_eq!(
            (
                &d["edgeMetadataChanged"],
                ids(&d["functions"]["semanticOnly"])
            ),
            (&json!(1), vec!["f", "a"])
        );
        assert_eq!(d["edges"]["removed"][0]["to"], "b");
        let same = graph_diff(
            &base,
            &atlas(&BODIES, &[("f", "a", false)], &[]),
            &GraphDiffOptions::default(),
        );
        assert_eq!(same["functions"]["semanticOnly"], json!([]));
    }

    #[test]
    fn duplicate_edges_keep_the_first_record_and_parallel_kinds_stay_ordered() {
        let base = atlas(&BODIES, &[], &["f"]);
        let mut head = atlas(
            &BODIES,
            &[("f", "a", true), ("f", "a", false), ("f", "a", true)],
            &["f"],
        );
        head.base.edges[0].kind = atlas_model::schema::EdgeKind::Dyn;
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        assert_eq!(d["head"]["edgeCount"], 3);
        assert_eq!(
            d["edges"]["added"],
            json!([
                {"from":"f", "to":"a", "kind":"call", "sites":[{"line":3}]},
                {"from":"f", "to":"a", "kind":"dyn", "conf":"inferred", "sites":[{"line":3}]}
            ])
        );
        assert_eq!(ids(&d["functions"]["semanticOnly"]), ["f", "a"]);
        assert_eq!(
            d["commands"]["reachabilityChanged"][0]["added"],
            json!(["a"])
        );
    }

    #[test]
    fn a_listed_edge_is_its_record_without_cond_and_ctx() {
        let base = atlas(&BODIES, &[], &["f"]);
        let mut head = atlas(&BODIES, &[("f", "a", true)], &["f"]);
        let mut record = json!({
            "from": "f", "to": "a", "kind": "dyn", "cond": "x > 0", "via": "macro:CALL",
            "conf": "inferred", "ctx": [{"from": "p", "to": "q"}],
            "sites": [{"line": 3, "col": 7, "loopDepth": 1, "cond": "[y]"}], "candidates": 2,
        });
        head.base.edges[0] = serde_json::from_value(record.clone()).expect("edge");
        let o = GraphDiffOptions::default();
        let fields = record.as_object_mut().expect("object");
        fields.shift_remove("cond");
        fields.shift_remove("ctx");
        let d = graph_diff(&base, &head, &o);
        assert_eq!(d["edges"]["added"], json!([record]));
        // written straight from the records, the report has the same bytes
        assert_eq!(
            serde_json::to_string(&compare_graphs(&base, &head, &o)).expect("json"),
            d.to_string()
        );
    }

    #[test]
    fn build_variants_of_one_symbol_pair_in_line_order() {
        let base = atlas(
            &[
                ("v#1", 10, "int v() { return 1; }"),
                ("v#2", 20, "int v() { return 2; }"),
            ],
            &[],
            &[],
        );
        let head = atlas(
            &[
                ("v#x", 30, "int v() { return 2; }"),
                ("v#y", 12, "int v() { return 0; }"),
                ("v#z", 40, "int v() { return 3; }"),
            ],
            &[],
            &[],
        );
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        assert_eq!(
            d["functions"]["bodyChanged"],
            json!([{"id": "v#y", "name": "v#y", "file": "src/a.cc", "line": 12, "variants": 3}])
        );
        assert_eq!(
            (ids(&d["functions"]["added"]), &d["functions"]["removed"]),
            (vec!["v#z"], &json!([]))
        );
    }

    /// `a` with every function moved to crate `krate`: its id gets the crate, its symbol stays.
    fn moved(mut a: Atlas, krate: &str) -> Atlas {
        let id = |old: &str| format!("{krate}::{old}");
        for f in &mut a.base.functions {
            (f.id, f.krate) = (id(&f.id), krate.into());
        }
        for e in &mut a.base.edges {
            (e.from, e.to) = (id(&e.from), id(&e.to));
        }
        a
    }

    #[test]
    fn a_function_under_another_crate_is_the_same_function() {
        let base = moved(atlas(&BODIES, &[("f", "a", false)], &[]), "lib_a");
        let head = moved(
            atlas(
                &[("f", 1, "void f() { CALL(1); }"), BODIES[1], BODIES[2]],
                &[("f", "a", false), ("f", "b", false)],
                &[],
            ),
            "lib_b",
        );
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        assert_eq!(
            (&d["functions"]["added"], &d["functions"]["removed"]),
            (&json!([]), &json!([]))
        );
        assert_eq!(
            d["functions"]["bodyChanged"],
            json!([{"id": "lib_b::f", "name": "f", "file": "src/a.cc", "line": 1}])
        );
        assert_eq!(ids(&d["functions"]["semanticOnly"]), ["lib_b::b"]);
        assert_eq!(
            (&d["edges"]["added"], &d["edges"]["removed"]),
            (
                &json!([{"from": "lib_b::f", "to": "lib_b::b", "kind": "call", "sites": [{"line": 3}]}]),
                &json!([])
            )
        );
        // the same crate first: lib_a's f stays lib_a's although lib_b's comes first in line order
        let both = |a: &Atlas, b: &Atlas| {
            let mut out = a.clone();
            out.base.functions.extend(b.base.functions.iter().cloned());
            out
        };
        let two = both(&head, &base);
        let d = graph_diff(&base, &two, &GraphDiffOptions::default());
        assert_eq!(
            (
                ids(&d["functions"]["added"]),
                &d["functions"]["removed"],
                &d["functions"]["bodyChanged"]
            ),
            (
                vec!["lib_b::f", "lib_b::a", "lib_b::b"],
                &json!([]),
                &json!([])
            )
        );
    }

    #[test]
    fn a_rename_an_extraction_and_an_inlining_are_refactorings() {
        let base = atlas(&BODIES, &[("f", "a", false), ("f", "b", false)], &["f"]);
        // b renamed to c
        let renamed = atlas(
            &[BODIES[0], BODIES[1], ("c", 9, "void c() {}")],
            &[("f", "a", false), ("f", "c", false)],
            &["f"],
        );
        let d = graph_diff(
            &base,
            &renamed,
            &GraphDiffOptions {
                renames: [("b".into(), "c".into())].into(),
                expect_refactor: true,
            },
        );
        assert_eq!(
            d["refactorCheck"],
            json!({"checked": "call-graph (direct edges)", "ok": true, "violations": []})
        );
        assert_eq!(
            (
                &d["functions"]["added"],
                &d["functions"]["removed"],
                ids(&d["functions"]["bodyChanged"])
            ),
            (&json!([]), &json!([]), vec!["c"])
        );
        // g extracted from f, and back
        let extracted = atlas(
            &[
                ("f", 1, "void f() { g(); }"),
                BODIES[1],
                BODIES[2],
                ("g", 20, "void g() { a(); b(); }"),
            ],
            &[("f", "g", false), ("g", "a", false), ("g", "b", false)],
            &["f"],
        );
        assert_eq!(check(&base, &extracted, &[])["ok"], true);
        assert_eq!(check(&extracted, &base, &[])["ok"], true);
    }

    #[test]
    fn a_lost_or_new_call_between_kept_functions_is_a_violation() {
        let base = atlas(&BODIES, &[("f", "a", false), ("f", "b", false)], &["f"]);
        let lost = atlas(&BODIES, &[("f", "a", false), ("b", "a", false)], &["f"]);
        assert_eq!(
            check(&base, &lost, &[]),
            json!({"checked": "call-graph (direct edges)", "ok": false, "violations": [
                {"from": "f", "to": "b", "only": "base"},
                {"from": "b", "to": "a", "only": "head"},
                {"command": "bin:f", "addedCount": 0, "removedCount": 1, "added": [], "removed": ["b"]},
            ]})
        );
        // an inferred edge is not part of the check
        let inferred = atlas(
            &BODIES,
            &[("f", "a", false), ("f", "b", false), ("a", "b", true)],
            &["f"],
        );
        assert_eq!(check(&base, &inferred, &[])["ok"], true);
    }

    #[test]
    fn a_signature_is_the_code_before_the_body_on_one_line() {
        let code = "template <class T>\nstatic  int\nFoo<T>::bar(const T& a,\n\t\tint b) const\n{\n  return {};\n}";
        assert_eq!(
            extract_signature(code),
            "template <class T> static int Foo<T>::bar(const T& a, int b) const"
        );
        assert_eq!(extract_signature("int x;"), "int x;");
        assert_eq!(extract_signature(""), "");
    }
}
