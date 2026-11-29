//! A snapshot as an indexed graph. Node numbers follow snapshot function order; edge targets that
//! are not functions (never the case in valid data) get numbers after them. Edges are stored in
//! flat arrays (compressed sparse rows) so a traversal touches contiguous memory.

use atlas_model::Snapshot;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::Edge;
use std::collections::VecDeque;

pub type Node = u32;

const NONE: u32 = u32::MAX;

/// Numbers for every function id and every edge target in an atlas, made once when the atlas is
/// read. A snapshot's graph then finds its nodes by record address instead of hashing id strings
/// (the strings of 200k edges are spread over memory, and hashing them was most of a graph's cost).
pub struct Ids<'a> {
    names: Vec<&'a str>,
    index: FxHashMap<&'a str, u32>,
    /// function record address → number of its id
    function: ByAddress,
    /// edge record address → number of its target id
    target: ByAddress,
}

/// Numbers of records by the record's address. The records sit in a few lists of the atlas (the
/// base's and each commit's), so a record is found by the list it is in (a binary search over the
/// lists' starts, which stay in cache) and its place there, instead of hashing into a table as
/// large as the records.
struct ByAddress {
    /// first address, end address and first number of each list, by first address
    lists: Vec<(usize, usize, usize)>,
    numbers: Vec<u32>,
    size: usize,
}

impl ByAddress {
    fn new<T>() -> Self {
        Self {
            lists: Vec::new(),
            numbers: Vec::new(),
            size: std::mem::size_of::<T>().max(1),
        }
    }

    /// Numbers the records of `list` in order.
    fn add<'a, T>(&mut self, list: &'a [T], number: impl FnMut(&'a T) -> u32) {
        if list.is_empty() {
            return;
        }
        let first = list.as_ptr() as usize;
        let at = self.numbers.len();
        self.numbers.extend(list.iter().map(number));
        self.lists.push((first, first + list.len() * self.size, at));
    }

    fn finish(&mut self) {
        self.lists.sort_unstable_by_key(|&(first, _, _)| first);
    }

    /// The number of the record `x`, which must be in one of the lists.
    fn get<T>(&self, x: &T) -> u32 {
        let a = std::ptr::from_ref(x) as usize;
        let i = self.lists.partition_point(|&(first, _, _)| first <= a);
        let (first, end, at) = self.lists[i.checked_sub(1).expect("a record of the atlas")];
        assert!(a < end, "a record of the atlas");
        self.numbers[at + (a - first) / self.size]
    }
}

impl<'a> Ids<'a> {
    pub fn new(atlas: &'a atlas_model::Atlas) -> Self {
        let mut names = Vec::new();
        let mut index = FxHashMap::default();
        let mut function = ByAddress::new::<atlas_model::schema::Function>();
        let mut target = ByAddress::new::<Edge>();
        let mut functions: Vec<&'a [atlas_model::schema::Function]> = vec![&atlas.base.functions];
        let mut edges: Vec<&'a [Edge]> = vec![&atlas.base.edges];
        for c in atlas.commits() {
            let Some(d) = &c.delta else { continue };
            if let Some(fx) = &d.functions {
                functions.extend(fx.added.as_deref());
                functions.extend(fx.modified.as_deref());
            }
            if let Some(ex) = &d.edges {
                edges.extend(ex.added.as_deref());
            }
        }
        for list in functions {
            function.add(list, |f| intern(&mut names, &mut index, &f.id));
        }
        for list in edges {
            target.add(list, |e| intern(&mut names, &mut index, &e.to));
        }
        function.finish();
        target.finish();
        Ids {
            names,
            index,
            function,
            target,
        }
    }
}

fn intern<'a>(names: &mut Vec<&'a str>, index: &mut FxHashMap<&'a str, u32>, id: &'a str) -> u32 {
    *index.entry(id).or_insert_with(|| {
        names.push(id);
        (names.len() - 1) as u32
    })
}

/// What a node is looked up for while a graph is built.
enum Key<'s> {
    Source(&'s str),
    Target(&'s Edge),
}

/// Targets of every edge list in one array, and for each source node its list and where its
/// targets start.
type Lists<'b, 's> = (Vec<Node>, Vec<Option<(usize, &'b [&'s Edge])>>);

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

    fn build(
        n: usize,
        start: &[u32],
        to: &[Node],
        indirect: &[bool],
        follow: &[bool],
        edges: &[&'s Edge],
    ) -> Option<Self> {
        if !edges.iter().any(|e| e.ctx.is_some()) {
            return None;
        }
        let mut state_node: Vec<Node> = (0..n).map(|i| i as Node).collect();
        let mut state_ctx: Vec<Option<&'s str>> = vec![None; n];
        let mut state_map: FxHashMap<(Node, &'s str), u32> = FxHashMap::default();
        let mut per_node: Vec<Vec<u32>> = (0..n).map(|i| vec![i as u32]).collect();
        let mut intern_state = |u: Node, c: &'s str| -> u32 {
            *state_map.entry((u, c)).or_insert_with(|| {
                let id = u32::try_from(state_node.len()).expect("fewer than 4 billion states");
                state_node.push(u);
                state_ctx.push(Some(c));
                per_node[u as usize].push(id);
                id
            })
        };
        for u in 0..n {
            for a in start[u] as usize..start[u + 1] as usize {
                let v = to[a];
                if let Some(rules) = edges[a].ctx.as_deref() {
                    for r in rules {
                        if let Some(cf) = r.from.as_deref() {
                            intern_state(u as Node, cf);
                        }
                        if let Some(ct) = r.to.as_deref() {
                            intern_state(v, ct);
                        }
                    }
                }
            }
        }
        let s_len = state_node.len();
        let mut ns_start = Vec::with_capacity(n + 1);
        let mut ns_list = Vec::with_capacity(s_len);
        for list in per_node {
            ns_start.push(ns_list.len() as u32);
            ns_list.extend(list);
        }
        ns_start.push(ns_list.len() as u32);

        let mut s_start = Vec::with_capacity(s_len + 1);
        let mut s_to = Vec::with_capacity(edges.len());
        let mut s_indirect = Vec::with_capacity(edges.len());
        let mut s_follow = Vec::with_capacity(edges.len());
        let mut s_edges = Vec::with_capacity(edges.len());
        let mut s_canon_arc = Vec::with_capacity(edges.len());
        let mut indeg = vec![0u32; s_len + 1];

        for st in 0..s_len {
            s_start.push(u32::try_from(s_to.len()).expect("fewer than 4 billion state arcs"));
            let u = state_node[st] as usize;
            let cur = state_ctx[st];
            for a in start[u] as usize..start[u + 1] as usize {
                let v = to[a];
                let e = edges[a];
                for next in e.step_ctx(cur) {
                    let vst = match next {
                        None => v,
                        Some(ct) => state_map[&(v, ct)],
                    };
                    s_to.push(vst);
                    s_indirect.push(indirect[a]);
                    s_follow.push(follow[a]);
                    s_edges.push(e);
                    s_canon_arc.push(a as u32);
                    indeg[vst as usize + 1] += 1;
                }
            }
        }
        s_start.push(s_to.len() as u32);
        for i in 0..s_len {
            indeg[i + 1] += indeg[i];
        }
        let s_rstart = indeg.clone();
        let mut fill = indeg;
        let sm = s_to.len();
        let mut s_rarc = vec![0u32; sm];
        let mut s_from = vec![0u32; sm];
        for st in 0..s_len {
            for a in s_start[st]..s_start[st + 1] {
                let t = s_to[a as usize] as usize;
                s_rarc[fill[t] as usize] = a;
                s_from[a as usize] = st as u32;
                fill[t] += 1;
            }
        }
        Some(CtxGraph {
            state_node,
            state_map,
            ns_start,
            ns_list,
            start: s_start,
            to: s_to,
            indirect: s_indirect,
            follow: s_follow,
            edges: s_edges,
            canon_arc: s_canon_arc,
            from: s_from,
            rstart: s_rstart,
            rarc: s_rarc,
        })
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

impl<'s> Reach<'s> {
    fn state_of(&self, n: Node) -> Option<u32> {
        match &self.ctx {
            None => self.steps.get(n as usize).filter(|s| s.d > 0).map(|_| n),
            Some(c) => c
                .best_state
                .get(n as usize)
                .copied()
                .filter(|&st| st != NONE),
        }
    }

    fn node_of(&self, st: u32) -> Node {
        match &self.ctx {
            None => st,
            Some(c) => c.state_node[st as usize],
        }
    }

    pub fn get(&self, n: Node) -> Option<Step<'s>> {
        let st = self.state_of(n)?;
        let s = self.steps.get(st as usize).filter(|s| s.d > 0)?;
        Some(Step {
            d: s.d,
            ind: s.ind,
            prev: (s.prev != NONE).then(|| self.node_of(s.prev)),
            edge: s.edge,
        })
    }

    /// Reached canonical nodes, first reached first. The start comes first.
    pub fn order(&self) -> &[Node] {
        &self.order
    }

    pub fn has(&self, n: Node) -> bool {
        self.state_of(n).is_some()
    }

    /// Nodes and edges from the start to `n`, like `chainOf` in viewer/src/engine.ts.
    pub fn chain(&self, n: Node) -> (Vec<Node>, Vec<&'s Edge>) {
        let (mut ids, mut edges) = (Vec::new(), Vec::new());
        let Some(mut cur) = self.state_of(n) else {
            return (ids, edges);
        };
        while let Some(s) = self.steps.get(cur as usize).filter(|s| s.d > 0) {
            ids.push(self.node_of(cur));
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

    /// Number of indirect outgoing edges leaving reached states of this search (deduplicated per
    /// canonical edge), for the command summary header.
    pub fn active_indirect_count(&self, g: &Graph<'s>) -> usize {
        let Some(cg) = &g.ctx else {
            return self
                .order
                .iter()
                .map(|&n| g.out(n).filter(|(_, e)| e.kind.is_indirect()).count())
                .sum();
        };
        let mut seen = vec![false; g.edges.len()];
        let mut count = 0;
        for (st, slot) in self.steps.iter().enumerate() {
            if slot.d == 0 {
                continue;
            }
            for a in cg.arcs(st as u32) {
                let ca = cg.canon_arc[a] as usize;
                if cg.indirect[a] && !std::mem::replace(&mut seen[ca], true) {
                    count += 1;
                }
            }
        }
        count
    }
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
    pub fn new(s: &Snapshot<'s>) -> Self {
        Self::with_hidden(s, |_| false)
    }

    /// A graph whose searches skip the edges for which `hidden` is true. `out` still lists them.
    pub fn with_hidden(s: &Snapshot<'s>, hidden: impl Fn(&Edge) -> bool) -> Self {
        let mut ids: Vec<&'s str> = s.functions.keys().copied().collect();
        let functions = ids.len();
        let mut index: FxHashMap<&'s str, Node> =
            FxHashMap::with_capacity_and_hasher(functions, Default::default());
        for (i, &id) in ids.iter().enumerate() {
            index.entry(id).or_insert(i as Node);
        }
        let mut intern = |id: &'s str, ids: &mut Vec<&'s str>| -> Node {
            *index.entry(id).or_insert_with(|| {
                ids.push(id);
                Node::try_from(ids.len() - 1).expect("fewer than 4 billion functions")
            })
        };
        let lists = Self::lists(s, &mut ids, |k, ids| match k {
            Key::Source(id) => intern(id, ids),
            Key::Target(e) => intern(&e.to, ids),
        });
        Self::assemble(ids, Lookup::Own(index), functions, lists, hidden)
    }

    /// The same graph as `with_hidden`, finding nodes through the atlas's numbers.
    pub fn with_ids(
        s: &Snapshot<'s>,
        shared: &std::sync::Arc<Ids<'s>>,
        hidden: impl Fn(&Edge) -> bool,
    ) -> Self {
        let mut ids: Vec<&'s str> = Vec::with_capacity(s.functions.len());
        let mut node_of = vec![NONE; shared.names.len()];
        let mut number = |n: u32, ids: &mut Vec<&'s str>| -> Node {
            let slot = &mut node_of[n as usize];
            if *slot == NONE {
                ids.push(shared.names[n as usize]);
                *slot = (ids.len() - 1) as Node;
            }
            *slot
        };
        for f in s.functions.values() {
            let n = shared.function.get(*f);
            number(n, &mut ids);
        }
        let functions = ids.len();
        let lists = Self::lists(s, &mut ids, |k, ids| match k {
            Key::Source(id) => number(shared.index[id], ids),
            Key::Target(e) => number(shared.target.get(e), ids),
        });
        Self::assemble(
            ids,
            Lookup::Shared(std::sync::Arc::clone(shared), node_of),
            functions,
            lists,
            hidden,
        )
    }

    /// Every edge list with its source node and the nodes of its targets (in one flat array).
    fn lists<'b>(
        s: &'b Snapshot<'s>,
        ids: &mut Vec<&'s str>,
        mut node: impl FnMut(Key<'s>, &mut Vec<&'s str>) -> Node,
    ) -> Lists<'b, 's> {
        let m: usize = s.edges.values().map(Vec::len).sum();
        let mut targets: Vec<Node> = Vec::with_capacity(m);
        let mut list_of: Vec<Option<(usize, &'b [&'s Edge])>> = Vec::new();
        for (&from, list) in &s.edges {
            let f = node(Key::Source(from), ids) as usize;
            let at = targets.len();
            for &e in list {
                targets.push(node(Key::Target(e), ids));
            }
            if list_of.len() <= f {
                list_of.resize(f + 1, None);
            }
            list_of[f] = Some((at, list.as_slice()));
        }
        (targets, list_of)
    }

    fn assemble(
        ids: Vec<&'s str>,
        lookup: Lookup<'s>,
        functions: usize,
        (targets, mut list_of): Lists<'_, 's>,
        hidden: impl Fn(&Edge) -> bool,
    ) -> Self {
        let n = ids.len();
        let m = targets.len();
        list_of.resize(n, None);
        let (mut start, mut to, mut indirect, mut edges) = (
            Vec::with_capacity(n + 1),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
        );
        let mut follow = Vec::with_capacity(m);
        let mut indeg = vec![0u32; n + 1];
        for l in &list_of {
            start.push(u32::try_from(to.len()).expect("fewer than 4 billion edges"));
            let Some((at, list)) = *l else { continue };
            for (i, &e) in list.iter().enumerate() {
                let t = targets[at + i];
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
        let mut rarc = vec![0; m];
        let mut from = vec![0; m];
        for u in 0..n {
            for a in start[u]..start[u + 1] {
                let t = to[a as usize] as usize;
                rarc[fill[t] as usize] = a;
                from[a as usize] = u as Node;
                fill[t] += 1;
            }
        }
        let ctx = CtxGraph::build(n, &start, &to, &indirect, &follow, &edges);
        Graph {
            ids,
            lookup,
            functions,
            start,
            to,
            indirect,
            edges,
            follow,
            from,
            rstart,
            rarc,
            ctx,
        }
    }

    pub fn node(&self, id: &str) -> Option<Node> {
        match &self.lookup {
            Lookup::Own(m) => m.get(id).copied(),
            Lookup::Shared(ids, node_of) => ids
                .index
                .get(id)
                .map(|&n| node_of[n as usize])
                .filter(|&n| n != NONE),
        }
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

    /// Shortest paths from `start`. A node's path has the fewest steps, then the fewest indirect
    /// crossings; among paths equal in both, the first when paths are compared arc by arc from the
    /// start in data order. Steps are settled one layer at a time, so a layer's labels are final
    /// before the next layer reads them.
    pub fn bfs(&self, start: Node) -> Reach<'s> {
        let Some(cg) = &self.ctx else {
            let mut steps = vec![EMPTY; self.ids.len()];
            steps[start as usize] = Slot {
                d: 1,
                ind: 0,
                prev: NONE,
                edge: None,
            };
            // position of each reached node in `order` (the rank of its path), and the arc taken to it
            let mut pos = vec![0u32; self.ids.len()];
            let mut via = vec![0u32; self.ids.len()];
            let mut order = vec![start];
            let mut layer_start = 0;
            let mut next: Vec<Node> = Vec::new();
            while layer_start < order.len() {
                let layer_end = order.len();
                next.clear();
                for &u in &order[layer_start..layer_end] {
                    let bu = steps[u as usize];
                    for a in self.arcs(u) {
                        if !self.follow[a] {
                            continue;
                        }
                        let v = self.to[a] as usize;
                        let ni = bu.ind + u32::from(self.indirect[a]);
                        let bv = &mut steps[v];
                        if bv.d == 0 || (bv.d == bu.d + 1 && ni < bv.ind) {
                            if bv.d == 0 {
                                next.push(v as Node);
                            }
                            *bv = Slot {
                                d: bu.d + 1,
                                ind: ni,
                                prev: u,
                                edge: Some(self.edges[a]),
                            };
                            via[v] = a as u32;
                        }
                    }
                }
                // the next layer in the order of its paths: by the rank of the node before, then the arc
                next.sort_unstable_by_key(|&v| {
                    (u64::from(pos[steps[v as usize].prev as usize]) << 32)
                        | u64::from(via[v as usize])
                });
                layer_start = layer_end;
                for &v in &next {
                    pos[v as usize] = order.len() as u32;
                    order.push(v);
                }
            }
            return Reach {
                steps,
                ctx: None,
                order,
            };
        };

        let s_len = cg.state_node.len();
        let mut steps = vec![EMPTY; s_len];
        steps[start as usize] = Slot {
            d: 1,
            ind: 0,
            prev: NONE,
            edge: None,
        };
        let mut pos = vec![0u32; s_len];
        let mut via = vec![0u32; s_len];
        let mut s_order = vec![start];
        let mut best_state = vec![NONE; self.ids.len()];
        best_state[start as usize] = start;
        let mut order = vec![start];
        let mut layer_start = 0;
        let mut next: Vec<u32> = Vec::new();
        let mut new_nodes: Vec<Node> = Vec::new();
        while layer_start < s_order.len() {
            let layer_end = s_order.len();
            next.clear();
            for &u in &s_order[layer_start..layer_end] {
                let bu = steps[u as usize];
                for a in cg.arcs(u) {
                    if !cg.follow[a] {
                        continue;
                    }
                    let v = cg.to[a] as usize;
                    let ni = bu.ind + u32::from(cg.indirect[a]);
                    let bv = &mut steps[v];
                    if bv.d == 0 || (bv.d == bu.d + 1 && ni < bv.ind) {
                        if bv.d == 0 {
                            next.push(v as u32);
                        }
                        *bv = Slot {
                            d: bu.d + 1,
                            ind: ni,
                            prev: u,
                            edge: Some(cg.edges[a]),
                        };
                        via[v] = a as u32;
                    }
                }
            }
            next.sort_unstable_by_key(|&v| {
                (u64::from(pos[steps[v as usize].prev as usize]) << 32) | u64::from(via[v as usize])
            });
            layer_start = layer_end;
            new_nodes.clear();
            for &v in &next {
                pos[v as usize] = s_order.len() as u32;
                s_order.push(v);
                let cn = cg.state_node[v as usize];
                let slot = &mut best_state[cn as usize];
                if *slot == NONE {
                    *slot = v;
                    new_nodes.push(cn);
                } else {
                    let cur = steps[*slot as usize];
                    let cand = steps[v as usize];
                    if cand.d == cur.d && cand.ind < cur.ind {
                        *slot = v;
                    }
                }
            }
            new_nodes.sort_unstable_by_key(|&cn| pos[best_state[cn as usize] as usize]);
            order.extend_from_slice(&new_nodes);
        }
        Reach {
            steps,
            ctx: Some(ReachCtx {
                state_node: cg.state_node.clone(),
                best_state,
            }),
            order,
        }
    }

    /// Distances toward a set of targets, following edges backwards: for every node, the
    /// fewest steps to any target, then the fewest indirect crossings, then the earliest target in
    /// list order. Edges that searches skip are skipped here too.
    pub fn toward(&self, targets: &[Node]) -> Toward {
        self.toward_until(targets, |_| false)
    }

    /// [`Graph::toward`] that stops before going past a layer for which `enough` is true. Each
    /// layer (the targets first, then the nodes one step further each time) is handed to
    /// `enough` once its labels are final; the nodes beyond it stay unreached (`u32::MAX`).
    pub fn toward_until(
        &self,
        targets: &[Node],
        mut enough: impl FnMut(&[Node]) -> bool,
    ) -> Toward {
        let Some(cg) = &self.ctx else {
            let n = self.ids.len();
            let mut t = Toward {
                hops: vec![u32::MAX; n],
                ind: vec![0; n],
                first: vec![u32::MAX; n],
            };
            let mut layer: Vec<Node> = Vec::new();
            for (i, &x) in targets.iter().enumerate() {
                if t.hops[x as usize] == u32::MAX {
                    t.hops[x as usize] = 0;
                    t.first[x as usize] = i as u32;
                    layer.push(x);
                }
            }
            let mut next = Vec::new();
            let mut h = 0;
            while !layer.is_empty() {
                if enough(&layer) {
                    break;
                }
                next.clear();
                for &v in &layer {
                    let (iv, fv) = (t.ind[v as usize], t.first[v as usize]);
                    for &a in self.incoming(v) {
                        let a = a as usize;
                        if !self.follow[a] {
                            continue;
                        }
                        let u = self.from[a] as usize;
                        let ni = iv + u32::from(self.indirect[a]);
                        if t.hops[u] == u32::MAX {
                            t.hops[u] = h + 1;
                            t.ind[u] = ni;
                            t.first[u] = fv;
                            next.push(u as Node);
                        } else if t.hops[u] == h + 1 && (ni, fv) < (t.ind[u], t.first[u]) {
                            t.ind[u] = ni;
                            t.first[u] = fv;
                        }
                    }
                }
                std::mem::swap(&mut layer, &mut next);
                h += 1;
            }
            return t;
        };

        let n = self.ids.len();
        let s_len = cg.state_node.len();
        let mut t = Toward {
            hops: vec![u32::MAX; s_len],
            ind: vec![0; s_len],
            first: vec![u32::MAX; s_len],
        };
        let mut layer: Vec<u32> = Vec::new();
        for (i, &x) in targets.iter().enumerate() {
            for &st in cg.states_of(x) {
                if t.hops[st as usize] == u32::MAX {
                    t.hops[st as usize] = 0;
                    t.first[st as usize] = i as u32;
                    layer.push(st);
                }
            }
        }
        let mut next = Vec::new();
        let mut base_layer = Vec::new();
        let mut h = 0;
        while !layer.is_empty() {
            base_layer.clear();
            base_layer.extend(layer.iter().copied().filter(|&st| (st as usize) < n));
            if !base_layer.is_empty() && enough(&base_layer) {
                break;
            }
            next.clear();
            for &v in &layer {
                let (iv, fv) = (t.ind[v as usize], t.first[v as usize]);
                for &a in cg.incoming(v) {
                    let a = a as usize;
                    if !cg.follow[a] {
                        continue;
                    }
                    let u = cg.from[a] as usize;
                    let ni = iv + u32::from(cg.indirect[a]);
                    if t.hops[u] == u32::MAX {
                        t.hops[u] = h + 1;
                        t.ind[u] = ni;
                        t.first[u] = fv;
                        next.push(u as u32);
                    } else if t.hops[u] == h + 1 && (ni, fv) < (t.ind[u], t.first[u]) {
                        t.ind[u] = ni;
                        t.first[u] = fv;
                    }
                }
            }
            std::mem::swap(&mut layer, &mut next);
            h += 1;
        }
        t
    }

    /// The path `bfs(start)` gives to the target `toward` picks for `start`: from the start, the
    /// first arc in data order that stays on a best path. None when no target is reachable.
    pub fn walk(&self, start: Node, t: &Toward) -> Option<(Vec<Node>, Vec<&'s Edge>)> {
        if t.hops[start as usize] == u32::MAX {
            return None;
        }
        let Some(cg) = &self.ctx else {
            let (mut nodes, mut edges) = (vec![start], Vec::new());
            let mut u = start as usize;
            while t.hops[u] > 0 {
                let a = self
                    .arcs(u as Node)
                    .find(|&a| {
                        let v = self.to[a] as usize;
                        self.follow[a]
                            && t.hops[v] != u32::MAX
                            && t.hops[v] + 1 == t.hops[u]
                            && t.ind[v] + u32::from(self.indirect[a]) == t.ind[u]
                            && t.first[v] == t.first[u]
                    })
                    .expect("a node on a best path has an arc that continues it");
                u = self.to[a] as usize;
                nodes.push(u as Node);
                edges.push(self.edges[a]);
            }
            return Some((nodes, edges));
        };
        let (mut nodes, mut edges) = (vec![start], Vec::new());
        let mut u = start as usize;
        while t.hops[u] > 0 {
            let a = cg
                .arcs(u as u32)
                .find(|&a| {
                    let v = cg.to[a] as usize;
                    cg.follow[a]
                        && t.hops[v] != u32::MAX
                        && t.hops[v] + 1 == t.hops[u]
                        && t.ind[v] + u32::from(cg.indirect[a]) == t.ind[u]
                        && t.first[v] == t.first[u]
                })
                .expect("a state on a best path has an arc that continues it");
            u = cg.to[a] as usize;
            nodes.push(cg.state_node[u]);
            edges.push(cg.edges[a]);
        }
        Some((nodes, edges))
    }

    /// For each of up to 64 starts at a time: how many nodes the searches from it reach (the start
    /// included) and the most steps any of them takes (the start is 1). Unknown starts give (0, 0).
    pub fn reach_counts(&self, starts: &[Option<Node>]) -> Vec<(u32, u32)> {
        let Some(cg) = &self.ctx else {
            let n = self.ids.len();
            let mut out = vec![(0u32, 0u32); starts.len()];
            let (mut seen, mut front, mut next) = (vec![0u64; n], vec![0u64; n], vec![0u64; n]);
            for (chunk_no, chunk) in starts.chunks(64).enumerate() {
                seen.fill(0);
                front.fill(0);
                let mut active: Vec<Node> = Vec::new();
                for (bit, s) in chunk.iter().enumerate() {
                    if let Some(s) = *s {
                        let o = &mut out[chunk_no * 64 + bit];
                        *o = (1, 1);
                        if seen[s as usize] == 0 {
                            active.push(s);
                        }
                        seen[s as usize] |= 1 << bit;
                        front[s as usize] |= 1 << bit;
                    }
                }
                let mut steps = 1;
                let mut touched: Vec<Node> = Vec::new();
                while !active.is_empty() {
                    steps += 1;
                    touched.clear();
                    for &u in &active {
                        let fu = front[u as usize];
                        for a in self.arcs(u) {
                            if self.follow[a] {
                                let v = self.to[a] as usize;
                                let add = fu & !seen[v] & !next[v];
                                if add != 0 {
                                    if next[v] == 0 {
                                        touched.push(v as Node);
                                    }
                                    next[v] |= add;
                                }
                            }
                        }
                        front[u as usize] = 0;
                    }
                    active.clear();
                    for &v in &touched {
                        let bits = std::mem::take(&mut next[v as usize]);
                        seen[v as usize] |= bits;
                        front[v as usize] = bits;
                        active.push(v);
                        let mut b = bits;
                        while b != 0 {
                            let bit = b.trailing_zeros() as usize;
                            let o = &mut out[chunk_no * 64 + bit];
                            o.0 += 1;
                            o.1 = steps;
                            b &= b - 1;
                        }
                    }
                }
            }
            return out;
        };

        let n = self.ids.len();
        let s_len = cg.state_node.len();
        let mut out = vec![(0u32, 0u32); starts.len()];
        let (mut seen_st, mut front, mut next) =
            (vec![0u64; s_len], vec![0u64; s_len], vec![0u64; s_len]);
        let mut seen_node = vec![0u64; n];
        for (chunk_no, chunk) in starts.chunks(64).enumerate() {
            seen_st.fill(0);
            seen_node.fill(0);
            front.fill(0);
            let mut active: Vec<u32> = Vec::new();
            for (bit, s) in chunk.iter().enumerate() {
                if let Some(s) = *s {
                    let o = &mut out[chunk_no * 64 + bit];
                    *o = (1, 1);
                    if seen_st[s as usize] == 0 {
                        active.push(s);
                    }
                    seen_st[s as usize] |= 1 << bit;
                    seen_node[s as usize] |= 1 << bit;
                    front[s as usize] |= 1 << bit;
                }
            }
            let mut steps = 1;
            let mut touched: Vec<u32> = Vec::new();
            while !active.is_empty() {
                steps += 1;
                touched.clear();
                for &u in &active {
                    let fu = front[u as usize];
                    for a in cg.arcs(u) {
                        if cg.follow[a] {
                            let v = cg.to[a] as usize;
                            let add = fu & !seen_st[v] & !next[v];
                            if add != 0 {
                                if next[v] == 0 {
                                    touched.push(v as u32);
                                }
                                next[v] |= add;
                            }
                        }
                    }
                    front[u as usize] = 0;
                }
                active.clear();
                for &v in &touched {
                    let bits = std::mem::take(&mut next[v as usize]);
                    seen_st[v as usize] |= bits;
                    front[v as usize] = bits;
                    active.push(v);
                    let cn = cg.state_node[v as usize] as usize;
                    let newly = bits & !seen_node[cn];
                    seen_node[cn] |= newly;
                    let mut b = newly;
                    while b != 0 {
                        let bit = b.trailing_zeros() as usize;
                        let o = &mut out[chunk_no * 64 + bit];
                        o.0 += 1;
                        o.1 = steps;
                        b &= b - 1;
                    }
                }
            }
        }
        out
    }

    /// Breadth-first against the edges from all `targets` at once. For each node: the fewest steps
    /// to any target, and the earliest target in list order among those that close. This equals
    /// running `bfs` from the node and taking the first target with the fewest steps.
    pub fn nearest(&self, targets: &[Node]) -> Nearest {
        let mut st = self.nearest_states(targets);
        let n = self.ids.len();
        st.hops.truncate(n);
        st.first.truncate(n);
        Nearest {
            hops: st.hops,
            first: st.first,
        }
    }

    /// Like [`Graph::nearest`], retaining specialized context states (`>= n`) for
    /// [`Graph::query_nearest`].
    pub fn nearest_states(&self, targets: &[Node]) -> NearestStates {
        let Some(cg) = &self.ctx else {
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
                for p in self.callers_of(u) {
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
            return NearestStates { hops, first };
        };
        let s_len = cg.state_node.len();
        let (mut hops, mut first) = (vec![u32::MAX; s_len], vec![u32::MAX; s_len]);
        let mut q = VecDeque::new();
        for (i, &t) in targets.iter().enumerate() {
            for &st in cg.states_of(t) {
                if hops[st as usize] == u32::MAX {
                    hops[st as usize] = 0;
                    first[st as usize] = i as u32;
                    q.push_back(st);
                }
            }
        }
        while let Some(u) = q.pop_front() {
            let (hu, fu) = (hops[u as usize], first[u as usize]);
            for &a in cg.incoming(u) {
                if !cg.follow[a as usize] {
                    continue;
                }
                let p = cg.from[a as usize] as usize;
                if hops[p] == u32::MAX {
                    hops[p] = hu + 1;
                    first[p] = fu;
                    q.push_back(p as u32);
                } else if hops[p] == hu + 1 && fu < first[p] {
                    first[p] = fu;
                }
            }
        }
        NearestStates { hops, first }
    }

    /// Queries `(node, ctx)` in a [`NearestStates`] table. When `(node, c)` is not a materialized
    /// state in `CtxGraph` (e.g. a context that is blocked on every guarded outgoing edge of
    /// `node`), evaluates one forward step via `Edge::step_ctx(Some(c))` against `near`.
    pub fn query_nearest(
        &self,
        near: &NearestStates,
        node: Node,
        ctx: Option<&str>,
    ) -> Option<(u32, u32)> {
        let base = |n: Node| {
            let h = near.hops[n as usize];
            (h != u32::MAX).then(|| (h, near.first[n as usize]))
        };
        let (Some(c), Some(cg)) = (ctx, &self.ctx) else {
            return base(node);
        };
        if let Some(&st) = cg.state_map.get(&(node, c)) {
            let h = near.hops[st as usize];
            return (h != u32::MAX).then(|| (h, near.first[st as usize]));
        }
        if near.hops[node as usize] == 0 {
            return Some((0, near.first[node as usize]));
        }
        let mut best: Option<(u32, u32)> = None;
        for a in self.arcs(node) {
            if !self.follow[a] {
                continue;
            }
            let v = self.to[a];
            for next in self.edges[a].step_ctx(Some(c)) {
                let vst = match next {
                    None => v,
                    Some(ct) => cg.state_map.get(&(v, ct)).copied().unwrap_or(v),
                };
                let h = near.hops[vst as usize];
                if h != u32::MAX {
                    let cand = (h + 1, near.first[vst as usize]);
                    if best.is_none_or(|b| cand < b) {
                        best = Some(cand);
                    }
                }
            }
        }
        best
    }

    /// Every node that reaches `target` (the target included) over the edges searches follow.
    pub fn reaches(&self, target: Node) -> Vec<bool> {
        let mut st = self.reaches_states(target);
        st.seen.truncate(self.ids.len());
        st.seen
    }

    /// Like [`Graph::reaches`], retaining specialized context states (`>= n`) for
    /// [`Graph::query_reaches`].
    pub fn reaches_states(&self, target: Node) -> ReachesStates {
        let Some(cg) = &self.ctx else {
            let mut seen = vec![false; self.ids.len()];
            seen[target as usize] = true;
            let mut stack = vec![target];
            while let Some(u) = stack.pop() {
                for &a in self.incoming(u) {
                    let p = self.from[a as usize] as usize;
                    if self.follow[a as usize] && !std::mem::replace(&mut seen[p], true) {
                        stack.push(p as Node);
                    }
                }
            }
            return ReachesStates { target, seen };
        };
        let mut seen = vec![false; cg.state_node.len()];
        let mut stack: Vec<u32> = Vec::new();
        for &st in cg.states_of(target) {
            if !std::mem::replace(&mut seen[st as usize], true) {
                stack.push(st);
            }
        }
        while let Some(u) = stack.pop() {
            for &a in cg.incoming(u) {
                let p = cg.from[a as usize] as usize;
                if cg.follow[a as usize] && !std::mem::replace(&mut seen[p], true) {
                    stack.push(p as u32);
                }
            }
        }
        ReachesStates { target, seen }
    }

    /// Queries whether `(node, ctx)` reaches `r.target`.
    pub fn query_reaches(&self, r: &ReachesStates, node: Node, ctx: Option<&str>) -> bool {
        let (Some(c), Some(cg)) = (ctx, &self.ctx) else {
            return r.seen[node as usize];
        };
        if let Some(&st) = cg.state_map.get(&(node, c)) {
            return r.seen[st as usize];
        }
        if node == r.target {
            return true;
        }
        for a in self.arcs(node) {
            if !self.follow[a] {
                continue;
            }
            let v = self.to[a];
            for next in self.edges[a].step_ctx(Some(c)) {
                let vst = match next {
                    None => v,
                    Some(ct) => cg.state_map.get(&(v, ct)).copied().unwrap_or(v),
                };
                if r.seen[vst as usize] {
                    return true;
                }
            }
        }
        false
    }

    /// Every node some start reaches (the starts included) over the edges searches follow.
    pub fn reached_from(&self, starts: &[Node]) -> Vec<bool> {
        let Some(cg) = &self.ctx else {
            let mut seen = vec![false; self.ids.len()];
            let mut stack: Vec<Node> = Vec::new();
            for &s in starts {
                if !std::mem::replace(&mut seen[s as usize], true) {
                    stack.push(s);
                }
            }
            while let Some(u) = stack.pop() {
                for a in self.arcs(u) {
                    let v = self.to[a];
                    if self.follow[a] && !std::mem::replace(&mut seen[v as usize], true) {
                        stack.push(v);
                    }
                }
            }
            return seen;
        };
        let mut seen_st = vec![false; cg.state_node.len()];
        let mut seen_node = vec![false; self.ids.len()];
        let mut stack: Vec<u32> = Vec::new();
        for &s in starts {
            if !std::mem::replace(&mut seen_st[s as usize], true) {
                seen_node[s as usize] = true;
                stack.push(s);
            }
        }
        while let Some(u) = stack.pop() {
            for a in cg.arcs(u) {
                let v = cg.to[a];
                if cg.follow[a] && !std::mem::replace(&mut seen_st[v as usize], true) {
                    seen_node[cg.state_node[v as usize] as usize] = true;
                    stack.push(v);
                }
            }
        }
        seen_node
    }

    /// Every canonical node reachable from `start` over all listed edges (removed ones included),
    /// depth first, respecting call contexts.
    pub fn reach_all_nodes(&self, start: Node) -> Vec<Node> {
        let Some(cg) = &self.ctx else {
            let mut mark = vec![false; self.ids.len()];
            mark[start as usize] = true;
            let (mut seen, mut stack) = (vec![start], vec![start]);
            while let Some(u) = stack.pop() {
                for (v, _) in self.out(u) {
                    if !std::mem::replace(&mut mark[v as usize], true) {
                        seen.push(v);
                        stack.push(v);
                    }
                }
            }
            return seen;
        };
        let mut mark_st = vec![false; cg.state_node.len()];
        let mut mark_node = vec![false; self.ids.len()];
        mark_st[start as usize] = true;
        mark_node[start as usize] = true;
        let (mut seen, mut stack) = (vec![start], vec![start]);
        while let Some(u) = stack.pop() {
            for a in cg.arcs(u) {
                let v = cg.to[a];
                if !std::mem::replace(&mut mark_st[v as usize], true) {
                    let cn = cg.state_node[v as usize];
                    if !std::mem::replace(&mut mark_node[cn as usize], true) {
                        seen.push(cn);
                    }
                    stack.push(v);
                }
            }
        }
        seen
    }

    /// Breadth-first over all listed edges (removed ones included) from `root`, respecting call
    /// contexts. Returns `(min_hops_per_node, function_bfs_order, active_edges)` where
    /// `active_edges` (present when context rules exist) holds the `Edge` pointers active from at
    /// least one reached function state.
    pub(crate) fn scene_reach(
        &self,
        root: Node,
    ) -> (
        Vec<u32>,
        Vec<Node>,
        Option<atlas_model::fx::FxHashSet<usize>>,
    ) {
        let Some(cg) = &self.ctx else {
            let mut hops = vec![0u32; self.ids.len()];
            let mut bfs_order = Vec::new();
            let mut queue = VecDeque::from([root]);
            hops[root as usize] = 1;
            while let Some(u) = queue.pop_front() {
                if !self.is_function(u) {
                    continue;
                }
                bfs_order.push(u);
                let h = hops[u as usize];
                for (v, _) in self.out(u) {
                    if hops[v as usize] == 0 {
                        hops[v as usize] = h + 1;
                        queue.push_back(v);
                    }
                }
            }
            return (hops, bfs_order, None);
        };
        let mut hops_st = vec![0u32; cg.state_node.len()];
        let mut hops_node = vec![0u32; self.ids.len()];
        let mut bfs_order = Vec::new();
        let mut active_edges = atlas_model::fx::FxHashSet::default();
        let mut queue = VecDeque::from([root]);
        hops_st[root as usize] = 1;
        hops_node[root as usize] = 1;
        while let Some(u) = queue.pop_front() {
            let un = cg.state_node[u as usize];
            if !self.is_function(un) {
                continue;
            }
            if hops_node[un as usize] == hops_st[u as usize] && !bfs_order.contains(&un) {
                bfs_order.push(un);
            }
            let h = hops_st[u as usize];
            for a in cg.arcs(u) {
                active_edges.insert(std::ptr::from_ref(cg.edges[a]) as usize);
                let v = cg.to[a];
                if hops_st[v as usize] == 0 {
                    hops_st[v as usize] = h + 1;
                    let vn = cg.state_node[v as usize];
                    if hops_node[vn as usize] == 0 {
                        hops_node[vn as usize] = h + 1;
                    }
                    queue.push_back(v);
                }
            }
        }
        (hops_node, bfs_order, Some(active_edges))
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
