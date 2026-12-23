//! Questions about one snapshot: shortest paths from each command, kinship, callers, search.

use crate::graph::{Graph, Ids, Node, Reach, Toward};
use crate::search::{SearchHit, SearchIndex};
use crate::tests_for::{Start, UnmatCache};
use atlas_model::Snapshot;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::{Command, Edge, EdgeKind, Function};
use std::cell::{OnceCell, RefCell};

pub struct View<'a> {
    pub snapshot: Snapshot<'a>,
    pub graph: Graph<'a>,
    shortest: Vec<OnceCell<Reach<'a>>>,
    index: RefCell<Option<SearchIndex<'a>>>,
    reached: OnceCell<Vec<Reached>>,
}

/// Whether some command reaches a function, and if not, whether library code calls it
/// (DATA-SCHEMA 3장 `libTrait`). Edges are not added for library calls: this only sorts the
/// functions no command reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reached {
    /// a command's handler reaches it (its kinship list is not empty)
    Command,
    /// no command reaches it, and it implements a trait from outside the workspace
    Library,
    /// no command reaches it, but a [`Reached::Library`] function does
    UnderLibrary,
    /// nothing above
    Nowhere,
}

impl Reached {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Library => "library",
            Self::UnderLibrary => "underLibrary",
            Self::Nowhere => "nowhere",
        }
    }
}

/// The functions no command reaches, in snapshot order, split by [`Reached`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Unreached<'a> {
    pub library: Vec<&'a str>,
    pub under_library: Vec<&'a str>,
    pub nowhere: Vec<&'a str>,
    /// `libTrait` of the `library` functions with how many implement it: most first, a tie in
    /// the order the traits first come
    pub traits: Vec<(&'a str, usize)>,
}

/// How [`Unreached::nowhere`] functions partition across test and example roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NowhereReach<'a> {
    /// Both test and example root sets were collected; the four lists partition
    /// [`Unreached::nowhere`] without overlap, in snapshot order.
    Complete {
        test_only: Vec<&'a str>,
        example_only: Vec<&'a str>,
        test_and_example: Vec<&'a str>,
        unreached: Vec<&'a str>,
    },
    /// At least one root set (tests or examples) was missing from the input, so the four
    /// categories are left uncounted.
    Unknown,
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
            index: RefCell::new(None),
            reached: OnceCell::new(),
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
            index: RefCell::new(None),
            reached: OnceCell::new(),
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

    /// Function ids and edges of a shortest path from `from` to `to` over the edges searches
    /// follow (call contexts included), or None when `to` is unreachable. `from == to` is the path
    /// of that one function.
    pub fn path_between(&self, from: &str, to: &str) -> Option<(Vec<&'a str>, Vec<&'a Edge>)> {
        let (start, end) = (self.graph.node(from)?, self.graph.node(to)?);
        let t = self
            .graph
            .toward_until(&[end], |layer| layer.contains(&start));
        let (nodes, edges) = self.graph.walk(start, &t)?;
        Some((nodes.into_iter().map(|n| self.graph.id(n)).collect(), edges))
    }

    /// Command `c`, whose handler is node `root`, as a [`Kin`] of the target of `t`.
    fn kin(&self, c: &'a Command, root: Node, t: &Toward) -> Kin<'a> {
        let (d, ind) = (t.hops[root as usize] + 1, t.ind[root as usize]);
        let edges = if ind > 0 {
            self.graph.walk(root, t).map(|(_, e)| e).unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut via: Vec<String> = Vec::new();
        for e in edges.iter().filter(|e| e.kind.is_indirect()) {
            // an edge without its own name (a `tokio::spawn` has none) takes its kind's, as the
            // help text names them
            let name = match (e.via.as_deref(), e.kind) {
                (Some(v), _) => v.replacen(" ⇢", "", 1),
                (None, EdgeKind::Chan) => "채널".into(),
                (None, EdgeKind::Spawn) => "별도 태스크".into(),
                (None, _) => "네트워크".into(),
            };
            if !via.contains(&name) {
                via.push(name);
            }
        }
        Kin {
            command: c,
            d,
            ind,
            via,
        }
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
            out.push(self.kin(c, root, &t));
        }
        out.sort_by(|a, b| a.d.cmp(&b.d).then(a.ind.cmp(&b.ind)));
        out
    }

    /// Number of commands reaching a target, without reconstructing their paths.
    pub fn command_count_for(&self, id: &str) -> usize {
        let Some(n) = self.graph.node(id) else {
            return 0;
        };
        self.commands_reaching(n, &self.command_roots())
    }

    /// The weights of the `roots` that reach `n` added up: one search backwards.
    fn commands_reaching(&self, n: Node, roots: &FxHashMap<Node, usize>) -> usize {
        let reaches = self.graph.reaches(n);
        let roots = roots.iter().filter(|&(&root, _)| reaches[root as usize]);
        roots.map(|(_, weight)| weight).sum()
    }

    fn command_roots(&self) -> FxHashMap<Node, usize> {
        let mut roots = FxHashMap::default();
        for c in &self.snapshot.commands {
            if let Some(root) = self.graph.node(&c.root) {
                *roots.entry(root).or_default() += 1;
            }
        }
        roots
    }

    /// Forward searches, 64 distinct handlers at a time, weighted by command multiplicity.
    pub fn command_counts_batch(&self, targets: &[Node]) -> Vec<usize> {
        self.count_from_roots(targets, self.command_roots(), || true)
            .unwrap()
    }

    fn count_from_roots(
        &self,
        targets: &[Node],
        roots: FxHashMap<Node, usize>,
        proceed: impl FnMut() -> bool,
    ) -> Option<Vec<usize>> {
        let sources = roots
            .into_iter()
            .map(|(root, weight)| (weight, std::iter::once(Start::State(root))));
        self.graph
            .counts_from_starts(targets, sources, &UnmatCache::default(), proceed)
    }

    /// Search from the smaller side. `proceed` is asked once for each function or handler searched
    /// from, before its search; there is no answer once it returns false.
    pub fn command_counts_while(
        &self,
        targets: &[Node],
        mut proceed: impl FnMut() -> bool,
    ) -> Option<Vec<usize>> {
        let roots = self.command_roots();
        if targets.len() <= roots.len() {
            targets
                .iter()
                .map(|&n| proceed().then(|| self.commands_reaching(n, &roots)))
                .collect()
        } else {
            self.count_from_roots(targets, roots, proceed)
        }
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

    /// The first of [`View::kinship`]: the backward search stops at the first layer that holds a
    /// command's handler (the layers after it hold only farther ones), and only that command's
    /// path is walked.
    pub fn nearest_command(&self, id: &str) -> Option<Kin<'a>> {
        let n = self.graph.node(id)?;
        let roots: Vec<Option<Node>> = self
            .snapshot
            .commands
            .iter()
            .map(|c| self.graph.node(&c.root))
            .collect();
        let mut is_root = vec![false; self.graph.len()];
        for &r in roots.iter().flatten() {
            is_root[r as usize] = true;
        }
        let t = self
            .graph
            .toward_until(&[n], |layer| layer.iter().any(|&v| is_root[v as usize]));
        // the least (steps, indirect crossings), the first in command order among equals: what
        // the stable sort of `kinship` puts first
        let mut best: Option<(u32, u32, usize, Node)> = None;
        for (i, r) in roots.iter().enumerate() {
            let Some(r) = *r else { continue };
            let h = t.hops[r as usize];
            if h == u32::MAX {
                continue;
            }
            let key = (h, t.ind[r as usize]);
            if best.is_none_or(|(bh, bi, _, _)| key < (bh, bi)) {
                best = Some((key.0, key.1, i, r));
            }
        }
        let (_, _, i, r) = best?;
        Some(self.kin(self.snapshot.commands[i], r, &t))
    }

    /// Puts in a search index made elsewhere, for example on another thread with
    /// [`SearchIndex::new`] from this view's `snapshot` and `graph` (a view cannot be shared
    /// between threads, its fields can), or with [`SearchIndex::add_functions`] from
    /// [`SearchIndex::empty`] of this view's `snapshot` (then the first search or
    /// [`View::prepare_search`] reads the graph). Searches use it from then on.
    pub fn set_search_index(&self, index: SearchIndex<'a>) {
        *self.index.borrow_mut() = Some(index);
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
    /// first, then depth first (a stack, each node marked when pushed), respecting call contexts.
    pub fn reach_all(&self, start: &str) -> Vec<&'a str> {
        let Some(s) = self.graph.node(start) else {
            return Vec::new();
        };
        self.graph
            .reach_all_nodes(s)
            .into_iter()
            .map(|n| self.graph.id(n))
            .collect()
    }

    /// Each function node's [`Reached`], in snapshot order (computed once per view).
    fn reached_all(&self) -> &[Reached] {
        self.reached.get_or_init(|| {
            let g = &self.graph;
            let roots: Vec<Node> = self
                .snapshot
                .commands
                .iter()
                .filter_map(|c| g.node(&c.root))
                .collect();
            let by_command = g.reached_from(&roots);
            let marked = |n: Node| {
                self.snapshot
                    .functions
                    .get_index(n as usize)
                    .is_some_and(|(_, f)| f.lib_trait.is_some())
            };
            let library: Vec<Node> = g
                .functions()
                .filter(|&n| !by_command[n as usize] && marked(n))
                .collect();
            let by_library = g.reached_from(&library);
            g.functions()
                .map(|n| {
                    if by_command[n as usize] {
                        Reached::Command
                    } else if marked(n) {
                        Reached::Library
                    } else if by_library[n as usize] {
                        Reached::UnderLibrary
                    } else {
                        Reached::Nowhere
                    }
                })
                .collect()
        })
    }

    /// Whether a command reaches function `id`, and if not, whether library code calls it. None
    /// for an id that is no function of the snapshot.
    pub fn reached(&self, id: &str) -> Option<Reached> {
        let n = self.graph.node(id).filter(|&n| self.graph.is_function(n))?;
        self.reached_all().get(n as usize).copied()
    }

    /// The functions no command reaches, split by [`Reached`].
    pub fn unreached(&self) -> Unreached<'a> {
        let mut u = Unreached::default();
        let mut traits: atlas_model::fx::FxIndexMap<&'a str, usize> = Default::default();
        for ((&id, f), r) in self.snapshot.functions.iter().zip(self.reached_all()) {
            match r {
                Reached::Command => {}
                Reached::Library => {
                    u.library.push(id);
                    if let Some(t) = f.lib_trait.as_deref() {
                        *traits.entry(t).or_default() += 1;
                    }
                }
                Reached::UnderLibrary => u.under_library.push(id),
                Reached::Nowhere => u.nowhere.push(id),
            }
        }
        u.traits = traits.into_iter().collect();
        u.traits.sort_by_key(|a| std::cmp::Reverse(a.1));
        u
    }

    /// Partitions [`Unreached::nowhere`] by reachability from `test_roots` and `example_roots`,
    /// using [`Graph::reached_from`]. Returns [`NowhereReach::Unknown`] when either root set is
    /// missing (`None`).
    pub fn nowhere_reach(
        &self,
        test_roots: Option<&[&str]>,
        example_roots: Option<&[&str]>,
    ) -> NowhereReach<'a> {
        let (Some(tests), Some(examples)) = (test_roots, example_roots) else {
            return NowhereReach::Unknown;
        };
        let g = &self.graph;
        let test_nodes: Vec<Node> = tests.iter().filter_map(|id| g.node(id)).collect();
        let example_nodes: Vec<Node> = examples.iter().filter_map(|id| g.node(id)).collect();
        let by_test = g.reached_from(&test_nodes);
        let by_example = g.reached_from(&example_nodes);
        let classes = self.reached_all();
        let mut test_only = Vec::new();
        let mut example_only = Vec::new();
        let mut test_and_example = Vec::new();
        let mut unreached = Vec::new();
        for ((&id, _), &r) in self.snapshot.functions.iter().zip(classes) {
            if r != Reached::Nowhere {
                continue;
            }
            let Some(n) = g.node(id) else {
                unreached.push(id);
                continue;
            };
            match (by_test[n as usize], by_example[n as usize]) {
                (true, false) => test_only.push(id),
                (false, true) => example_only.push(id),
                (true, true) => test_and_example.push(id),
                (false, false) => unreached.push(id),
            }
        }
        NowhereReach::Complete {
            test_only,
            example_only,
            test_and_example,
            unreached,
        }
    }

    /// For a function no command reaches: the [`Reached::Library`] functions that reach it (itself
    /// included when it is one), fewest steps first, then in snapshot order.
    pub fn library_callers(&self, id: &str) -> Vec<&'a str> {
        let Some(n) = self.graph.node(id) else {
            return Vec::new();
        };
        if self.reached(id) == Some(Reached::Command) {
            return Vec::new();
        }
        let t = self.graph.toward(&[n]);
        let classes = self.reached_all();
        let mut hits: Vec<(u32, Node)> = self
            .graph
            .functions()
            .filter(|&m| classes[m as usize] == Reached::Library && t.hops[m as usize] != u32::MAX)
            .map(|m| (t.hops[m as usize], m))
            .collect();
        hits.sort_unstable();
        hits.into_iter().map(|(_, m)| self.graph.id(m)).collect()
    }

    /// The first search of a view finishes its index; later ones reuse it.
    pub fn search(&self, query: &str) -> Vec<SearchHit<'a>> {
        self.search_in(query, |_| true)
    }

    /// [`View::search`] among the functions `keep` passes (see [`SearchIndex::search_in`]).
    pub fn search_in(&self, query: &str, keep: impl Fn(&Function) -> bool) -> Vec<SearchHit<'a>> {
        while !self.prepare_search(usize::MAX) {}
        let ix = self.index.borrow();
        ix.as_ref()
            .map(|ix| ix.search_in(query, &self.graph, keep))
            .unwrap_or_default()
    }

    /// Builds the search index a little: up to `n` more functions (see
    /// [`SearchIndex::build_some`]). True when it is complete. The viewer calls this while the page
    /// is idle, so that the first search does not wait for the whole index.
    pub fn prepare_search(&self, n: usize) -> bool {
        let mut ix = self.index.borrow_mut();
        let ix = ix.get_or_insert_with(|| SearchIndex::empty(&self.snapshot));
        ix.build_some(n, &self.snapshot, &self.graph)
    }
}
