use super::*;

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
}
