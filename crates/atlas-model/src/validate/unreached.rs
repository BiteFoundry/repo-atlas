use super::{Checker, Ids, get, items};
use crate::fx::FxHashMap;
use crate::js::{StrictKeys, join_item, string};
use indexmap::IndexMap;
use serde_json::Value;
use std::borrow::Cow;

/// A value used as a JS object key: `String(v)`, borrowed when it already is a string.
fn prop(v: Option<&Value>) -> Cow<'_, str> {
    match v {
        Some(Value::String(s)) => Cow::Borrowed(s),
        _ => Cow::Owned(string(v)),
    }
}

/// The number of a node text, numbering new texts in order.
fn node<'v>(nodes: &mut FxHashMap<Cow<'v, str>, u32>, text: Cow<'v, str>) -> u32 {
    let n = u32::try_from(nodes.len()).expect("fewer than 2^32 nodes");
    *nodes.entry(text).or_insert(n)
}

/// A method of a trait from outside the workspace (`libTrait`), if `f` has one.
fn lib_trait(f: &Value) -> Option<&str> {
    get(f, "libTrait")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// What the reachability walk found among the base functions that no command reaches.
pub(super) struct Unreached<'a> {
    /// how many plain functions nothing reaches, and the ids of the first 8 as the warning shows
    /// them
    orphans: usize,
    shown: Vec<String>,
    library: usize,
    under: usize,
    traits: IndexMap<&'a str, usize>,
}

/// Where a walk goes on from: a node with the call context it is entered in.
pub(super) type Queue<'a> = Vec<(u32, Option<&'a str>)>;

/// What a walk does on taking base edge `i` in context `cur`: pushes node `to` with each
/// context the edge's rules lead to.
pub(super) type Step<'a, 'g> = &'g dyn Fn(usize, Option<&'a str>, u32, &mut Queue<'a>);

/// The base call graph, raw or typed, its nodes numbered from 0.
pub(super) struct Graph<'a, 'g> {
    pub(super) nodes: usize,
    /// (from, to) of each base edge, in order
    pub(super) arcs: Vec<(u32, u32)>,
    /// the node of each base function, in order
    pub(super) fn_nodes: Vec<u32>,
    /// the nodes the base commands start from
    pub(super) roots: Vec<u32>,
    /// `None` when no edge has context rules
    pub(super) step: Option<Step<'a, 'g>>,
}

fn base_nodes<'a>(
    base: &'a Value,
    ids: &Ids<'a>,
    base_edges: &[(u32, u32)],
    base_fns: &[u32],
    nodes: &mut FxHashMap<Cow<'a, str>, u32>,
) -> (Vec<(u32, u32)>, Vec<u32>) {
    let node_of: Vec<u32> = ids
        .keys
        .values()
        .iter()
        .map(|v| node(nodes, prop(*v)))
        .collect();
    let by_key = ids.keys.one_text_per_key();
    // (from, to) of each base edge as nodes, and the node of each base function id
    if by_key {
        let to_node = |k: u32| {
            if k == StrictKeys::UNDEFINED {
                node_of[StrictKeys::NULL as usize]
            } else {
                node_of[k as usize]
            }
        };
        (
            base_edges
                .iter()
                .map(|&(from, to)| (node_of[from as usize], to_node(to)))
                .collect(),
            base_fns.iter().map(|&k| node_of[k as usize]).collect(),
        )
    } else {
        (
            items(base, "edges")
                .iter()
                .map(|e| {
                    let to = get(e, "to").unwrap_or(&Value::Null);
                    (
                        node(nodes, prop(get(e, "from"))),
                        node(nodes, prop(Some(to))),
                    )
                })
                .collect(),
            items(base, "functions")
                .iter()
                .map(|f| node(nodes, prop(get(f, "id"))))
                .collect(),
        )
    }
}

fn push_contexts<'a>(
    edge: &'a Value,
    cur: Option<&str>,
    to: u32,
    queue: &mut Vec<(u32, Option<&'a str>)>,
) {
    if let Some(rules) = get(edge, "ctx").and_then(Value::as_array) {
        let pairs = rules.iter().map(|r| {
            (
                get(r, "from").and_then(Value::as_str),
                get(r, "to").and_then(Value::as_str),
            )
        });
        crate::schema::visit_edge_contexts(pairs, cur, |next| queue.push((to, next)));
    } else {
        queue.push((to, None));
    }
}

/// Walks the base call graph from the command roots, then from the library-called
/// implementations, and sorts the functions no command reaches.
pub(super) fn find_unreached<'a>(
    base: &'a Value,
    ids: &Ids<'a>,
    base_edges: &[(u32, u32)],
    base_fns: &[u32],
) -> Unreached<'a> {
    let mut nodes: FxHashMap<Cow<str>, u32> = FxHashMap::default();
    let (arcs, fn_nodes) = base_nodes(base, ids, base_edges, base_fns, &mut nodes);
    let roots = (items(base, "commands").iter())
        .filter_map(|c| nodes.get(prop(get(c, "root")).as_ref()).copied())
        .collect();
    let edges = items(base, "edges");
    let has_ctx = edges
        .iter()
        .any(|e| get(e, "ctx").is_some_and(Value::is_array));
    let step: Step<'a, '_> = &|i, cur, to, queue| push_contexts(&edges[i], cur, to, queue);
    let functions = items(base, "functions");
    let graph = Graph {
        nodes: nodes.len(),
        arcs,
        fn_nodes,
        roots,
        step: has_ctx.then_some(step),
    };
    sort_unreached(
        &graph,
        |i| lib_trait(&functions[i]),
        |i| join_item(get(&functions[i], "id")),
    )
}

/// The functions of `graph` no command reaches: `lib_trait` and `shown` read base function `i`.
pub(super) fn sort_unreached<'a>(
    graph: &Graph<'a, '_>,
    lib_trait: impl Fn(usize) -> Option<&'a str>,
    shown: impl Fn(usize) -> String,
) -> Unreached<'a> {
    let adjacency = adjacency(graph);
    let seen = reach(graph, &adjacency, graph.roots.clone());
    let fn_nodes = &graph.fn_nodes;
    let by_lib = reach(
        graph,
        &adjacency,
        (fn_nodes.iter().enumerate())
            .filter(|&(i, &u)| !seen[u as usize] && lib_trait(i).is_some())
            .map(|(_, &u)| u)
            .collect(),
    );
    let mut found = Unreached {
        orphans: 0,
        shown: Vec::new(),
        library: 0,
        under: 0,
        traits: IndexMap::new(),
    };
    for (i, &u) in fn_nodes.iter().enumerate() {
        if seen[u as usize] {
            continue;
        }
        match (lib_trait(i), by_lib[u as usize]) {
            (Some(t), _) => {
                found.library += 1;
                *found.traits.entry(t).or_default() += 1;
            }
            (None, true) => found.under += 1,
            (None, false) => {
                if found.orphans < 8 {
                    found.shown.push(shown(i));
                }
                found.orphans += 1;
            }
        }
    }
    found
}

/// Each node's outgoing arcs: those of node `u` are `outgoing[start[u]..start[u + 1]]`, each the
/// index of its edge so that its context rules stay at hand.
struct Adjacency {
    start: Vec<usize>,
    outgoing: Vec<u32>,
}

fn adjacency(graph: &Graph<'_, '_>) -> Adjacency {
    let mut start = vec![0usize; graph.nodes + 1];
    for &(from, _) in &graph.arcs {
        start[from as usize + 1] += 1;
    }
    for u in 0..graph.nodes {
        start[u + 1] += start[u];
    }
    let mut fill = start.clone();
    let mut outgoing = vec![0u32; graph.arcs.len()];
    for (i, &(from, _)) in graph.arcs.iter().enumerate() {
        let slot = &mut fill[from as usize];
        outgoing[*slot] = i as u32;
        *slot += 1;
    }
    Adjacency { start, outgoing }
}

/// The nodes a walk from `roots` reaches, following the context rules when there are any.
fn reach<'a>(graph: &Graph<'a, '_>, adj: &Adjacency, roots: Vec<u32>) -> Vec<bool> {
    let mut seen = vec![false; graph.nodes];
    let successors = |u: u32| &adj.outgoing[adj.start[u as usize]..adj.start[u as usize + 1]];
    if let Some(step) = graph.step {
        let mut visited = crate::fx::FxHashSet::default();
        let mut queue: Queue<'a> = roots.into_iter().map(|u| (u, None)).collect();
        while let Some((u, cur)) = queue.pop() {
            if !visited.insert((u, cur)) {
                continue;
            }
            seen[u as usize] = true;
            for &index in successors(u) {
                let index = index as usize;
                step(index, cur, graph.arcs[index].1, &mut queue);
            }
        }
    } else {
        let mut queue = roots;
        while let Some(u) = queue.pop() {
            if std::mem::replace(&mut seen[u as usize], true) {
                continue;
            }
            queue.extend(successors(u).iter().map(|&i| graph.arcs[i as usize].1));
        }
    }
    seen
}

/// Reports the unreachable functions (`fn_unreachable`) and the library-called ones
/// (`fn_library_called`).
pub(super) fn report_unreached(ck: &mut Checker, u: Unreached<'_>) {
    let Unreached {
        orphans,
        shown,
        library,
        under,
        traits,
    } = u;
    if orphans > 0 {
        ck.warn(
            "fn_unreachable",
            "base",
            Value::Null,
            format!(
                "어느 커맨드에서도 닿지 않는 함수 {orphans}개 ({}{}){}",
                shown.join(", "),
                if orphans > 8 { ", …" } else { "" },
                if library > 0 {
                    ". 라이브러리가 부르는 구현과 그 아래 함수는 따로 셈 (fn_library_called)"
                } else {
                    ""
                }
            ),
        );
    }
    if library > 0 {
        // most implementations first; a tie keeps the order the traits first appear in
        let mut top: Vec<(&str, usize)> = traits.into_iter().collect();
        top.sort_by_key(|a| std::cmp::Reverse(a.1));
        let shown: Vec<String> = top
            .iter()
            .take(5)
            .map(|(t, n)| format!("{} {n}", t.rsplit("::").next().unwrap_or(t)))
            .collect();
        ck.info(
            "fn_library_called",
            "base",
            Value::Null,
            format!(
                "어느 커맨드에서도 닿지 않는 라이브러리가 부르는 구현 {library}개, 그 구현에서만 닿는 함수 {under}개 ({}{})",
                shown.join(", "),
                if top.len() > 5 { ", …" } else { "" }
            ),
        );
    }
}
