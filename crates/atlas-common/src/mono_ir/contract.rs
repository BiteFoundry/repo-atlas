use super::Lang;
use super::graph::{Arc, Node, Target};
use super::project::Frame;
use atlas_model::fx::FxHashMap;
use std::cell::RefCell;
use std::collections::VecDeque;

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

// Stop at workspace boundaries and enqueue the first visit to each intermediate node.
fn follow(
    nodes: &[Node],
    useful: &[bool],
    from: usize,
    current: usize,
    arc: Arc,
    scratch: &mut Scratch,
) -> Option<usize> {
    match arc.to {
        Target::Boundary(id) => Some(id),
        Target::Node(next) if !useful[next] => None,
        Target::Node(next) => match nodes[next].frame {
            Frame::Workspace(id) => Some(id),
            Frame::Closure(owner) if owner != from => None,
            Frame::External | Frame::Closure(_) => {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    scratch.parents.entry(next)
                {
                    entry.insert((current, arc));
                    scratch.pending.push_back(next);
                }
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
    scratch.parents.clear();
    scratch.parents.shrink_to(KEPT_PARENTS);
    scratch.pending.clear();
    scratch.pending.push_back(start);
    while let Some(current) = scratch.pending.pop_front() {
        for &arc in &nodes[current].calls {
            let Some(to) = follow(nodes, useful, from, current, arc, scratch) else {
                continue;
            };
            let direct =
                current == start && !arc.mediated && matches!(node.frame, Frame::Workspace(_));
            if from == to || (lang == Lang::Rust && direct) {
                continue;
            }
            pairs
                .entry((from, to, direct))
                .or_insert_with(|| sample_chain(current, start, arc, &scratch.parents));
        }
    }
    pairs
}

pub(super) fn contract(nodes: &[Node], lang: Lang) -> Paths {
    let starts: Vec<(usize, usize)> = nodes
        .iter()
        .enumerate()
        .filter_map(|(start, node)| match node.frame {
            Frame::Workspace(from) | Frame::Closure(from) => Some((start, from)),
            _ => None,
        })
        .collect();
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
