//! The call graph of an atlas at its last commit, as small as comparing two of them allows. A
//! record of [`crate::schema`] has room for every field and a string of its own for each name;
//! here every string is there once, a record holds the numbers of its strings, and what a
//! comparison does not look at is only checked while it is read.

use crate::fx::{FxHasher, FxIndexMap};
use crate::history::{Keep, Replay};
use crate::json::read::Reader;
use crate::schema::*;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::cell::RefCell;
use std::hash::Hasher;
use std::marker::PhantomData;
use std::num::NonZeroU32;

/// A list in pieces of 32 KB. JSON does not say how long a list is, and this one takes no more
/// than its items need: it grows without a copy, and what one list leaves another one can use.
/// After the pieces comes how many items are in them.
#[derive(Debug)]
pub struct Paged<T>(Vec<Vec<T>>, usize);

impl<T> Paged<T> {
    const PAGE: usize = 32 * 1024 / size_of::<T>();

    pub fn push(&mut self, item: T) {
        if self.0.last().is_none_or(|page| page.len() == Self::PAGE) {
            self.0.push(Vec::with_capacity(Self::PAGE));
        }
        self.0.last_mut().expect("a page").push(item);
        self.1 += 1;
    }

    pub fn len(&self) -> usize {
        self.1
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.0.iter().flatten()
    }
}

impl<T> Default for Paged<T> {
    fn default() -> Self {
        Self(Vec::new(), 0)
    }
}

impl<T> FromIterator<T> for Paged<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        let mut list = Self::default();
        items.into_iter().for_each(|item| list.push(item));
        list
    }
}

impl<T> std::ops::Index<usize> for Paged<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        &self.0[i / Self::PAGE][i % Self::PAGE]
    }
}

impl<T> std::ops::IndexMut<usize> for Paged<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.0[i / Self::PAGE][i % Self::PAGE]
    }
}

/// A string of a [`CallGraph`]. In one graph, two are equal when their strings are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Id(NonZeroU32);

impl Id {
    /// The strings of a graph count from 0.
    pub fn at(index: usize) -> Self {
        let number = u32::try_from(index + 1).ok().and_then(NonZeroU32::new);
        Self(number.expect("fewer than 2^32 strings"))
    }

    pub fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

/// The first string, until a record gets its own.
impl Default for Id {
    fn default() -> Self {
        Self::at(0)
    }
}

/// Different strings, one after another in one text.
#[derive(Debug, Default)]
struct Strings {
    text: String,
    /// Where each string starts, and its length.
    spans: Paged<(u32, u32)>,
    /// Each id is at the place that the hash of its string gives, or in the first free one after
    /// it. There is a power of two of places, and at least a quarter of them is free.
    places: Paged<Option<Id>>,
    /// How many more strings there is a place for.
    room: usize,
    /// The last string of each length. Records that follow each other share many strings.
    recent: [Option<Id>; 32],
}

impl Strings {
    fn bytes(&self, id: Id) -> &[u8] {
        let (start, len) = self.spans[id.index()];
        &self.text.as_bytes()[start as usize..][..len as usize]
    }

    /// The id of `text`, or the free place for it.
    #[inline]
    fn find(&self, text: &[u8]) -> Result<Id, usize> {
        let mut hasher = FxHasher::default();
        text.as_chunks::<8>().0.iter().for_each(|w| hasher.write(w));
        // The last 8 bytes again, not fewer, and the last one first: there names differ most.
        match text.last_chunk::<8>() {
            Some(&end) => hasher.write(&u64::from_be_bytes(end).to_le_bytes()),
            None => text.iter().for_each(|&b| hasher.write_u8(b)),
        }
        let mut at = hasher.finish() as usize;
        let last = self.places.len().checked_sub(1).ok_or(0usize)?;
        loop {
            at &= last;
            match self.places[at] {
                None => return Err(at),
                Some(id) if self.bytes(id) == text => return Ok(id),
                Some(_) => at += 1,
            }
        }
    }

    fn add(&mut self, text: &str) -> Id {
        let recent = text.len() % self.recent.len();
        if let Some(id) = self.recent[recent].filter(|&id| self.bytes(id) == text.as_bytes()) {
            return id;
        }
        if self.room == 0 {
            self.make_places(2 * self.places.len());
        }
        let id = self.find(text.as_bytes()).unwrap_or_else(|place| {
            let start = u32::try_from(self.text.len()).expect("less than 4 GB of names");
            self.text.push_str(text);
            let id = Id::at(self.spans.len());
            self.spans.push((start, text.len() as u32));
            self.places[place] = Some(id);
            self.room -= 1;
            id
        });
        self.recent[recent] = Some(id);
        id
    }

    fn make_places(&mut self, at_least: usize) {
        let page = vec![None; Paged::<Option<Id>>::PAGE];
        let pages = at_least.div_ceil(page.len()).next_power_of_two();
        let places = pages * page.len();
        self.places = Paged(vec![page; pages], places);
        self.room = places / 4 * 3 - self.spans.len();
        for id in (0..self.spans.len()).map(Id::at) {
            let place = self.find(self.bytes(id)).expect_err("each string once");
            self.places[place] = Some(id);
        }
    }
}

/// See the module. The functions, and the edges of each source, are in the order of
/// [`crate::Snapshot`].
#[derive(Debug, Default)]
pub struct CallGraph {
    pub snapshot: Option<SnapshotMeta>,
    /// The last one.
    pub commit: String,
    pub crates: Vec<String>,
    pub functions: Paged<GraphFunction>,
    /// The edges of one source follow each other.
    pub edges: Paged<GraphEdge>,
    /// The id and the root of each command.
    pub commands: Vec<(Id, Id)>,
    sites: Paged<GraphSite>,
    strings: Strings,
}

/// A [`Function`]. As in the records below, what a comparison does not look at takes no space.
#[allow(dead_code)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GraphFunction {
    pub id: Id,
    pub symbol: Option<Id>,
    #[serde(rename = "crate")]
    pub krate: Id,
    pub name: Id,
    pub file: Id,
    pub line: u32,
    summary: Skip<Option<SkipStr>>,
    keywords: Skip<Option<SkipList<SkipStr>>>,
    doc: Skip<Option<SkipStr>>,
    code: Skip<SkipStr>,
    pub hash: Id,
    hub: Skip<Option<Hub>>,
    note: Skip<Option<SkipStr>>,
    lib_trait: Skip<Option<SkipStr>>,
    end_line: Skip<Option<u32>>,
    unresolved_calls: Skip<Option<u32>>,
    indirect_calls: Skip<Option<u32>>,
    unindexed_calls: Skip<Option<u32>>,
    external_calls: Skip<Option<u32>>,
    meta: Skip<Option<SymbolMeta>>,
    partial: Skip<Option<bool>>,
    pub sem_hash: Option<Id>,
    sem_lines: Skip<Option<u32>>,
    pub dep_hash: Option<Id>,
    signature: Skip<Option<SkipStr>>,
    metrics: Skip<Option<FunctionMetrics>>,
}

/// An [`Edge`].
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphEdge {
    pub from: Id,
    pub to: Id,
    pub kind: EdgeKind,
    cond: Skip<Option<SkipStr>>,
    pub via: Option<Id>,
    pub conf: Option<Confidence>,
    /// The rules as JSON: they are only compared.
    #[serde(default, deserialize_with = "read_context")]
    pub ctx: Option<Id>,
    /// Which ones, for [`CallGraph::sites`].
    #[serde(default, deserialize_with = "read_sites")]
    pub sites: Option<(u32, u32)>,
    pub candidates: Option<u32>,
}

/// A [`CallSite`] with a string `S`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GraphSite<S = Id> {
    line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    col: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    loop_depth: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cond: Option<S>,
}

impl<'a> Keep<'a> for CallGraph {
    type Id = Id;
    type Function = GraphFunction;
    type Edge = GraphEdge;

    fn id(&mut self, id: &'a str) -> Id {
        self.strings.add(id)
    }

    fn function(&mut self, f: &'a Function) -> GraphFunction {
        let mut add = |text: &String| self.strings.add(text);
        GraphFunction {
            id: add(&f.id),
            symbol: f.symbol.as_ref().map(&mut add),
            krate: add(&f.krate),
            name: add(&f.name),
            file: add(&f.file),
            line: f.line,
            hash: add(&f.hash),
            sem_hash: f.sem_hash.as_ref().map(&mut add),
            dep_hash: f.dep_hash.as_ref().map(&mut add),
            ..GraphFunction::default()
        }
    }

    fn edge(&mut self, e: &'a Edge) -> GraphEdge {
        let start = self.sites_end();
        for site in e.sites.iter().flatten() {
            self.sites.push(GraphSite {
                line: site.line,
                col: site.col,
                loop_depth: site.loop_depth,
                cond: site.cond.as_ref().map(|cond| self.strings.add(cond)),
            });
        }
        GraphEdge {
            from: self.strings.add(&e.from),
            to: self.strings.add(&e.to),
            kind: e.kind,
            cond: Skip::default(),
            via: e.via.as_ref().map(|via| self.strings.add(via)),
            conf: e.conf,
            ctx: self.context(&e.ctx),
            sites: e.sites.is_some().then(|| (start, self.sites_end())),
            candidates: e.candidates,
        }
    }

    fn target(edge: &GraphEdge) -> Id {
        edge.to
    }
}

impl CallGraph {
    pub fn of(atlas: &Atlas) -> Self {
        let base = &atlas.base;
        let mut graph = Self {
            snapshot: atlas.snapshot.clone(),
            commit: base.commit.sha.clone(),
            crates: atlas.crates.iter().map(|c| c.id.clone()).collect(),
            ..Self::default()
        };
        graph.strings.make_places(6 * base.functions.len());
        graph.functions = base.functions.iter().map(|f| graph.function(f)).collect();
        graph.edges = base.edges.iter().map(|e| graph.edge(e)).collect();
        graph.apply_all(&base.commands, atlas.commits());
        graph
    }

    /// The graph of the atlas whose `len` bytes of text are in `input`, which are read piece by
    /// piece and never in memory together. `None` when the text is not a plain atlas: read as a
    /// whole it may still be one, and then the error says what is wrong.
    pub fn read(input: &mut dyn std::io::Read, len: usize) -> Option<Self> {
        let _guard = Reading {
            text_len: len,
            options: ReadOptions {
                skip_refs: true,
                skip_code: true,
                skip_tests: true,
            },
        }
        .enter();
        let mut graph = Self::default();
        // A built file has a string for every 540 bytes, and all of them are a fifteenth of it.
        graph.strings.text.reserve(len / 13);
        graph.strings.make_places(len / 256);
        GRAPH.set(graph);
        let file = Reader::new(input).read::<AtlasOf<FileBase>>();
        let mut graph = GRAPH.take();
        let file = file.ok().filter(|file| file.schema == crate::SCHEMA)?;
        graph.snapshot = file.snapshot;
        graph.commit = file.base.commit.sha;
        graph.crates = file.crates.into_iter().map(|c| c.id).collect();
        graph.apply_all(&file.base.commands, &file.commits.unwrap_or_default());
        Some(graph)
    }

    /// Goes from the base, which has the functions and the edges of this and `commands`, to the
    /// last commit.
    fn apply_all(&mut self, commands: &[Command], commits: &[Commit]) {
        if let Some(last) = commits.last() {
            self.commit.clone_from(&last.sha);
        }
        let mut commands: Vec<&Command> = commands.iter().collect();
        let deltas = || commits.iter().filter_map(|c| c.delta.as_ref());
        for delta in deltas().filter_map(|delta| delta.commands.as_ref()) {
            for id in delta.removed.iter().flatten() {
                commands.retain(|c| c.id != *id);
            }
            commands.extend(delta.added.iter().flatten());
        }
        let mut add = |text: &String| self.strings.add(text);
        self.commands = (commands.iter().map(|c| (add(&c.id), add(&c.root)))).collect();
        if deltas().next().is_none() && self.is_settled() {
            return;
        }
        let functions = std::mem::take(&mut self.functions).0.into_iter().flatten();
        let mut functions: FxIndexMap<Id, GraphFunction> = functions.map(|f| (f.id, f)).collect();
        let mut edges: FxIndexMap<Id, Vec<GraphEdge>> = FxIndexMap::default();
        for e in std::mem::take(&mut self.edges).0.into_iter().flatten() {
            edges.entry(e.from).or_default().push(e);
        }
        let mut gone = Default::default();
        let mut replay = Replay {
            keep: self,
            functions: &mut functions,
            edges: &mut edges,
        };
        for delta in deltas() {
            replay.apply(delta, &mut gone);
        }
        replay.drop_edges_into(&gone);
        self.functions = functions.into_values().collect();
        self.edges = edges.into_values().flatten().collect();
    }

    /// Whether every function has an id of its own and the edges of one source follow each other,
    /// as in every built file.
    fn is_settled(&self) -> bool {
        let mut last = None;
        let sources = self.edges.iter().map(|e| e.from);
        let sources = sources.filter(|&id| last.replace(id) != Some(id));
        let sources = sources.map(|id| self.strings() + id.index());
        let mut seen = vec![false; 2 * self.strings()];
        let mut all = self.functions.iter().map(|f| f.id.index()).chain(sources);
        all.all(|i| !std::mem::replace(&mut seen[i], true))
    }

    fn context(&mut self, rules: &Option<Vec<EdgeContext>>) -> Option<Id> {
        let rules = serde_json::to_string(rules.as_ref()?).expect("rules are plain JSON");
        Some(self.strings.add(&rules))
    }

    /// Where the next site goes.
    fn sites_end(&self) -> u32 {
        u32::try_from(self.sites.len()).expect("fewer than 2^32 sites")
    }

    pub fn sites(&self, (start, end): (u32, u32)) -> impl Iterator<Item = GraphSite<&str>> {
        let sites = (start..end).map(|i| self.sites[i as usize]);
        sites.map(|site| GraphSite {
            line: site.line,
            col: site.col,
            loop_depth: site.loop_depth,
            cond: site.cond.map(|cond| self.str(cond)),
        })
    }

    pub fn str(&self, id: Id) -> &str {
        let (start, len) = self.strings.spans[id.index()];
        &self.strings.text[start as usize..][..len as usize]
    }

    /// The id of `text`, if it is a string of this graph.
    pub fn find(&self, text: &str) -> Option<Id> {
        self.strings.find(text.as_bytes()).ok()
    }

    /// How many strings there are: they are those from `Id::at(0)` on.
    pub fn strings(&self) -> usize {
        self.strings.spans.len()
    }
}

thread_local! {
    /// The graph that [`CallGraph::read`] reads on this thread. serde calls the readers below with
    /// a field alone, and this is where they put the strings and the records.
    static GRAPH: RefCell<CallGraph> = RefCell::default();
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = Id;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string")
            }
            fn visit_str<E: Error>(self, text: &str) -> Result<Id, E> {
                Ok(GRAPH.with_borrow_mut(|graph| graph.strings.add(text)))
            }
        }

        de.deserialize_str(Visitor)
    }
}

/// An item that is read as `T` and goes to the list that is given for it.
struct Listed<T>(PhantomData<T>);

macro_rules! listed {
    ($($record:ident: $list:ident),*) => {$(
        impl<'de> Deserialize<'de> for Listed<$record> {
            fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
                let record = $record::deserialize(de)?;
                GRAPH.with_borrow_mut(|graph| graph.$list.push(record));
                Ok(Self(PhantomData))
            }
        }
    )*};
}

listed!(GraphFunction: functions, GraphEdge: edges, GraphSite: sites);

fn read_context<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Id>, D::Error> {
    let rules = Deserialize::deserialize(de)?;
    Ok(GRAPH.with_borrow_mut(|graph| graph.context(&rules)))
}

fn read_sites<'de, D: Deserializer<'de>>(de: D) -> Result<Option<(u32, u32)>, D::Error> {
    let end = || GRAPH.with_borrow(CallGraph::sites_end);
    let start = end();
    let sites = Option::<SkipList<Listed<GraphSite>>>::deserialize(de)?;
    Ok(sites.map(|_| (start, end())))
}

/// A value that is read as `T` and not kept.
#[derive(Debug)]
struct Skip<T>(PhantomData<T>);

impl<T> Default for Skip<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Skip<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        T::deserialize(de).map(|_| Self::default())
    }
}

/// The fields of a [`Base`]. This and the records above take what those of the same fields in
/// [`crate::schema`] do: tests/schema.rs compares them.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FileBase {
    test_coverage: Skip<Option<Vec<TestPackage>>>,
    commit: BaseCommit,
    functions: SkipList<Listed<GraphFunction>>,
    edges: SkipList<Listed<GraphEdge>>,
    commands: Vec<Command>,
    tests: Skip<Option<SkipList<SkipTest>>>,
}
