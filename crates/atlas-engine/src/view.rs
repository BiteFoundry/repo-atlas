//! Questions about one snapshot: shortest paths from each command, kinship, callers, search.

use crate::graph::{Graph, Node, Reach};
use crate::search::{SearchHit, search};
use atlas_model::Snapshot;
use atlas_model::schema::{Command, Edge};
use std::cell::OnceCell;
use std::collections::HashSet;

pub struct View<'s> {
    pub snapshot: &'s Snapshot,
    pub graph: Graph<'s>,
    shortest: Vec<OnceCell<Reach<'s>>>,
}

/// One command's distance to a function: steps (the handler is 1촌), indirect crossings, and the
/// names of the indirect boundaries on the path.
#[derive(Debug, Clone, PartialEq)]
pub struct Kin<'s> {
    pub command: &'s Command,
    pub d: u32,
    pub ind: u32,
    pub via: Vec<String>,
}

impl<'s> View<'s> {
    pub fn new(snapshot: &'s Snapshot) -> Self {
        let shortest = snapshot.commands.iter().map(|_| OnceCell::new()).collect();
        Self {
            snapshot,
            graph: Graph::new(snapshot),
            shortest,
        }
    }

    fn command_index(&self, id: &str) -> Option<usize> {
        self.snapshot.commands.iter().position(|c| c.id == id)
    }

    /// Shortest paths from command `i`'s handler, computed once per view.
    pub fn shortest_at(&self, i: usize) -> Option<&Reach<'s>> {
        let c = self.snapshot.commands.get(i)?;
        let root = self.graph.node(&c.root)?;
        Some(self.shortest[i].get_or_init(|| self.graph.bfs(root)))
    }

    pub fn shortest(&self, command: &str) -> Option<&Reach<'s>> {
        self.shortest_at(self.command_index(command)?)
    }

    /// Function ids and edges from the command's handler to `id`, or None when unreachable.
    pub fn path_to(&self, command: &str, id: &str) -> Option<(Vec<&'s str>, Vec<&'s Edge>)> {
        let reach = self.shortest(command)?;
        let n = self.graph.node(id).filter(|&n| reach.has(n))?;
        let (nodes, edges) = reach.chain(n);
        Some((nodes.into_iter().map(|n| self.graph.id(n)).collect(), edges))
    }

    /// Every command that reaches `id`, nearest first (steps, indirect crossings, command order).
    pub fn kinship(&self, id: &str) -> Vec<Kin<'s>> {
        let Some(n) = self.graph.node(id) else {
            return Vec::new();
        };
        let mut out: Vec<Kin<'s>> = Vec::new();
        for (i, c) in self.snapshot.commands.iter().enumerate() {
            let Some(reach) = self.shortest_at(i) else {
                continue;
            };
            let Some(step) = reach.get(n) else { continue };
            let (_, edges) = reach.chain(n);
            let mut via: Vec<String> = Vec::new();
            for e in edges.iter().filter(|e| e.kind.is_indirect()) {
                let name = e.via.as_deref().unwrap_or("").replacen(" ⇢", "", 1);
                if !via.contains(&name) {
                    via.push(name);
                }
            }
            out.push(Kin {
                command: c,
                d: step.d,
                ind: step.ind,
                via,
            });
        }
        out.sort_by(|a, b| a.d.cmp(&b.d).then(a.ind.cmp(&b.ind)));
        out
    }

    pub fn nearest_command(&self, id: &str) -> Option<Kin<'s>> {
        self.kinship(id).into_iter().next()
    }

    /// Callers of `id` with the edge, in snapshot edge order.
    pub fn callers(&self, id: &str) -> Vec<(&'s str, &'s Edge)> {
        self.snapshot
            .edges
            .iter()
            .flat_map(|(from, list)| {
                list.iter()
                    .filter(|e| e.to == id)
                    .map(move |e| (from.as_str(), e))
            })
            .collect()
    }

    /// Every node reachable from `start`, the start included.
    pub fn reach_all(&self, start: &str) -> HashSet<&'s str> {
        let mut seen = HashSet::new();
        let Some(s) = self.graph.node(start) else {
            return seen;
        };
        let mut mark = vec![false; self.graph.len()];
        let mut stack: Vec<Node> = vec![s];
        while let Some(u) = stack.pop() {
            if std::mem::replace(&mut mark[u as usize], true) {
                continue;
            }
            seen.insert(self.graph.id(u));
            stack.extend(self.graph.out(u).iter().map(|&(v, _)| v));
        }
        seen
    }

    pub fn search(&self, query: &str) -> Vec<SearchHit<'s>> {
        search(self.snapshot, query)
    }
}
