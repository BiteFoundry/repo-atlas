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
    orphan: Vec<Option<&'a Value>>,
    library: usize,
    under: usize,
    traits: IndexMap<&'a str, usize>,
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
    let edge_items = items(base, "edges");
    let has_ctx = edge_items
        .iter()
        .any(|e| get(e, "ctx").is_some_and(Value::is_array));
    // Each adjacency slot points to the original edge so its context rules remain available.
    let mut start = vec![0usize; nodes.len() + 1];
    for &(from, _) in &arcs {
        start[from as usize + 1] += 1;
    }
    for u in 0..nodes.len() {
        start[u + 1] += start[u];
    }
    let mut fill = start.clone();
    let mut outgoing = vec![0u32; arcs.len()];
    for (i, &(from, _)) in arcs.iter().enumerate() {
        let slot = &mut fill[from as usize];
        outgoing[*slot] = i as u32;
        *slot += 1;
    }
    let walk = |roots: Vec<u32>| {
        let mut seen = vec![false; nodes.len()];
        let successors = |u: u32| &outgoing[start[u as usize]..start[u as usize + 1]];
        if has_ctx {
            let mut visited = crate::fx::FxHashSet::default();
            let mut queue: Vec<_> = roots.into_iter().map(|u| (u, None)).collect();
            while let Some((u, cur)) = queue.pop() {
                if !visited.insert((u, cur)) {
                    continue;
                }
                seen[u as usize] = true;
                for &index in successors(u) {
                    let index = index as usize;
                    let to = arcs[index].1;
                    if let Some(rules) = get(&edge_items[index], "ctx").and_then(Value::as_array) {
                        let pairs = rules.iter().map(|r| {
                            (
                                get(r, "from").and_then(Value::as_str),
                                get(r, "to").and_then(Value::as_str),
                            )
                        });
                        crate::schema::visit_edge_contexts(pairs, cur, |next| {
                            queue.push((to, next))
                        });
                    } else {
                        queue.push((to, None));
                    }
                }
            }
        } else {
            let mut queue = roots;
            while let Some(u) = queue.pop() {
                if std::mem::replace(&mut seen[u as usize], true) {
                    continue;
                }
                queue.extend(successors(u).iter().map(|&i| arcs[i as usize].1));
            }
        }
        seen
    };
    let seen = walk(
        items(base, "commands")
            .iter()
            .filter_map(|c| nodes.get(prop(get(c, "root")).as_ref()).copied())
            .collect(),
    );
    let by_lib = walk(
        items(base, "functions")
            .iter()
            .zip(&fn_nodes)
            .filter(|&(f, &u)| !seen[u as usize] && lib_trait(f).is_some())
            .map(|(_, &u)| u)
            .collect(),
    );
    let mut orphan: Vec<Option<&Value>> = Vec::new();
    let (mut library, mut under) = (0usize, 0usize);
    let mut traits: IndexMap<&str, usize> = IndexMap::new();
    for (f, &u) in items(base, "functions").iter().zip(&fn_nodes) {
        if seen[u as usize] {
            continue;
        }
        match (lib_trait(f), by_lib[u as usize]) {
            (Some(t), _) => {
                library += 1;
                *traits.entry(t).or_default() += 1;
            }
            (None, true) => under += 1,
            (None, false) => orphan.push(get(f, "id")),
        }
    }
    Unreached {
        orphan,
        library,
        under,
        traits,
    }
}

/// Reports the unreachable functions (`fn_unreachable`) and the library-called ones
/// (`fn_library_called`).
pub(super) fn report_unreached(ck: &mut Checker, u: Unreached<'_>) {
    let Unreached {
        orphan,
        library,
        under,
        traits,
    } = u;
    if !orphan.is_empty() {
        let shown: Vec<String> = orphan.iter().take(8).map(|v| join_item(*v)).collect();
        ck.warn(
            "fn_unreachable",
            "base",
            Value::Null,
            format!(
                "어느 커맨드에서도 닿지 않는 함수 {}개 ({}{}){}",
                orphan.len(),
                shown.join(", "),
                if orphan.len() > 8 { ", …" } else { "" },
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
