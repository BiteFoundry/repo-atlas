//! Personal-workspace delta patch (`repo-atlas-delta/1`): diff-based overlay computed from a
//! warm full build against a base atlas, and applied in memory on top of the matching base.

use atlas_model::History;
use atlas_model::fx::{FxHashMap, FxHashSet};
use atlas_model::schema::{
    Atlas, Base, BaseCommit, Command, Crate, Edge, Function, RefIndex, Test,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;

pub const DELTA_SCHEMA: &str = "repo-atlas-delta/1";

/// Base atlas identity used to verify a delta matches the currently loaded base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DeltaBase {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub functions: usize,
    pub edges: usize,
}

/// Compact diff-based personal workspace overlay (`repo-atlas-delta/1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AtlasDelta {
    pub schema: String,
    pub base: DeltaBase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crates: Option<Vec<Crate>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<Function>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// Full replacement outgoing edge list per changed `from` function ID (empty list clears all).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edges: BTreeMap<String, Vec<Edge>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<Command>>,
    /// Whole replacement of `Atlas.refs` when it changed from base (empty clears `base.refs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refs: Option<RefIndex>,
    /// Whole replacement of the tests (`Atlas.tests`, else those of the last snapshot) when they
    /// changed from base. Applied, they are `Atlas.tests` alone; empty clears both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<Vec<Test>>,
    /// Whole replacement of `Atlas.fileHashes` when it changed from base (empty clears it).
    #[serde(
        rename = "fileHashes",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub file_hashes: Option<BTreeMap<String, String>>,
}

/// Result of attempting to apply an [`AtlasDelta`] onto a base [`Atlas`].
#[derive(Debug, Clone, PartialEq)]
pub enum DeltaApplyOutcome {
    Applied {
        atlas: Box<Atlas>,
        functions_changed: usize,
        functions_removed: usize,
        edge_sources_changed: usize,
    },
    Mismatch {
        reason: String,
    },
}

/// The snapshot an atlas serves: its base, or with commits the base with every commit applied,
/// at the last commit.
fn tip_base(atlas: &Atlas) -> Cow<'_, Base> {
    let Some(last) = atlas.commits().last() else {
        return Cow::Borrowed(&atlas.base);
    };
    let h = History::new(atlas);
    let s = h.snapshot(h.len() - 1);
    Cow::Owned(Base {
        test_coverage: s.test_coverage.map(<[_]>::to_vec),
        commit: BaseCommit {
            sha: last.sha.clone(),
            title: last.title.clone(),
            pr: last.pr,
            merged_at: last.merged_at.clone(),
        },
        functions: s.functions.values().map(|f| (*f).clone()).collect(),
        edges: s.edges.values().flatten().map(|e| (*e).clone()).collect(),
        commands: s.commands.iter().map(|c| (*c).clone()).collect(),
        tests: s
            .tests
            .map(|ts| ts.values().map(|t| (*t).clone()).collect()),
    })
}

/// The tests an atlas lists: its last snapshot's own list when present, else `Atlas.tests`.
fn tests_of<'a>(atlas: &'a Atlas, tip: &'a Base) -> Option<&'a Vec<Test>> {
    tip.tests.as_ref().or(atlas.tests.as_ref())
}

/// The patch that turns `base` into `head`, both at their last commit: the functions that are
/// new or differ, the ids that are gone, the whole outgoing edge list of each kept function whose
/// edges differ, and the crates, commands, refs, tests and file hashes when they differ.
pub fn compute_delta(base: &Atlas, head: &Atlas, label: Option<String>) -> AtlasDelta {
    let (b, h) = (tip_base(base), tip_base(head));
    let (b, h) = (b.as_ref(), h.as_ref());
    let was: FxHashMap<&str, &Function> = b.functions.iter().map(|f| (f.id.as_str(), f)).collect();
    let now: FxHashSet<&str> = h.functions.iter().map(|f| f.id.as_str()).collect();
    let mut removed: Vec<String> = (b.functions.iter())
        .filter(|f| !now.contains(f.id.as_str()))
        .map(|f| f.id.clone())
        .collect();
    removed.sort();
    let (be, mut he) = (outgoing(&b.edges), outgoing(&h.edges));
    let edges = (h.functions.iter())
        .filter_map(|f| {
            let new = he.remove(f.id.as_str()).unwrap_or_default();
            (be.get(f.id.as_str()).map_or(&[][..], Vec::as_slice) != new.as_slice())
                .then(|| (f.id.clone(), new.into_iter().cloned().collect()))
        })
        .collect();
    AtlasDelta {
        schema: DELTA_SCHEMA.into(),
        base: DeltaBase {
            snapshot_id: base.snapshot.as_ref().map(|s| s.id.clone()),
            functions: b.functions.len(),
            edges: b.edges.len(),
        },
        label,
        crates: (base.crates != head.crates).then(|| head.crates.clone()),
        functions: (h.functions.iter())
            .filter(|f| was.get(f.id.as_str()) != Some(f))
            .cloned()
            .collect(),
        removed,
        edges,
        commands: (b.commands != h.commands).then(|| h.commands.clone()),
        refs: if base.refs != head.refs {
            Some(head.refs.clone().unwrap_or_default())
        } else {
            None
        },
        tests: (tests_of(base, b) != tests_of(head, h))
            .then(|| tests_of(head, h).cloned().unwrap_or_default()),
        file_hashes: (base.file_hashes != head.file_hashes)
            .then(|| head.file_hashes.clone().unwrap_or_default()),
    }
}

/// The edges by their `from` function.
fn outgoing(edges: &[Edge]) -> FxHashMap<&str, Vec<&Edge>> {
    let mut out: FxHashMap<&str, Vec<&Edge>> = FxHashMap::default();
    for e in edges {
        out.entry(e.from.as_str()).or_default().push(e);
    }
    out
}

/// `base` at its last commit with `delta` applied, when `delta` was computed against it. An
/// edge or a command of an untouched function that points at a removed one goes with it. A base
/// with commits gives a single snapshot: the patched last one, with no commits.
pub fn apply_delta(base: &Atlas, delta: &AtlasDelta) -> DeltaApplyOutcome {
    if delta.schema != DELTA_SCHEMA {
        return DeltaApplyOutcome::Mismatch {
            reason: format!("unsupported_schema:{}", delta.schema),
        };
    }
    let Some(mut out) = at_tip(base, &delta.base) else {
        return DeltaApplyOutcome::Mismatch {
            reason: "base_changed".into(),
        };
    };
    if let Some(crates) = &delta.crates {
        out.crates = crates.clone();
    }
    let removed: FxHashSet<&str> = delta.removed.iter().map(String::as_str).collect();
    let mut updated: FxHashMap<&str, &Function> =
        (delta.functions.iter().map(|f| (f.id.as_str(), f))).collect();
    let b = &mut out.base;
    b.functions.retain(|f| !removed.contains(f.id.as_str()));
    for f in &mut b.functions {
        if let Some(new) = updated.remove(f.id.as_str()) {
            *f = new.clone();
        }
    }
    let added = (delta.functions.iter()).filter(|f| updated.contains_key(f.id.as_str()));
    b.functions.extend(added.cloned());
    let live: FxHashSet<&str> = b.functions.iter().map(|f| f.id.as_str()).collect();
    b.edges.retain(|e| !delta.edges.contains_key(&e.from));
    b.edges.extend(delta.edges.values().flatten().cloned());
    (b.edges).retain(|e| live.contains(e.from.as_str()) && live.contains(e.to.as_str()));
    if let Some(commands) = &delta.commands {
        b.commands = commands.clone();
    }
    b.commands.retain(|c| live.contains(c.root.as_str()));
    if let Some(refs) = &delta.refs {
        out.refs = if refs.symbols.is_empty() && refs.by_fn.is_empty() {
            None
        } else {
            Some(refs.clone())
        };
    }
    if let Some(ts) = &delta.tests {
        let mut next: Vec<Test> = ts.clone();
        if base.commits.as_ref().is_some_and(|c| !c.is_empty()) {
            for t in &mut next {
                t.since = None;
            }
        }
        out.tests = (!next.is_empty()).then_some(next);
        // the snapshot's own list is the base's: left there, it would be read before this one
        out.base.tests = None;
    }
    if let Some(hashes) = &delta.file_hashes {
        out.file_hashes = (!hashes.is_empty()).then(|| hashes.clone());
    }
    DeltaApplyOutcome::Applied {
        atlas: Box::new(out),
        functions_changed: delta.functions.len(),
        functions_removed: delta.removed.len(),
        edge_sources_changed: delta.edges.len(),
    }
}

/// `base` at its last commit, as a single snapshot, when that is the snapshot `was` describes.
fn at_tip(base: &Atlas, was: &DeltaBase) -> Option<Atlas> {
    // before the commits are replayed: another snapshot id needs no tip
    if was.snapshot_id.as_deref() != base.snapshot.as_ref().map(|s| s.id.as_str()) {
        return None;
    }
    let tip = tip_base(base);
    if was.functions != tip.functions.len() || was.edges != tip.edges.len() {
        return None;
    }
    let Cow::Owned(mut tip) = tip else {
        return Some(base.clone());
    };
    let clear_since = |tests: &mut Option<Vec<Test>>| {
        for t in tests.iter_mut().flatten() {
            t.since = None;
        }
    };
    clear_since(&mut tip.tests);
    let mut tests = base.tests.clone();
    clear_since(&mut tests);
    Some(Atlas {
        schema: base.schema.clone(),
        repo: base.repo.clone(),
        index: base.index.clone(),
        snapshot: base.snapshot.clone(),
        compile_config: base.compile_config.clone(),
        surfaces: base.surfaces.clone(),
        refs: base.refs.clone(),
        file_hashes: base.file_hashes.clone(),
        no_code: base.no_code,
        crates: base.crates.clone(),
        base: tip,
        commits: None,
        tests,
        couplings: base.couplings.clone(),
        policy: base.policy.clone(),
        ui: base.ui.clone(),
        statechart: base.statechart.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    /// Functions `(id, code)` of crate app, edges `(from, to)` and one command per root.
    fn atlas(functions: &[(&str, &str)], edges: &[(&str, &str)], roots: &[&str]) -> Atlas {
        let functions: Vec<Value> = (functions.iter())
            .map(|(id, code)| {
                json!({"id": id, "crate": "app", "name": id, "file": "src/a.cc", "line": 1,
                       "code": code, "hash": atlas_model::hash::body_hash(code)})
            })
            .collect();
        let edges: Vec<Value> = (edges.iter())
            .map(|(from, to)| json!({"from": from, "to": to, "kind": "call"}))
            .collect();
        let commands: Vec<Value> = (roots.iter())
            .map(|r| json!({"id": format!("bin:{r}"), "group": "bin", "verb": "RUN", "label": r, "root": r}))
            .collect();
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": commands},
        }))
        .expect("atlas")
    }

    fn base() -> Atlas {
        atlas(
            &[
                ("f", "void f() { a(); b(); }"),
                ("a", "void a() { c(); }"),
                ("b", "void b() { c(); }"),
                ("c", "void c() {}"),
                ("d", "void d() { a(); }"),
            ],
            &[("f", "a"), ("f", "b"), ("a", "c"), ("b", "c"), ("d", "a")],
            &["f", "d"],
        )
    }

    fn applied(base: &Atlas, delta: &AtlasDelta) -> Atlas {
        match apply_delta(base, delta) {
            DeltaApplyOutcome::Applied { atlas, .. } => *atlas,
            DeltaApplyOutcome::Mismatch { reason } => panic!("mismatch: {reason}"),
        }
    }

    /// `a` with its functions and edges in one order, whatever order they were written in.
    fn sorted(mut a: Atlas) -> Atlas {
        a.base.functions.sort_by(|x, y| x.id.cmp(&y.id));
        (a.base.edges).sort_by(|x, y| (&x.from, &x.to).cmp(&(&y.from, &y.to)));
        a
    }

    #[test]
    fn the_same_atlas_gives_an_empty_delta() {
        let base = base();
        let d = compute_delta(&base, &base, None);
        assert_eq!(
            json!(d),
            json!({"schema": "repo-atlas-delta/1", "base": {"functions": 5, "edges": 5}})
        );
        assert_eq!(applied(&base, &d), base);
    }

    #[test]
    fn a_delta_applied_to_its_base_is_the_head() {
        let mut base = base();
        base.snapshot = Some(atlas_model::schema::SnapshotMeta {
            id: "P4:1".into(),
            label: None,
            tool_version: None,
        });
        // f changed and calls only the new n, a calls nothing any more, b and d are gone
        let mut head = atlas(
            &[
                ("n", "void n() { c(); }"),
                ("f", "void f() { n(); }"),
                ("a", "void a() {}"),
                ("c", "void c() {}"),
            ],
            &[("n", "c"), ("f", "n")],
            &["f", "n"],
        );
        head.snapshot.clone_from(&base.snapshot);
        head.crates.push(atlas_model::schema::Crate {
            id: "lib".into(),
            name: "lib".into(),
        });
        let d = compute_delta(&base, &head, Some("ws".into()));
        let ids = |fs: &[Function]| fs.iter().map(|f| f.id.clone()).collect::<Vec<_>>();
        assert_eq!(
            (ids(&d.functions), &d.removed, d.label.as_deref()),
            (
                vec!["n".to_string(), "f".into(), "a".into()],
                &vec!["b".to_string(), "d".into()],
                Some("ws")
            )
        );
        // a's edges are cleared; the removed b and d need no entry
        assert_eq!(
            d.edges.keys().collect::<Vec<_>>(),
            ["a", "f", "n"],
            "{:?}",
            d.edges
        );
        assert_eq!(d.edges["a"], vec![]);
        assert!(d.crates.is_some() && d.commands.is_some());
        let out = applied(&base, &d);
        assert_eq!(sorted(out.clone()), sorted(head));
        let report = atlas_model::validate(&json!(out));
        assert!(report.ok(), "{:?}", report.errors);
        let DeltaApplyOutcome::Applied {
            functions_changed,
            functions_removed,
            edge_sources_changed,
            ..
        } = apply_delta(&base, &d)
        else {
            panic!("mismatch")
        };
        assert_eq!(
            (functions_changed, functions_removed, edge_sources_changed),
            (3, 2, 3)
        );
        // through JSON and back
        let text = serde_json::to_string(&d).unwrap();
        assert_eq!(serde_json::from_str::<AtlasDelta>(&text).unwrap(), d);
    }

    #[test]
    fn a_removed_function_takes_the_edges_and_commands_that_point_at_it() {
        let base = base();
        let mut head = base.clone();
        head.base.functions.retain(|f| f.id != "a");
        let mut d = compute_delta(&base, &head, None);
        // a hand-written delta that only names the removed function
        (d.functions, d.commands) = (Vec::new(), None);
        d.edges.clear();
        let out = applied(&base, &d);
        let ends = |a: &Atlas| -> Vec<(String, String)> {
            (a.base.edges.iter())
                .map(|e| (e.from.clone(), e.to.clone()))
                .collect()
        };
        assert_eq!(
            ends(&out),
            [("f".to_string(), "b".to_string()), ("b".into(), "c".into())]
        );
        let report = atlas_model::validate(&json!(out));
        assert!(report.ok(), "{:?}", report.errors);
        // d is a command's root: without d the command goes too
        head.base.functions.retain(|f| f.id != "d");
        let d = AtlasDelta {
            removed: vec!["d".into()],
            ..compute_delta(&base, &base, None)
        };
        let out = applied(&base, &d);
        assert_eq!(out.base.commands.len(), 1);
        assert!(atlas_model::validate(&json!(out)).ok());
    }

    #[test]
    fn a_delta_of_another_base_or_schema_does_not_apply() {
        let base = base();
        let d = compute_delta(&base, &base, None);
        let reason = |d: &AtlasDelta| match apply_delta(&base, d) {
            DeltaApplyOutcome::Mismatch { reason } => reason,
            DeltaApplyOutcome::Applied { .. } => "applied".into(),
        };
        let with = |change: &dyn Fn(&mut AtlasDelta)| {
            let mut d = d.clone();
            change(&mut d);
            reason(&d)
        };
        assert_eq!(reason(&d), "applied");
        assert_eq!(
            with(&|d| d.base.snapshot_id = Some("P4:2".into())),
            "base_changed"
        );
        assert_eq!(with(&|d| d.base.functions += 1), "base_changed");
        assert_eq!(with(&|d| d.base.edges -= 1), "base_changed");
        assert_eq!(
            with(&|d| d.schema = "repo-atlas-delta/2".into()),
            "unsupported_schema:repo-atlas-delta/2"
        );
    }

    #[test]
    fn refs_changes_and_clear_roundtrip_through_delta() {
        use atlas_model::schema::{RefKind, RefSymbol, RefUse};
        let mut base = base();
        base.refs = Some(RefIndex {
            symbols: vec![RefSymbol {
                symbol: "c:@g".into(),
                name: "g_flag".into(),
                kind: RefKind::Global,
                file: "src/a.cc".into(),
                line: 1,
            }],
            by_fn: [(
                "f".into(),
                vec![RefUse {
                    sym: 0,
                    access: 1,
                    lines: vec![2],
                }],
            )]
            .into_iter()
            .collect(),
        });
        assert!(compute_delta(&base, &base, None).refs.is_none());
        let mut head = base.clone();
        head.refs.as_mut().unwrap().by_fn.get_mut("f").unwrap()[0].access = 3;
        let d = compute_delta(&base, &head, None);
        assert_eq!(d.refs, head.refs);
        let text = serde_json::to_string(&d).unwrap();
        let back: AtlasDelta = serde_json::from_str(&text).unwrap();
        assert_eq!(applied(&base, &back).refs, head.refs);
        // Clearing refs in head clears base.refs too.
        let mut cleared = base.clone();
        cleared.refs = None;
        let d_clear = compute_delta(&base, &cleared, None);
        assert!(d_clear.refs.is_some());
        assert_eq!(applied(&base, &d_clear).refs, None);
    }

    fn test(name: &str, entry: &str) -> Test {
        serde_json::from_value(json!({"name": name, "entry": [entry]})).expect("test")
    }

    #[test]
    fn a_delta_written_before_tests_leaves_the_base_tests() {
        let mut base = base();
        base.tests = Some(vec![test("t_f", "f")]);
        let old = json!({"schema": "repo-atlas-delta/1", "base": {"functions": 5, "edges": 5},
                         "removed": ["d"]});
        let d: AtlasDelta = serde_json::from_value(old).unwrap();
        assert_eq!(d.tests, None);
        assert_eq!(applied(&base, &d).tests, base.tests);
    }

    #[test]
    fn tests_changes_and_clear_roundtrip_through_delta() {
        let mut base = base();
        base.tests = Some(vec![test("t_f", "f")]);
        let d = compute_delta(&base, &base, None);
        assert!(d.tests.is_none() && !json!(d).as_object().unwrap().contains_key("tests"));
        // t_f enters somewhere else and t_d is new
        let mut head = base.clone();
        head.tests = Some(vec![test("t_f", "a"), test("t_d", "d")]);
        let d = compute_delta(&base, &head, None);
        assert_eq!(d.tests, head.tests);
        let back: AtlasDelta = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(applied(&base, &back).tests, head.tests);
        // a base without tests gets the head's
        let mut bare = base.clone();
        bare.tests = None;
        let d_add = compute_delta(&bare, &head, None);
        assert_eq!(applied(&bare, &d_add).tests, head.tests);
        // no tests in head clears base.tests
        let d_clear = compute_delta(&base, &bare, None);
        assert_eq!(d_clear.tests, Some(vec![]));
        assert_eq!(applied(&base, &d_clear).tests, None);
    }

    #[test]
    fn tests_of_the_snapshot_alone_roundtrip_through_delta() {
        use crate::{SmellOptions, View, compute_static_metrics, smells, tests_for};
        // what the tests make of an atlas: those that reach c, and the smells (unreached code)
        let seen = |a: &Atlas| {
            let h = History::new(a);
            let view = View::new(h.snapshot(h.len() - 1));
            let names: Vec<String> = (tests_for(a, &view, &["c"], None).tests.into_iter())
                .map(|t| t.name)
                .collect();
            let metrics = compute_static_metrics(a, &view);
            let smells = smells(a, &view, &metrics, None, &SmellOptions::default());
            (names, smells)
        };
        let through = |base: &Atlas, head: &Atlas| {
            let text = serde_json::to_string(&compute_delta(base, head, None)).unwrap();
            let d: AtlasDelta = serde_json::from_str(&text).unwrap();
            (d.tests.clone(), applied(base, &d))
        };
        let mut base = base();
        base.base.commands.clear();
        base.base.tests = Some(vec![test("t_f", "f")]);
        let (tests, out) = through(&base, &base);
        assert_eq!((tests, &out), (None, &base));
        // Same effective test list moved from base.tests to top-level tests: delta omits tests,
        // and applying it preserves lookup results in tests_for and smells.
        let mut moved_top = base.clone();
        moved_top.tests = moved_top.base.tests.take();
        let (tests, out) = through(&base, &moved_top);
        assert_eq!(tests, None);
        assert_eq!(seen(&out), seen(&moved_top));
        assert_eq!(seen(&out).0, ["t_f"]);

        // only the snapshot's list changes: d is reached now and f is not
        let mut head = base.clone();
        head.base.tests = Some(vec![test("t_d", "d")]);
        let (tests, out) = through(&base, &head);
        assert_eq!(tests, head.base.tests);
        assert_eq!((&out.tests, &out.base.tests), (&head.base.tests, &None));
        // the same head with its list at the top gives the same patch and the same answers
        let mut top = head.clone();
        top.tests = top.base.tests.take();
        assert_eq!(through(&base, &top), (tests, out.clone()));
        assert_eq!(seen(&out), seen(&top));
        assert_eq!(seen(&out).0, ["t_d"]);
        assert_eq!(seen(&out).1, seen(&head).1);
        assert_ne!(seen(&out).1, seen(&base).1);

        // a base with both lists is not left with its old one under the new
        let mut both = base.clone();
        both.tests.clone_from(&both.base.tests);
        assert_eq!(through(&both, &head).1, out);

        // no tests in head: neither list is left
        let mut bare = base.clone();
        bare.base.tests = None;
        for from in [&base, &both] {
            let (tests, out) = through(from, &bare);
            assert_eq!(tests, Some(vec![]));
            assert_eq!(out, bare);
            assert_eq!(seen(&out), seen(&bare));
        }
    }

    /// `base()` and one later commit `def`: `c` changed, `e` added, called by `d`.
    fn with_commit() -> Atlas {
        let mut a = base();
        let f = |id: &str, code: &str| {
            json!({"id": id, "crate": "app", "name": id, "file": "src/a.cc", "line": 1,
                   "code": code, "hash": atlas_model::hash::body_hash(code)})
        };
        let commit = json!({
            "sha": "def", "title": "change c", "pr": 7,
            "delta": {
                "functions": {"added": [f("e", "void e() {}")], "modified": [f("c", "void c() { e(); }")]},
                "edges": {"added": [{"from": "d", "to": "e", "kind": "call"}]},
            },
        });
        a.commits = Some(vec![serde_json::from_value(commit).expect("commit")]);
        a
    }

    #[test]
    fn an_atlas_with_history_is_compared_and_patched_at_its_last_commit() {
        let base = with_commit();
        let same = compute_delta(&base, &base, None);
        assert_eq!(json!(same)["base"], json!({"functions": 6, "edges": 6}));
        // the head is the tip as one snapshot, without b
        let mut head = base.clone();
        (head.base, head.commits) = (tip_base(&base).into_owned(), None);
        head.base.functions.retain(|f| f.id != "b");
        head.base.edges.retain(|e| e.from != "b" && e.to != "b");
        assert_eq!(head.base.commit.sha, "def");
        let d = compute_delta(&base, &head, None);
        // c and e are the same at the tip: only b and f's edge to it changed
        assert_eq!(
            (
                d.functions.len(),
                &d.removed,
                d.edges.keys().collect::<Vec<_>>()
            ),
            (0, &vec!["b".to_string()], vec![&"f".to_string()])
        );
        let out = applied(&base, &d);
        assert_eq!(out.commits, None);
        let commit = &out.base.commit;
        assert_eq!(
            (commit.sha.as_str(), commit.title.as_deref(), commit.pr),
            ("def", Some("change c"), Some(7))
        );
        assert_eq!(sorted(out.clone()), sorted(head));
        let report = atlas_model::validate(&serde_json::to_value(&out).expect("json"));
        assert!(report.ok(), "{report:?}");

        // History s0(abc) -> s1(def, adds test T) -> s2(ghi, keeps T): flattening commits drops s1,
        // so `since = Some("def")` must be cleared or validate() reports `test_since_unknown`.
        let mut with_t = with_commit();
        with_t.base.tests = Some(vec![]);
        let mut t_s1 = test("t_since", "c");
        t_s1.since = Some("def".into());
        with_t.tests = Some(vec![t_s1]);
        with_t.commits.as_mut().unwrap()[0]
            .delta
            .as_mut()
            .unwrap()
            .tests =
            Some(serde_json::from_value(json!({"added": [test("t_since", "c")]})).unwrap());
        with_t
            .commits
            .as_mut()
            .unwrap()
            .push(serde_json::from_value(json!({"sha": "ghi", "delta": {}})).unwrap());
        let mut head_same = with_t.clone();
        head_same.commits = None;
        head_same.base.commit.sha = "ghi".into();
        head_same.base.tests = None;
        head_same.tests = Some(vec![test("t_since", "c")]);
        let d_same = compute_delta(&with_t, &head_same, None);
        assert_eq!(d_same.tests, None);
        let out_same = applied(&with_t, &d_same);
        assert_eq!(out_same.tests.as_ref().unwrap()[0].since, None);
        assert_eq!(out_same.base.tests.as_ref().unwrap()[0].since, None);
        let report = atlas_model::validate(&serde_json::to_value(&out_same).expect("json"));
        assert!(report.ok(), "{report:?}");

        // the base without the commit is another snapshot
        assert!(matches!(
            apply_delta(&super::tests::base(), &d),
            DeltaApplyOutcome::Mismatch { .. }
        ));
    }

    #[test]
    fn file_hashes_are_replaced_whole_or_cleared() {
        let hashes = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            (pairs.iter())
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let mut base = base();
        base.file_hashes = Some(hashes(&[("src/a.cc", "h1")]));
        let mut head = base.clone();
        assert_eq!(compute_delta(&base, &head, None).file_hashes, None);
        head.file_hashes = Some(hashes(&[("src/a.cc", "h2"), ("src/b.cc", "h3")]));
        let d = compute_delta(&base, &head, None);
        assert_eq!(
            json!(d)["fileHashes"],
            json!({"src/a.cc": "h2", "src/b.cc": "h3"})
        );
        assert_eq!(applied(&base, &d), head);
        head.file_hashes = None;
        let d = compute_delta(&base, &head, None);
        assert_eq!(json!(d)["fileHashes"], json!({}));
        assert_eq!(applied(&base, &d).file_hashes, None);
        // a delta written before fileHashes leaves the base's
        let old = json!({"schema": DELTA_SCHEMA, "base": {"functions": 5, "edges": 5}});
        let old: AtlasDelta = serde_json::from_value(old).expect("delta");
        assert_eq!(applied(&base, &old).file_hashes, base.file_hashes);
    }
}
