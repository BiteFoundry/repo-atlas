//! A snapshot as an indexed graph. Node numbers follow snapshot function order; edge targets that
//! are not functions (never the case in valid data) get numbers after them. Edges are stored in
//! flat arrays (compressed sparse rows) so a traversal touches contiguous memory.

use atlas_model::Snapshot;
use atlas_model::schema::Edge;
use std::collections::{HashMap, VecDeque};

pub type Node = u32;

const NONE: u32 = u32::MAX;

pub struct Graph<'s> {
    ids: Vec<&'s str>,
    index: HashMap<&'s str, Node>,
    functions: usize,
    /// Outgoing arcs of node n are `start[n]..start[n + 1]`, in data order.
    start: Vec<u32>,
    to: Vec<Node>,
    indirect: Vec<bool>,
    edges: Vec<&'s Edge>,
    /// Whether searches follow the arc. Removed edges shown in a comparison are not followed.
    follow: Vec<bool>,
    /// Sources of the incoming arcs of node n: `rfrom[rstart[n]..rstart[n + 1]]`.
    rstart: Vec<u32>,
    rfrom: Vec<Node>,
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
    /// Nodes in the order they were first reached (the order the viewer lists them in)
    order: Vec<Node>,
}

impl<'s> Reach<'s> {
    pub fn get(&self, n: Node) -> Option<Step<'s>> {
        let s = self.steps.get(n as usize).filter(|s| s.d > 0)?;
        Some(Step {
            d: s.d,
            ind: s.ind,
            prev: (s.prev != NONE).then_some(s.prev),
            edge: s.edge,
        })
    }

    /// Reached nodes, first reached first. The start comes first.
    pub fn order(&self) -> &[Node] {
        &self.order
    }

    pub fn has(&self, n: Node) -> bool {
        self.steps.get(n as usize).is_some_and(|s| s.d > 0)
    }

    /// Nodes and edges from the start to `n`, like `chainOf` in viewer/src/engine.ts.
    pub fn chain(&self, n: Node) -> (Vec<Node>, Vec<&'s Edge>) {
        let (mut ids, mut edges) = (Vec::new(), Vec::new());
        let mut cur = n;
        while let Some(s) = self.steps.get(cur as usize).filter(|s| s.d > 0) {
            ids.push(cur);
            edges.extend(s.edge);
            if s.prev == NONE {
                break;
            }
            cur = s.prev;
        }
        ids.reverse();
        edges.reverse();
        (ids, edges)
    }
}

/// For every node, the fewest steps to the nearest of a set of targets and which target that is.
pub struct Nearest {
    /// Steps to the nearest target (0 for a target), `u32::MAX` when none is reachable.
    pub hops: Vec<u32>,
    /// Position in the target list of the first target at that distance.
    pub first: Vec<u32>,
}

impl<'s> Graph<'s> {
    pub fn new(s: &Snapshot<'s>) -> Self {
        Self::with_hidden(s, |_| false)
    }

    /// A graph whose searches skip the edges for which `hidden` is true. `out` still lists them.
    pub fn with_hidden(s: &Snapshot<'s>, hidden: impl Fn(&Edge) -> bool) -> Self {
        let mut ids: Vec<&'s str> = Vec::with_capacity(s.functions.len());
        let mut index: HashMap<&'s str, Node> = HashMap::with_capacity(s.functions.len());
        let mut intern = |id: &'s str, ids: &mut Vec<&'s str>| -> Node {
            *index.entry(id).or_insert_with(|| {
                ids.push(id);
                Node::try_from(ids.len() - 1).expect("fewer than 4 billion functions")
            })
        };
        for &id in s.functions.keys() {
            intern(id, &mut ids);
        }
        let functions = ids.len();
        let mut lists: Vec<(Node, Vec<(Node, &'s Edge)>)> = Vec::with_capacity(s.edges.len());
        for (&from, list) in &s.edges {
            let f = intern(from, &mut ids);
            lists.push((
                f,
                list.iter().map(|&e| (intern(&e.to, &mut ids), e)).collect(),
            ));
        }
        let n = ids.len();
        let mut per: Vec<Vec<(Node, &'s Edge)>> = vec![Vec::new(); n];
        for (f, l) in lists {
            per[f as usize].extend(l);
        }
        let m: usize = per.iter().map(Vec::len).sum();
        let (mut start, mut to, mut indirect, mut edges) = (
            Vec::with_capacity(n + 1),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
        );
        let mut follow = Vec::with_capacity(m);
        let mut indeg = vec![0u32; n + 1];
        for l in &per {
            start.push(u32::try_from(to.len()).expect("fewer than 4 billion edges"));
            for &(t, e) in l {
                to.push(t);
                indirect.push(e.kind.is_indirect());
                follow.push(!hidden(e));
                edges.push(e);
                indeg[t as usize + 1] += 1;
            }
        }
        start.push(to.len() as u32);
        for i in 0..n {
            indeg[i + 1] += indeg[i];
        }
        let rstart = indeg.clone();
        let mut fill = indeg;
        let mut rfrom = vec![0; m];
        for u in 0..n {
            for a in start[u]..start[u + 1] {
                let t = to[a as usize] as usize;
                rfrom[fill[t] as usize] = u as Node;
                fill[t] += 1;
            }
        }
        let index = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i as Node))
            .collect();
        Graph {
            ids,
            index,
            functions,
            start,
            to,
            indirect,
            edges,
            follow,
            rstart,
            rfrom,
        }
    }

    pub fn node(&self, id: &str) -> Option<Node> {
        self.index.get(id).copied()
    }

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

    /// Breadth-first from `start`, edges in data order. A node's entry is replaced only by a strictly
    /// better (steps, indirect crossings) pair, so among equal paths the first one found wins.
    pub fn bfs(&self, start: Node) -> Reach<'s> {
        let mut steps = vec![EMPTY; self.ids.len()];
        steps[start as usize] = Slot {
            d: 1,
            ind: 0,
            prev: NONE,
            edge: None,
        };
        let mut order = vec![start];
        let mut q = VecDeque::from([start]);
        while let Some(u) = q.pop_front() {
            let bu = steps[u as usize];
            for a in self.arcs(u) {
                if !self.follow[a] {
                    continue;
                }
                let v = self.to[a] as usize;
                let nd = bu.d + 1;
                let ni = bu.ind + u32::from(self.indirect[a]);
                let bv = steps[v];
                if bv.d == 0 || nd < bv.d || (nd == bv.d && ni < bv.ind) {
                    if bv.d == 0 {
                        order.push(v as Node);
                    }
                    steps[v] = Slot {
                        d: nd,
                        ind: ni,
                        prev: u,
                        edge: Some(self.edges[a]),
                    };
                    q.push_back(v as Node);
                }
            }
        }
        Reach { steps, order }
    }

    /// Breadth-first against the edges from all `targets` at once. For each node: the fewest steps
    /// to any target, and the earliest target in list order among those that close. This equals
    /// running `bfs` from the node and taking the first target with the fewest steps.
    pub fn nearest(&self, targets: &[Node]) -> Nearest {
        let n = self.ids.len();
        let (mut hops, mut first) = (vec![u32::MAX; n], vec![u32::MAX; n]);
        let mut q = VecDeque::new();
        for (i, &t) in targets.iter().enumerate() {
            if hops[t as usize] == u32::MAX {
                hops[t as usize] = 0;
                first[t as usize] = i as u32;
                q.push_back(t);
            }
        }
        while let Some(u) = q.pop_front() {
            let (hu, fu) = (hops[u as usize], first[u as usize]);
            for &p in self.callers_of(u) {
                let p = p as usize;
                if hops[p] == u32::MAX {
                    hops[p] = hu + 1;
                    first[p] = fu;
                    q.push_back(p as Node);
                } else if hops[p] == hu + 1 && fu < first[p] {
                    first[p] = fu;
                }
            }
        }
        Nearest { hops, first }
    }

    /// Every node that reaches `target` (the target included).
    pub fn reaches(&self, target: Node) -> Vec<bool> {
        let mut seen = vec![false; self.ids.len()];
        seen[target as usize] = true;
        let mut stack = vec![target];
        while let Some(u) = stack.pop() {
            for &p in self.callers_of(u) {
                let p = p as usize;
                if !std::mem::replace(&mut seen[p], true) {
                    stack.push(p as Node);
                }
            }
        }
        seen
    }

    fn callers_of(&self, n: Node) -> &[Node] {
        &self.rfrom[self.rstart[n as usize] as usize..self.rstart[n as usize + 1] as usize]
    }
}
