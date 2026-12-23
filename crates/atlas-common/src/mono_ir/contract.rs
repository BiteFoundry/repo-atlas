use super::Lang;
use super::graph::{Arc, Node, Target, VISITS, Visits};
use super::project::Frame;
use atlas_model::fx::FxHashMap;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::collections::hash_map::Entry;

type Paths = FxHashMap<(usize, usize, bool), Vec<Arc>>;
type Parents = FxHashMap<usize, (usize, Arc)>;

/// A search's queue and the arc that first reached each node, reused by a thread's searches.
#[derive(Default)]
struct Scratch {
    pending: VecDeque<usize>,
    parents: Parents,
}

/// The parents a thread keeps room for: clearing a map costs its capacity, and one wide search
/// would otherwise slow every small one after it.
const KEPT_PARENTS: usize = 1 << 12;

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
}

fn sample_chain(mut current: usize, start: usize, arc: Arc, parents: &Parents) -> Vec<Arc> {
    let mut chain = vec![arc];
    while current != start {
        let (parent, step) = parents[&current];
        chain.push(step);
        current = parent;
    }
    chain.reverse();
    chain
}

fn callees(node: &Node) -> impl Iterator<Item = usize> {
    node.calls.iter().filter_map(|arc| match arc.to {
        Target::Node(to) => Some(to),
        Target::Boundary(_) => None,
    })
}

/// The nodes a target can be reached from. The others only lead to dead ends, and leaving them
/// out keeps the order in which a search reaches these.
fn useful(nodes: &[Node]) -> Vec<bool> {
    // The callers of node `i` are `callers[first[i]..first[i + 1]]`.
    let mut first = vec![0; nodes.len() + 1];
    for to in nodes.iter().flat_map(callees) {
        first[to] += 1;
    }
    let mut total = 0;
    for n in &mut first {
        total += *n;
        *n = total;
    }
    let mut callers = vec![0; total];
    for (from, node) in nodes.iter().enumerate() {
        for to in callees(node) {
            first[to] -= 1;
            callers[first[to]] = from;
        }
    }
    let mut useful: Vec<bool> = nodes
        .iter()
        .map(|node| {
            matches!(node.frame, Frame::Workspace(_) | Frame::Closure(_))
                || (node.calls.iter()).any(|arc| matches!(arc.to, Target::Boundary(_)))
        })
        .collect();
    let mut pending: Vec<usize> = (0..nodes.len()).filter(|&i| useful[i]).collect();
    while let Some(i) = pending.pop() {
        for &from in &callers[first[i]..first[i + 1]] {
            if !std::mem::replace(&mut useful[from], true) {
                pending.push(from);
            }
        }
    }
    useful
}

// Stop at workspace boundaries and hand each intermediate node to `enter`.
fn follow(
    nodes: &[Node],
    useful: &[bool],
    from: usize,
    arc: Arc,
    enter: impl FnOnce(usize),
) -> Option<usize> {
    match arc.to {
        Target::Boundary(id) => Some(id),
        Target::Node(next) if !useful[next] => None,
        Target::Node(next) => match nodes[next].frame {
            Frame::Workspace(id) => Some(id),
            Frame::Closure(owner) if owner != from => None,
            Frame::External | Frame::Closure(_) => {
                enter(next);
                None
            }
            _ => None,
        },
    }
}

fn paths_from(
    nodes: &[Node],
    useful: &[bool],
    lang: Lang,
    (start, from): (usize, usize),
    scratch: &mut Scratch,
) -> Paths {
    let node = &nodes[start];
    let mut pairs = Paths::default();
    let Scratch { pending, parents } = scratch;
    parents.clear();
    parents.shrink_to(KEPT_PARENTS);
    pending.clear();
    pending.push_back(start);
    while let Some(current) = pending.pop_front() {
        for &arc in &nodes[current].calls {
            // enqueue the first visit to each node
            let enter = |next| {
                if let Entry::Vacant(entry) = parents.entry(next) {
                    entry.insert((current, arc));
                    pending.push_back(next);
                }
            };
            let Some(to) = follow(nodes, useful, from, arc, enter) else {
                continue;
            };
            let direct =
                current == start && !arc.mediated && matches!(node.frame, Frame::Workspace(_));
            if from == to || (lang == Lang::Rust && direct) {
                continue;
            }
            pairs
                .entry((from, to, direct))
                .or_insert_with(|| sample_chain(current, start, arc, parents));
        }
    }
    pairs
}

/// The nodes of functions, each with its function.
fn starts(nodes: &[Node]) -> Vec<(usize, usize)> {
    let nodes = nodes.iter().enumerate();
    nodes
        .filter_map(|(start, node)| match node.frame {
            Frame::Workspace(from) | Frame::Closure(from) => Some((start, from)),
            _ => None,
        })
        .collect()
}

pub(super) fn contract(nodes: &[Node], lang: Lang) -> Paths {
    let starts = starts(nodes);
    let useful = useful(nodes);
    let found = crate::par::map(
        starts.len(),
        |k| nodes[starts[k].0].calls.len(),
        |k| SCRATCH.with_borrow_mut(|s| paths_from(nodes, &useful, lang, starts[k], s)),
    );
    // The first start to reach a pair supplies its sample chain, as in one pass over the nodes.
    let mut pairs = Paths::default();
    for local in found {
        for (key, chain) in local {
            pairs.entry(key).or_insert(chain);
        }
    }
    pairs
}

/// Adds the functions that `start`, a node of `from`, reaches and whether it calls them itself.
fn reach(
    nodes: &[Node],
    useful: &[bool],
    (start, from): (usize, usize),
    visits: &mut Visits,
    found: &mut Vec<(usize, bool)>,
) {
    let body = matches!(nodes[start].frame, Frame::Workspace(_));
    visits.begin(nodes.len());
    visits.first(start);
    let mut pending = vec![start];
    while let Some(current) = pending.pop() {
        for &arc in &nodes[current].calls {
            let enter = |next| {
                if visits.first(next) {
                    pending.push(next);
                }
            };
            if let Some(to) = follow(nodes, useful, from, arc, enter)
                && to != from
            {
                found.push((to, body && current == start && !arc.mediated));
            }
        }
    }
}

/// The keys of a C++ graph's [`contract`]: those of one `from` are together, by the id of `to`.
pub(super) fn contract_cpp(nodes: &[Node], ids: &[String]) -> Vec<(usize, usize, bool)> {
    let mut starts = starts(nodes);
    starts.sort_unstable_by_key(|&(start, from)| (from, start));
    let runs: Vec<_> = starts.chunk_by(|a, b| a.1 == b.1).collect();
    let useful = useful(nodes);
    let found = crate::par::map(
        runs.len(),
        |r| runs[r].iter().map(|s| nodes[s.0].calls.len()).sum(),
        |r| {
            let mut found = Vec::new();
            for &start in runs[r] {
                VISITS.with_borrow_mut(|v| reach(nodes, &useful, start, v, &mut found));
            }
            found.sort_unstable();
            found.dedup();
            found.sort_unstable_by_key(|&(to, direct)| (ids[to].as_str(), direct));
            found
        },
    );
    let pairs = runs.into_iter().zip(found);
    pairs
        .flat_map(|(run, found)| found.into_iter().map(|(to, direct)| (run[0].1, to, direct)))
        .collect()
}
