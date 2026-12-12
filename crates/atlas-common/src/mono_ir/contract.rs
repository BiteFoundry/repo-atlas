use super::Lang;
use super::graph::{Arc, Node, Target};
use super::project::Frame;
use std::collections::{BTreeMap, HashMap, VecDeque};

type Paths = BTreeMap<(usize, usize, bool), Vec<Arc>>;
type Parents = HashMap<usize, (usize, Arc)>;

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

// Stop at workspace boundaries and enqueue the first visit to each intermediate node.
fn follow(
    nodes: &[Node<'_>],
    from: usize,
    current: usize,
    arc: Arc,
    parents: &mut Parents,
    pending: &mut VecDeque<usize>,
) -> Option<usize> {
    match arc.to {
        Target::Boundary(id) => Some(id),
        Target::Node(next) => match nodes[next].frame {
            Frame::Workspace(id) => Some(id),
            Frame::Closure(owner) if owner != from => None,
            Frame::External | Frame::Closure(_) => {
                if let std::collections::hash_map::Entry::Vacant(entry) = parents.entry(next) {
                    entry.insert((current, arc));
                    pending.push_back(next);
                }
                None
            }
            _ => None,
        },
    }
}

fn paths_from(nodes: &[Node<'_>], lang: Lang, start: usize, from: usize) -> Paths {
    let node = &nodes[start];
    let mut pairs = BTreeMap::new();
    let mut pending = VecDeque::from([start]);
    let mut parents = HashMap::new();
    while let Some(current) = pending.pop_front() {
        for &arc in &nodes[current].calls {
            let Some(to) = follow(nodes, from, current, arc, &mut parents, &mut pending) else {
                continue;
            };
            let direct =
                current == start && !arc.mediated && matches!(node.frame, Frame::Workspace(_));
            if from == to || (lang == Lang::Rust && direct) {
                continue;
            }
            pairs
                .entry((from, to, direct))
                .or_insert_with(|| sample_chain(current, start, arc, &parents));
        }
    }
    pairs
}

pub(super) fn contract(nodes: &[Node<'_>], lang: Lang) -> Paths {
    let starts: Vec<(usize, usize)> = nodes
        .iter()
        .enumerate()
        .filter_map(|(start, node)| match node.frame {
            Frame::Workspace(from) | Frame::Closure(from) => Some((start, from)),
            _ => None,
        })
        .collect();
    let found = crate::par::map(
        starts.len(),
        |k| nodes[starts[k].0].calls.len(),
        |k| {
            let (start, from) = starts[k];
            paths_from(nodes, lang, start, from)
        },
    );
    // The first start to reach a pair supplies its sample chain, as in one pass over the nodes.
    let mut pairs = BTreeMap::new();
    for local in found {
        for (key, chain) in local {
            pairs.entry(key).or_insert(chain);
        }
    }
    pairs
}
