//! Personal-workspace delta patch (`repo-atlas-delta/1`): diff-based overlay computed from a
//! warm full build against a base atlas, and applied in memory on top of the matching base.

use atlas_model::schema::{Atlas, Command, Crate, Edge, Function, RefIndex, Test};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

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
    /// Whole replacement of `Atlas.tests` when it changed from base (empty clears `base.tests`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<Vec<Test>>,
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

/// The patch that turns `base` into `head`: the functions that are new or differ, the ids that
/// are gone, the whole outgoing edge list of each kept function whose edges differ, and the
/// crates and commands when they differ.
pub fn compute_delta(base: &Atlas, head: &Atlas, label: Option<String>) -> AtlasDelta {
    let (b, h) = (&base.base, &head.base);
    let was: HashMap<&str, &Function> = b.functions.iter().map(|f| (f.id.as_str(), f)).collect();
    let now: HashSet<&str> = h.functions.iter().map(|f| f.id.as_str()).collect();
    let mut removed: Vec<String> = (b.functions.iter())
        .filter(|f| !now.contains(f.id.as_str()))
        .map(|f| f.id.clone())
        .collect();
    removed.sort();
    let outgoing = |edges: &'_ [Edge]| {
        let mut out: HashMap<String, Vec<Edge>> = HashMap::new();
        for e in edges {
            out.entry(e.from.clone()).or_default().push(e.clone());
        }
        out
    };
    let (be, mut he) = (outgoing(&b.edges), outgoing(&h.edges));
    let edges = (h.functions.iter())
        .filter_map(|f| {
            let new = he.remove(&f.id).unwrap_or_default();
            (be.get(&f.id).map_or(&[][..], Vec::as_slice) != new).then(|| (f.id.clone(), new))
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
        tests: (base.tests != head.tests).then(|| head.tests.clone().unwrap_or_default()),
    }
}

/// `base` with `delta` applied, when `delta` was computed against `base`. An edge or a command
/// of an untouched function that points at a removed one goes with it.
pub fn apply_delta(base: &Atlas, delta: &AtlasDelta) -> DeltaApplyOutcome {
    if delta.schema != DELTA_SCHEMA {
        return DeltaApplyOutcome::Mismatch {
            reason: format!("unsupported_schema:{}", delta.schema),
        };
    }
    let snapshot_id = base.snapshot.as_ref().map(|s| s.id.clone());
    if delta.base.snapshot_id != snapshot_id
        || delta.base.functions != base.base.functions.len()
        || delta.base.edges != base.base.edges.len()
    {
        return DeltaApplyOutcome::Mismatch {
            reason: "base_changed".into(),
        };
    }
    let mut out = base.clone();
    if let Some(crates) = &delta.crates {
        out.crates = crates.clone();
    }
    let removed: HashSet<&str> = delta.removed.iter().map(String::as_str).collect();
    let mut updated: HashMap<&str, &Function> =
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
    let live: HashSet<&str> = b.functions.iter().map(|f| f.id.as_str()).collect();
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
        out.tests = (!ts.is_empty()).then(|| ts.clone());
    }
    DeltaApplyOutcome::Applied {
        atlas: Box::new(out),
        functions_changed: delta.functions.len(),
        functions_removed: delta.removed.len(),
        edge_sources_changed: delta.edges.len(),
    }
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
}
