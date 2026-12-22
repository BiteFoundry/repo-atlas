//! Replays commit deltas onto the base snapshot (docs/DATA-SCHEMA.md 6장 and 10장). Order is part of the result: functions keep data order,
//! edges are grouped by source function in order of first appearance.

use crate::fx::{FxHashSet, FxIndexMap};
use crate::schema::{Atlas, Command, Commit, Delta, Edge, Function, Test, TestPackage};
use std::borrow::Cow;
use std::hash::Hash;

/// The repository at one commit. Records are borrowed from the atlas, so a snapshot is cheap to
/// build and a record's address tells which entry of the data it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot<'a> {
    pub test_coverage: Option<&'a [TestPackage]>,
    pub functions: FxIndexMap<&'a str, &'a Function>,
    /// Outgoing edges by source function id.
    pub edges: FxIndexMap<&'a str, Vec<&'a Edge>>,
    pub commands: Vec<&'a Command>,
    /// Commit-scoped tests at this snapshot (`None` when the atlas has no `base.tests`).
    pub tests: Option<FxIndexMap<Cow<'a, str>, &'a Test>>,
}

impl<'a> Snapshot<'a> {
    /// `from>to:kind` for every edge, in snapshot order (the format of golden/snapshots.json).
    pub fn edge_keys(&self) -> Vec<String> {
        self.edges
            .values()
            .flatten()
            .map(|e| format!("{}>{}:{}", e.from, e.to, e.kind.as_str()))
            .collect()
    }

    /// Applies one commit's delta: functions added and modified, functions removed, edges removed,
    /// edges added, commands removed, commands added.
    pub fn apply(&mut self, commit: &'a Commit) {
        let mut gone = FxHashSet::default();
        self.apply_deferred(commit, &mut gone);
        self.drop_edges_into(&gone);
    }

    /// Applies commits in order. Edges into removed functions are dropped once at the end, which
    /// gives the same snapshot as applying them one by one.
    pub fn apply_all(&mut self, commits: &'a [Commit]) {
        let mut gone = FxHashSet::default();
        for c in commits {
            self.apply_deferred(c, &mut gone);
        }
        self.drop_edges_into(&gone);
    }

    fn drop_edges_into(&mut self, gone: &FxHashSet<&'a str>) {
        self.replay(&mut Borrowed).drop_edges_into(gone);
    }

    fn replay<'m>(&'m mut self, keep: &'m mut Borrowed) -> Replay<'m, 'a, Borrowed> {
        Replay {
            keep,
            functions: &mut self.functions,
            edges: &mut self.edges,
        }
    }
}

/// What a snapshot keeps of the records of the data: a reference, or something smaller.
pub(crate) trait Keep<'a> {
    type Id: Copy + Eq + Hash;
    type Function;
    type Edge;
    fn id(&mut self, id: &'a str) -> Self::Id;
    fn function(&mut self, function: &'a Function) -> Self::Function;
    fn edge(&mut self, edge: &'a Edge) -> Self::Edge;
    fn target(edge: &Self::Edge) -> Self::Id;
}

struct Borrowed;

impl<'a> Keep<'a> for Borrowed {
    type Id = &'a str;
    type Function = &'a Function;
    type Edge = &'a Edge;
    fn id(&mut self, id: &'a str) -> &'a str {
        id
    }
    fn function(&mut self, function: &'a Function) -> &'a Function {
        function
    }
    fn edge(&mut self, edge: &'a Edge) -> &'a Edge {
        edge
    }
    fn target(edge: &&'a Edge) -> &'a str {
        &edge.to
    }
}

/// The functions of a snapshot and its edges by source, while commits are applied to them.
pub(crate) struct Replay<'m, 'a, K: Keep<'a>> {
    pub keep: &'m mut K,
    pub functions: &'m mut FxIndexMap<K::Id, K::Function>,
    pub edges: &'m mut FxIndexMap<K::Id, Vec<K::Edge>>,
}

impl<'a, K: Keep<'a>> Replay<'_, 'a, K> {
    /// Drops the edges whose target is in `gone`. Each pass touches every edge, so removals wait in
    /// `gone` and are dropped together.
    pub fn drop_edges_into(&mut self, gone: &FxHashSet<K::Id>) {
        if gone.is_empty() {
            return;
        }
        for list in self.edges.values_mut() {
            list.retain(|e| !gone.contains(&K::target(e)));
        }
    }

    /// Applies `delta` without dropping the edges into removed functions; their ids are added to
    /// `gone`. A function in `gone` that comes back has its old incoming edges dropped first, since
    /// edges added later may point at it again.
    pub fn apply(&mut self, delta: &'a Delta, gone: &mut FxHashSet<K::Id>) {
        if let Some(fx) = &delta.functions {
            let back: FxHashSet<K::Id> = fx
                .added
                .iter()
                .flatten()
                .chain(fx.modified.iter().flatten())
                .filter(|_| !gone.is_empty())
                .map(|f| self.keep.id(&f.id))
                .filter(|id| gone.contains(id))
                .collect();
            if !back.is_empty() {
                self.drop_edges_into(&back);
                gone.retain(|id| !back.contains(id));
            }
            for f in fx
                .added
                .iter()
                .flatten()
                .chain(fx.modified.iter().flatten())
            {
                let kept = self.keep.function(f);
                self.functions.insert(self.keep.id(&f.id), kept);
            }
            for id in fx.removed.iter().flatten() {
                let id = self.keep.id(id);
                self.functions.shift_remove(&id);
                self.edges.shift_remove(&id);
                gone.insert(id);
            }
        }
        if let Some(ex) = &delta.edges {
            for r in ex.removed.iter().flatten() {
                let to = self.keep.id(&r.to);
                self.edges
                    .entry(self.keep.id(&r.from))
                    .or_default()
                    .retain(|e| K::target(e) != to);
            }
            for e in ex.added.iter().flatten() {
                let kept = self.keep.edge(e);
                let from = self.keep.id(&e.from);
                self.edges.entry(from).or_default().push(kept);
            }
        }
    }
}

impl<'a> Snapshot<'a> {
    /// `apply` with the ids of removed functions left in `gone`, as [`Replay::apply`] does.
    fn apply_deferred(&mut self, commit: &'a Commit, gone: &mut FxHashSet<&'a str>) {
        let Some(delta) = &commit.delta else { return };
        if let Some(packages) = &delta.test_coverage {
            self.test_coverage = Some(packages);
        }
        self.replay(&mut Borrowed).apply(delta, gone);
        if let Some(cx) = &delta.commands {
            for id in cx.removed.iter().flatten() {
                self.commands.retain(|c| c.id != *id);
            }
            self.commands.extend(cx.added.iter().flatten());
        }
        if let Some(tx) = &delta.tests
            && let Some(tests) = &mut self.tests
        {
            for t in tx
                .added
                .iter()
                .flatten()
                .chain(tx.modified.iter().flatten())
            {
                tests.insert(t.identity_key(), t);
            }
            for id in tx.removed.iter().flatten() {
                tests.shift_remove(id.as_str());
            }
        }
    }
}

/// The base snapshot and the commits after it. Index 0 is the base commit.
pub struct History<'a> {
    atlas: &'a Atlas,
    base: Snapshot<'a>,
}

impl<'a> History<'a> {
    pub fn new(atlas: &'a Atlas) -> Self {
        let mut functions =
            FxIndexMap::with_capacity_and_hasher(atlas.base.functions.len(), Default::default());
        for f in &atlas.base.functions {
            functions.insert(f.id.as_str(), f);
        }
        // The edges of one source mostly follow each other: look a source up once per run.
        let runs = || (atlas.base.edges).chunk_by(|a, b| a.from == b.from);
        let mut edges: FxIndexMap<&'a str, Vec<&'a Edge>> =
            FxIndexMap::with_capacity_and_hasher(runs().count(), Default::default());
        for run in runs() {
            edges.entry(&run[0].from).or_default().extend(run);
        }
        let tests = atlas.base.tests.as_ref().map(|ts| {
            let mut map = FxIndexMap::with_capacity_and_hasher(ts.len(), Default::default());
            for t in ts {
                map.insert(t.identity_key(), t);
            }
            map
        });
        let base = Snapshot {
            test_coverage: atlas.base.test_coverage.as_deref(),
            functions,
            edges,
            commands: atlas.base.commands.iter().collect(),
            tests,
        };
        Self { atlas, base }
    }

    /// Number of snapshots: the base plus one per commit.
    pub fn len(&self) -> usize {
        1 + self.atlas.commits().len()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    /// Commit sha of snapshot `i` (0 is the base commit).
    pub fn sha(&self, i: usize) -> &'a str {
        if i == 0 {
            &self.atlas.base.commit.sha
        } else {
            &self.atlas.commits()[i - 1].sha
        }
    }

    /// The snapshot after applying commits 1..=i. Panics when `i >= len()`.
    pub fn snapshot(&self, i: usize) -> Snapshot<'a> {
        assert!(i < self.len(), "snapshot {i} of {}", self.len());
        let mut s = self.base.clone();
        s.apply_all(&self.atlas.commits()[..i]);
        s
    }

    /// The snapshot after every commit, made from the base one instead of a copy of it.
    pub fn into_last(self) -> Snapshot<'a> {
        let mut s = self.base;
        s.apply_all(self.atlas.commits());
        s
    }

    /// Every snapshot in order, applying each commit once.
    pub fn snapshots(&self) -> Vec<Snapshot<'a>> {
        let mut out = vec![self.base.clone()];
        for c in self.atlas.commits() {
            let mut next = out.last().expect("base").clone();
            next.apply(c);
            out.push(next);
        }
        out
    }
}
