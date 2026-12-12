//! A snapshot as an indexed graph. Node numbers follow snapshot function order; edge targets that
//! are not functions (never the case in valid data) get numbers after them. Edges are stored in
//! flat arrays (compressed sparse rows) so a traversal touches contiguous memory.

use atlas_model::Snapshot;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::Edge;
use std::collections::VecDeque;

pub type Node = u32;

const NONE: u32 = u32::MAX;

mod bfs;
mod build;
mod counts;
mod index;
mod nearest;
mod reach;
mod toward;

pub use index::Ids;

/// How a graph finds the node of an id: its own map, or the atlas's numbers and a table from
/// number to node.
enum Lookup<'s> {
    Own(FxHashMap<&'s str, Node>),
    Shared(std::sync::Arc<Ids<'s>>, Vec<Node>),
}

pub struct Graph<'s> {
    ids: Vec<&'s str>,
    lookup: Lookup<'s>,
    functions: usize,
    /// Outgoing arcs of node n are `start[n]..start[n + 1]`, in data order.
    start: Vec<u32>,
    to: Vec<Node>,
    indirect: Vec<bool>,
    edges: Vec<&'s Edge>,
    /// Whether searches follow the arc. Removed edges shown in a comparison are not followed.
    follow: Vec<bool>,
    /// Source of each arc.
    from: Vec<Node>,
    /// Incoming arcs of node n: `rarc[rstart[n]..rstart[n + 1]]`, in arc order.
    rstart: Vec<u32>,
    rarc: Vec<u32>,
    /// Context-specialized internal state graph, built only when at least one edge carries `ctx`.
    /// Base (unconstrained) states occupy `0..ids.len()` so base state numbers equal canonical
    /// `Node` numbers; specialized `(node, ctx)` states occupy `ids.len()..state_node.len()`.
    ctx: Option<CtxGraph<'s>>,
}

struct CtxGraph<'s> {
    /// Canonical node of each internal state (`state_node[st] == st` for `st < n`).
    state_node: Vec<Node>,
    /// Lookup from `(canonical_node, context_label)` to its materialized internal state index.
    state_map: FxHashMap<(Node, &'s str), u32>,
    /// All internal states belonging to canonical node `u`: `ns_list[ns_start[u]..ns_start[u+1]]`.
    ns_start: Vec<u32>,
    ns_list: Vec<u32>,
    /// Outgoing state arcs of state `st`: `start[st]..start[st + 1]`, in canonical arc order.
    start: Vec<u32>,
    to: Vec<u32>,
    indirect: Vec<bool>,
    follow: Vec<bool>,
    edges: Vec<&'s Edge>,
    /// Index of the underlying canonical arc in `Graph::edges`.
    canon_arc: Vec<u32>,
    from: Vec<u32>,
    /// Incoming state arcs of state `st`: `rarc[rstart[st]..rstart[st + 1]]`.
    rstart: Vec<u32>,
    rarc: Vec<u32>,
}

impl<'s> CtxGraph<'s> {
    fn states_of(&self, n: Node) -> &[u32] {
        &self.ns_list[self.ns_start[n as usize] as usize..self.ns_start[n as usize + 1] as usize]
    }

    fn arcs(&self, st: u32) -> std::ops::Range<usize> {
        self.start[st as usize] as usize..self.start[st as usize + 1] as usize
    }

    fn incoming(&self, st: u32) -> &[u32] {
        &self.rarc[self.rstart[st as usize] as usize..self.rstart[st as usize + 1] as usize]
    }
}

/// How a node was reached: steps counted from the start (the start itself is 1), indirect
/// crossings, and the node and edge it was reached from.
#[derive(Debug, Clone, Copy)]
pub struct Step<'s> {
    pub d: u32,
    pub ind: u32,
    pub prev: Option<Node>,
    pub edge: Option<&'s Edge>,
}

/// A step in compact form: `d == 0` means not reached, `prev == NONE` marks the start.
#[derive(Clone, Copy)]
struct Slot<'s> {
    d: u32,
    ind: u32,
    prev: u32,
    edge: Option<&'s Edge>,
}

const EMPTY: Slot<'static> = Slot {
    d: 0,
    ind: 0,
    prev: NONE,
    edge: None,
};

pub struct Reach<'s> {
    steps: Vec<Slot<'s>>,
    /// When the graph has context-specialized states: maps each internal state to its canonical
    /// `Node`, and each canonical `Node` to its best reached internal state (`NONE` if unreached).
    /// `None` when the graph is context-free (`state == node`).
    ctx: Option<ReachCtx>,
    /// Reached canonical nodes by steps, and within the same steps in the order of their paths
    order: Vec<Node>,
}

struct ReachCtx {
    state_node: Vec<Node>,
    best_state: Vec<u32>,
}

/// Labels of [`Graph::toward`]: steps to the nearest target (0 for a target, `u32::MAX` when none
/// is reachable), indirect crossings on the way, and the target's position in the list.
pub struct Toward {
    pub hops: Vec<u32>,
    pub ind: Vec<u32>,
    pub first: Vec<u32>,
}

/// For every node, the fewest steps to the nearest of a set of targets and which target that is.
pub struct Nearest {
    /// Steps to the nearest target (0 for a target), `u32::MAX` when none is reachable.
    pub hops: Vec<u32>,
    /// Position in the target list of the first target at that distance.
    pub first: Vec<u32>,
}

/// State-preserving variant of [`Nearest`] for querying `(node, ctx)` entries directly.
pub struct NearestStates {
    hops: Vec<u32>,
    first: Vec<u32>,
}

/// State-preserving variant of [`Graph::reaches`] for querying `(node, ctx)` entries directly.
pub struct ReachesStates {
    target: Node,
    seen: Vec<bool>,
}

impl<'s> Graph<'s> {
    /// Number of nodes, functions first.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn id(&self, n: Node) -> &'s str {
        self.ids[n as usize]
    }

    /// Whether `n` is a function of the snapshot (and not only the target of an edge).
    pub fn is_function(&self, n: Node) -> bool {
        (n as usize) < self.functions
    }

    /// Function nodes, in snapshot order.
    pub fn functions(&self) -> impl Iterator<Item = Node> + '_ {
        (0..self.functions).map(|n| n as Node)
    }

    fn arcs(&self, n: Node) -> std::ops::Range<usize> {
        self.start[n as usize] as usize..self.start[n as usize + 1] as usize
    }

    /// Outgoing edges of `n` with their targets, in data order.
    pub fn out(&self, n: Node) -> impl Iterator<Item = (Node, &'s Edge)> + '_ {
        self.arcs(n).map(|a| (self.to[a], self.edges[a]))
    }

    /// The nodes one followed edge away from `n`, either direction: callees in arc order, then
    /// callers in arc order. A node can appear twice.
    pub fn adjacent(&self, n: Node) -> impl Iterator<Item = Node> + '_ {
        let out = self.arcs(n).filter(|&a| self.follow[a]).map(|a| self.to[a]);
        let into = self
            .incoming(n)
            .iter()
            .filter(|&&a| self.follow[a as usize])
            .map(|&a| self.from[a as usize]);
        out.chain(into)
    }

    fn incoming(&self, n: Node) -> &[u32] {
        &self.rarc[self.rstart[n as usize] as usize..self.rstart[n as usize + 1] as usize]
    }

    /// Every arc into `n`, followed or not: its source, its place in the source's edge list, the
    /// edge. In arc order.
    pub fn arcs_into(&self, n: Node) -> impl Iterator<Item = (Node, usize, &'s Edge)> + '_ {
        self.incoming(n).iter().map(|&a| {
            let u = self.from[a as usize];
            (
                u,
                (a - self.start[u as usize]) as usize,
                self.edges[a as usize],
            )
        })
    }

    fn callers_of(&self, n: Node) -> impl Iterator<Item = Node> + '_ {
        self.incoming(n)
            .iter()
            .copied()
            .filter(|&a| self.follow[a as usize])
            .map(|a| self.from[a as usize])
    }
}
