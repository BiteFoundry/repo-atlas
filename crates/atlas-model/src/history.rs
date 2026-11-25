//! Replays commit deltas onto the base snapshot, exactly as `applyChange` in viewer/engine.js does
//! (docs/DATA-SCHEMA.md 6장 and 10장). Order is part of the result: functions keep data order,
//! edges are grouped by source function in order of first appearance.

use crate::schema::{Atlas, Command, Commit, Edge, Function};
use indexmap::IndexMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub functions: IndexMap<String, Function>,
    /// Outgoing edges by source function id.
    pub edges: IndexMap<String, Vec<Edge>>,
    pub commands: Vec<Command>,
}

impl Snapshot {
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
    pub fn apply(&mut self, commit: &Commit) {
        let Some(delta) = &commit.delta else { return };
        if let Some(fx) = &delta.functions {
            for f in fx
                .added
                .iter()
                .flatten()
                .chain(fx.modified.iter().flatten())
            {
                self.functions.insert(f.id.clone(), f.clone());
            }
            for id in fx.removed.iter().flatten() {
                self.functions.shift_remove(id);
                self.edges.shift_remove(id);
                for list in self.edges.values_mut() {
                    list.retain(|e| e.to != *id);
                }
            }
        }
        if let Some(ex) = &delta.edges {
            for r in ex.removed.iter().flatten() {
                self.edges
                    .entry(r.from.clone())
                    .or_default()
                    .retain(|e| e.to != r.to);
            }
            for e in ex.added.iter().flatten() {
                self.edges
                    .entry(e.from.clone())
                    .or_default()
                    .push(e.clone());
            }
        }
        if let Some(cx) = &delta.commands {
            for id in cx.removed.iter().flatten() {
                self.commands.retain(|c| c.id != *id);
            }
            self.commands.extend(cx.added.iter().flatten().cloned());
        }
    }
}

/// The base snapshot and the commits after it. Index 0 is the base commit.
pub struct History<'a> {
    atlas: &'a Atlas,
    base: Snapshot,
}

impl<'a> History<'a> {
    pub fn new(atlas: &'a Atlas) -> Self {
        let mut functions = IndexMap::with_capacity(atlas.base.functions.len());
        for f in &atlas.base.functions {
            functions.insert(f.id.clone(), f.clone());
        }
        let mut edges: IndexMap<String, Vec<Edge>> = IndexMap::new();
        for e in &atlas.base.edges {
            edges.entry(e.from.clone()).or_default().push(e.clone());
        }
        let base = Snapshot {
            functions,
            edges,
            commands: atlas.base.commands.clone(),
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
    pub fn sha(&self, i: usize) -> &str {
        if i == 0 {
            &self.atlas.base.commit.sha
        } else {
            &self.atlas.commits()[i - 1].sha
        }
    }

    /// The snapshot after applying commits 1..=i. Panics when `i >= len()`.
    pub fn snapshot(&self, i: usize) -> Snapshot {
        assert!(i < self.len(), "snapshot {i} of {}", self.len());
        let mut s = self.base.clone();
        for c in &self.atlas.commits()[..i] {
            s.apply(c);
        }
        s
    }

    /// Every snapshot in order, applying each commit once.
    pub fn snapshots(&self) -> Vec<Snapshot> {
        let mut out = vec![self.base.clone()];
        for c in self.atlas.commits() {
            let mut next = out.last().expect("base").clone();
            next.apply(c);
            out.push(next);
        }
        out
    }
}
