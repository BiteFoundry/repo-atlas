//! A snapshot as an indexed graph. Node numbers follow snapshot function order; edge targets that
//! are not functions (never the case in valid data) get numbers after them.

use atlas_model::Snapshot;
use atlas_model::schema::Edge;
use std::collections::{HashMap, VecDeque};

pub type Node = u32;

pub struct Graph<'s> {
    ids: Vec<&'s str>,
    index: HashMap<&'s str, Node>,
    out: Vec<Vec<(Node, &'s Edge)>>,
    functions: usize,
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

pub struct Reach<'s> {
    steps: Vec<Option<Step<'s>>>,
}

impl<'s> Reach<'s> {
    pub fn get(&self, n: Node) -> Option<&Step<'s>> {
        self.steps.get(n as usize).and_then(Option::as_ref)
    }

    pub fn has(&self, n: Node) -> bool {
        self.get(n).is_some()
    }

    /// Nodes and edges from the start to `n`, like `chainOf` in engine.js.
    pub fn chain(&self, n: Node) -> (Vec<Node>, Vec<&'s Edge>) {
        let (mut ids, mut edges) = (Vec::new(), Vec::new());
        let mut cur = Some(n);
        while let Some(c) = cur {
            let Some(step) = self.get(c) else { break };
            ids.push(c);
            if let Some(e) = step.edge {
                edges.push(e);
            }
            cur = step.prev;
        }
        ids.reverse();
        edges.reverse();
        (ids, edges)
    }
}

impl<'s> Graph<'s> {
    pub fn new(s: &'s Snapshot) -> Self {
        let mut g = Graph {
            ids: Vec::new(),
            index: HashMap::new(),
            out: Vec::new(),
            functions: 0,
        };
        for id in s.functions.keys() {
            g.intern(id);
        }
        g.functions = g.ids.len();
        for (from, list) in &s.edges {
            let f = g.intern(from);
            for e in list {
                let t = g.intern(&e.to);
                g.out[f as usize].push((t, e));
            }
        }
        g
    }

    fn intern(&mut self, id: &'s str) -> Node {
        if let Some(&n) = self.index.get(id) {
            return n;
        }
        let n = Node::try_from(self.ids.len()).expect("fewer than 4 billion functions");
        self.ids.push(id);
        self.index.insert(id, n);
        self.out.push(Vec::new());
        n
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

    pub fn out(&self, n: Node) -> &[(Node, &'s Edge)] {
        &self.out[n as usize]
    }

    /// Breadth-first from `start`, edges in data order. A node's entry is replaced only by a strictly
    /// better (steps, indirect crossings) pair, so among equal paths the first one found wins.
    pub fn bfs(&self, start: Node) -> Reach<'s> {
        let mut steps: Vec<Option<Step<'s>>> = vec![None; self.ids.len()];
        steps[start as usize] = Some(Step {
            d: 1,
            ind: 0,
            prev: None,
            edge: None,
        });
        let mut q = VecDeque::from([start]);
        while let Some(u) = q.pop_front() {
            let Some(bu) = steps[u as usize] else {
                continue;
            };
            for &(v, e) in &self.out[u as usize] {
                let nd = bu.d + 1;
                let ni = bu.ind + u32::from(e.kind.is_indirect());
                let better = match steps[v as usize] {
                    None => true,
                    Some(bv) => nd < bv.d || (nd == bv.d && ni < bv.ind),
                };
                if better {
                    steps[v as usize] = Some(Step {
                        d: nd,
                        ind: ni,
                        prev: Some(u),
                        edge: Some(e),
                    });
                    q.push_back(v);
                }
            }
        }
        Reach { steps }
    }
}
