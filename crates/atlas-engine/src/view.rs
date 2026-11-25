//! Questions about one snapshot: shortest paths from each command, kinship, callers, search.

use crate::graph::{Graph, Ids, Reach};
use crate::search::{SearchHit, SearchIndex};
use atlas_model::Snapshot;
use atlas_model::schema::{Command, Edge};
use std::cell::OnceCell;

pub struct View<'a> {
    pub snapshot: Snapshot<'a>,
    pub graph: Graph<'a>,
    shortest: Vec<OnceCell<Reach<'a>>>,
    index: OnceCell<SearchIndex<'a>>,
}

/// One command's distance to a function: steps (the handler is 1촌), indirect crossings, and the
/// names of the indirect boundaries on the path.
#[derive(Debug, Clone, PartialEq)]
pub struct Kin<'a> {
    pub command: &'a Command,
    pub d: u32,
    pub ind: u32,
    pub via: Vec<String>,
}

impl<'a> View<'a> {
    pub fn new(snapshot: Snapshot<'a>) -> Self {
        Self::with_hidden(snapshot, |_| false)
    }

    /// A view whose graph finds nodes through the atlas's numbers (see [`Ids`]).
    pub fn with_ids(
        snapshot: Snapshot<'a>,
        ids: &std::sync::Arc<Ids<'a>>,
        hidden: impl Fn(&Edge) -> bool,
    ) -> Self {
        let graph = Graph::with_ids(&snapshot, ids, hidden);
        let shortest = snapshot.commands.iter().map(|_| OnceCell::new()).collect();
        Self {
            snapshot,
            graph,
            shortest,
            index: OnceCell::new(),
        }
    }

    /// A view whose shortest paths skip the edges for which `hidden` is true. Callers and
    /// `reach_all` still see them: in a comparison they are the removed edges, drawn but not taken.
    pub fn with_hidden(snapshot: Snapshot<'a>, hidden: impl Fn(&Edge) -> bool) -> Self {
        let graph = Graph::with_hidden(&snapshot, hidden);
        let shortest = snapshot.commands.iter().map(|_| OnceCell::new()).collect();
        Self {
            snapshot,
            graph,
            shortest,
            index: OnceCell::new(),
        }
    }

    fn command_index(&self, id: &str) -> Option<usize> {
        self.snapshot.commands.iter().position(|c| c.id == id)
    }

    /// Shortest paths from command `i`'s handler, computed once per view.
    pub fn shortest_at(&self, i: usize) -> Option<&Reach<'a>> {
        let c = self.snapshot.commands.get(i)?;
        let root = self.graph.node(&c.root)?;
        Some(self.shortest[i].get_or_init(|| self.graph.bfs(root)))
    }

    pub fn shortest(&self, command: &str) -> Option<&Reach<'a>> {
        self.shortest_at(self.command_index(command)?)
    }

    /// Function ids and edges from the command's handler to `id`, or None when unreachable.
    pub fn path_to(&self, command: &str, id: &str) -> Option<(Vec<&'a str>, Vec<&'a Edge>)> {
        let reach = self.shortest(command)?;
        let n = self.graph.node(id).filter(|&n| reach.has(n))?;
        let (nodes, edges) = reach.chain(n);
        Some((nodes.into_iter().map(|n| self.graph.id(n)).collect(), edges))
    }

    /// Every command that reaches `id`, nearest first (steps, indirect crossings, command order).
    /// One search backwards from `id`; the path, needed only for the names of indirect boundaries,
    /// is walked forward from each handler and equals the one `shortest` gives.
    pub fn kinship(&self, id: &str) -> Vec<Kin<'a>> {
        let Some(n) = self.graph.node(id) else {
            return Vec::new();
        };
        let t = self.graph.toward(&[n]);
        let mut out: Vec<Kin<'a>> = Vec::new();
        for &c in &self.snapshot.commands {
            let Some(root) = self.graph.node(&c.root) else {
                continue;
            };
            if t.hops[root as usize] == u32::MAX {
                continue;
            }
            let (d, ind) = (t.hops[root as usize] + 1, t.ind[root as usize]);
            let edges = if ind > 0 {
                self.graph
                    .walk(root, &t)
                    .map(|(_, e)| e)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut via: Vec<String> = Vec::new();
            for e in edges.iter().filter(|e| e.kind.is_indirect()) {
                let name = e.via.as_deref().unwrap_or("").replacen(" ⇢", "", 1);
                if !via.contains(&name) {
                    via.push(name);
                }
            }
            out.push(Kin {
                command: c,
                d,
                ind,
                via,
            });
        }
        out.sort_by(|a, b| a.d.cmp(&b.d).then(a.ind.cmp(&b.ind)));
        out
    }

    /// For each command in order: how many functions its shortest paths reach (the handler included)
    /// and the most steps among them. (0, 0) when the handler is not a function.
    pub fn reach_counts(&self) -> Vec<(u32, u32)> {
        let starts: Vec<_> = self
            .snapshot
            .commands
            .iter()
            .map(|c| self.graph.node(&c.root))
            .collect();
        self.graph.reach_counts(&starts)
    }

    pub fn nearest_command(&self, id: &str) -> Option<Kin<'a>> {
        self.kinship(id).into_iter().next()
    }

    /// Callers of `id` with the edge and its position in the caller's list, in snapshot edge order.
    pub fn callers(&self, id: &str) -> Vec<(&'a str, usize, &'a Edge)> {
        let Some(t) = self.graph.node(id) else {
            return Vec::new();
        };
        let mut out: Vec<(&'a str, usize, &'a Edge)> = self
            .graph
            .arcs_into(t)
            .map(|(u, i, e)| (self.graph.id(u), i, e))
            .collect();
        // in the order of the snapshot's edge lists
        out.sort_by_key(|&(from, i, _)| (self.snapshot.edges.get_index_of(from), i));
        out
    }

    /// Every node reachable from `start` over all listed edges, removed ones included: the start
    /// first, then depth first (a stack, each node marked when pushed).
    pub fn reach_all(&self, start: &str) -> Vec<&'a str> {
        let Some(s) = self.graph.node(start) else {
            return Vec::new();
        };
        let mut mark = vec![false; self.graph.len()];
        mark[s as usize] = true;
        let (mut seen, mut stack) = (vec![self.graph.id(s)], vec![s]);
        while let Some(u) = stack.pop() {
            for (v, _) in self.graph.out(u) {
                if !std::mem::replace(&mut mark[v as usize], true) {
                    seen.push(self.graph.id(v));
                    stack.push(v);
                }
            }
        }
        seen
    }

    /// The first search of a view builds its index; later ones reuse it.
    pub fn search(&self, query: &str) -> Vec<SearchHit<'a>> {
        self.index
            .get_or_init(|| SearchIndex::new(&self.snapshot))
            .search(query)
    }
}
