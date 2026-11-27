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
    /// Reached nodes by steps, and within the same steps in the order of their paths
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
                (u64::from(pos[steps[v as usize].prev as usize]) << 32) | u64::from(via[v as usize])
            });
            layer_start = layer_end;
            for &v in &next {
                pos[v as usize] = order.len() as u32;
                order.push(v);
            }
        }
        Reach { steps, order }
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
        t
    }

    /// The path `bfs(start)` gives to the target `toward` picks for `start`: from the start, the
    /// first arc in data order that stays on a best path. None when no target is reachable.
    pub fn walk(&self, start: Node, t: &Toward) -> Option<(Vec<Node>, Vec<&'s Edge>)> {
        if t.hops[start as usize] == u32::MAX {
            return None;
        }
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
        Some((nodes, edges))
    }

    /// For each of up to 64 starts at a time: how many nodes the searches from it reach (the start
    /// included) and the most steps any of them takes (the start is 1). Unknown starts give (0, 0).
    pub fn reach_counts(&self, starts: &[Option<Node>]) -> Vec<(u32, u32)> {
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
        out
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
        Nearest { hops, first }
    }

    /// Every node that reaches `target` (the target included) over the edges searches follow.
    pub fn reaches(&self, target: Node) -> Vec<bool> {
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
        seen
    }

    /// Every node some start reaches (the starts included) over the edges searches follow.
    pub fn reached_from(&self, starts: &[Node]) -> Vec<bool> {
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
        seen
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
        self.incoming(n).iter().map(|&a| self.from[a as usize])
    }
}
