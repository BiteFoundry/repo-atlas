//! `impact` (C6) and `tests_for` (C7) over small hand-made graphs.

use atlas_engine::{
    ChangeKind, CoverageSidecar, Engine, ImpactOptions, ImpactResult, TestsForResult,
    ZeroTestsReason, impact, tests_for,
};
use atlas_model::Atlas;
use atlas_model::schema::Confidence;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn call(from: &str, to: &str) -> Value {
    json!({"from": from, "to": to, "kind": "call"})
}

fn cmd(id: &str, root: &str) -> Value {
    json!({"id": id, "group": "g", "verb": id, "label": format!("g {id}"), "root": root})
}

/// An atlas whose functions are the ends of `edges` and `lone`: `src/<id>.rs:10`, symbol `usr:<id>`.
fn atlas(edges: Vec<Value>, lone: &[&str], commands: Vec<Value>, rest: Value) -> Atlas {
    let mut ids: BTreeSet<String> = lone.iter().map(|s| s.to_string()).collect();
    for e in &edges {
        ids.insert(e["from"].as_str().unwrap().into());
        ids.insert(e["to"].as_str().unwrap().into());
    }
    let functions: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({"id": id, "symbol": format!("usr:{id}"), "crate": "k", "name": id,
                "file": format!("src/{id}.rs"), "line": 10, "code": "", "hash": "h"})
        })
        .collect();
    let mut doc = json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "t"},
        "crates": [{"id": "k", "name": "k"}],
        "base": {"commit": {"sha": "c0"}, "functions": functions, "edges": edges,
            "commands": commands},
    });
    for (k, v) in rest.as_object().unwrap() {
        doc[k] = v.clone();
    }
    Atlas::from_value(doc).unwrap()
}

fn run(a: &Atlas, targets: &[&str], opts: &ImpactOptions) -> ImpactResult {
    let engine = Engine::new(a).unwrap();
    impact(a, &engine.view(0), targets, opts, None)
}

fn run_tests(a: &Atlas, targets: &[&str], cov: Option<&CoverageSidecar>) -> TestsForResult {
    let engine = Engine::new(a).unwrap();
    tests_for(a, &engine.view(0), targets, cov)
}

fn opts(change: ChangeKind, depth: usize, direct_only: bool) -> ImpactOptions {
    ImpactOptions {
        change,
        depth,
        direct_only,
    }
}

fn ids(list: &[atlas_engine::ImpactCaller]) -> Vec<(&str, usize)> {
    list.iter().map(|c| (c.id.as_str(), c.depth)).collect()
}

/// root → e → d ⇢chan c → a → t1, a → t2 (inferred), x → b → t1 (inferred, via vtable);
/// commands: `far` at root, `near` at a.
fn chain() -> Atlas {
    atlas(
        vec![
            json!({"from": "a", "to": "t1", "kind": "call", "sites": [{"line": 3}, {"line": 4}]}),
            json!({"from": "a", "to": "t2", "kind": "dyn", "conf": "inferred",
                "sites": [{"line": 5}]}),
            json!({"from": "b", "to": "t1", "kind": "dyn", "conf": "inferred", "via": "vtable"}),
            call("c", "a"),
            json!({"from": "d", "to": "c", "kind": "chan"}),
            call("e", "d"),
            call("root", "e"),
            call("x", "b"),
        ],
        &["alone"],
        vec![cmd("far", "root"), cmd("near", "a")],
        json!({}),
    )
}

#[test]
fn callers_by_depth() {
    let a = chain();
    let r = run(&a, &["t1"], &opts(ChangeKind::Body, 3, false));
    assert_eq!(ids(&r.direct), [("a", 1), ("b", 1)]);
    assert_eq!(ids(&r.transitive), [("c", 2), ("x", 2), ("d", 3)]);
    assert!(r.has_inferred_callers);
    let (ca, cb) = (&r.direct[0], &r.direct[1]);
    assert_eq!((ca.file.as_str(), ca.line), ("src/a.rs", 10));
    assert_eq!((ca.conf, ca.sites_count), (None, 2));
    assert_eq!(cb.conf, Some(Confidence::Inferred));
    assert_eq!(cb.via.as_deref(), Some("vtable"));

    let r = run(&a, &["t1"], &opts(ChangeKind::Body, 2, false));
    assert_eq!(ids(&r.transitive), [("c", 2), ("x", 2)]);
    for depth in [0, 1] {
        let r = run(&a, &["t1"], &opts(ChangeKind::Body, depth, false));
        assert_eq!(ids(&r.direct), [("a", 1), ("b", 1)]);
        assert!(r.transitive.is_empty());
    }
}

#[test]
fn direct_only_leaves_out_inferred_edges() {
    let a = chain();
    let r = run(&a, &["t1"], &opts(ChangeKind::Body, 3, true));
    assert_eq!(ids(&r.direct), [("a", 1)]);
    assert_eq!(ids(&r.transitive), [("c", 2), ("d", 3)]);
    // the inferred caller is still reported as a risk
    assert!(r.has_inferred_callers);
    // t2's only caller is inferred
    let r = run(&a, &["t2"], &opts(ChangeKind::Body, 3, true));
    assert!(r.direct.is_empty() && r.transitive.is_empty() && r.commands.is_empty());
    assert!(r.has_inferred_callers);
}

#[test]
fn commands_with_distance_and_indirect_crossing() {
    let a = chain();
    let r = run(&a, &["t1"], &ImpactOptions::default());
    let got: Vec<_> = r
        .commands
        .iter()
        .map(|c| (c.id.as_str(), c.label.as_str(), c.distance, c.indirect))
        .collect();
    assert_eq!(
        got,
        [("near", "g near", 1, false), ("far", "g far", 5, true)]
    );
    // the depth limit bounds the caller lists, not the commands
    let r = run(&a, &["t1"], &opts(ChangeKind::Body, 1, false));
    assert_eq!(r.commands.len(), 2);
    // a command whose handler is the target
    let r = run(&a, &["a"], &ImpactOptions::default());
    assert_eq!(
        (r.commands[0].id.as_str(), r.commands[0].distance),
        ("near", 0)
    );
}

#[test]
fn unknown_or_no_targets_give_an_empty_result() {
    let a = chain();
    for targets in [&[][..], &["no_such_function"][..]] {
        let r = run(&a, targets, &opts(ChangeKind::Delete, 3, false));
        assert_eq!(r.change, "delete");
        assert_eq!((r.risk.score, r.risk.level.as_str()), (0, "low"));
        assert!(r.risk.factors.is_empty() && r.direct.is_empty() && r.commands.is_empty());
    }
}

#[test]
fn several_targets_share_callers() {
    let a = chain();
    let r = run(&a, &["t1", "t2", "t1"], &ImpactOptions::default());
    // a calls both overrides: once, the certain edge, the sites of both
    assert_eq!(ids(&r.direct), [("a", 1), ("b", 1)]);
    assert_eq!((r.direct[0].conf, r.direct[0].sites_count), (None, 3));
    assert_eq!(ids(&r.transitive), [("c", 2), ("x", 2), ("d", 3)]);

    // two overrides with separate callers, commands, surfaces and tests: the union
    let a = atlas(
        vec![
            call("h1", "o1"),
            call("h2", "o2"),
            call("both", "o1"),
            call("both", "o2"),
            call("o1", "o2"),
        ],
        &[],
        vec![cmd("c1", "h1"), cmd("c2", "h2")],
        json!({
            "surfaces": [
                {"kind": "tcl_command", "name": "one", "handlers": ["h1"]},
                {"kind": "tcl_command", "name": "two", "handlers": ["h2"]},
            ],
            "tests": [{"name": "t_one", "entry": ["h1"]}, {"name": "t_two", "entry": ["h2"]}],
        }),
    );
    let r = run(&a, &["o1", "o2"], &ImpactOptions::default());
    // the call between the overrides is not a caller
    assert_eq!(ids(&r.direct), [("both", 1), ("h1", 1), ("h2", 1)]);
    let names = |v: Vec<&str>| v.join(",");
    assert_eq!(
        names(r.commands.iter().map(|c| c.id.as_str()).collect()),
        "c1,c2"
    );
    assert_eq!(
        names(r.surfaces.iter().map(|s| s.name.as_str()).collect()),
        "one,two"
    );
    assert_eq!(
        names(r.tests.iter().map(|t| t.name.as_str()).collect()),
        "t_one,t_two"
    );
    let one = run(&a, &["o1"], &ImpactOptions::default());
    assert_eq!(one.commands.len(), 1);
    assert_eq!(one.surfaces.len(), 1);
}

#[test]
fn public_surfaces_at_the_handler_and_below_it() {
    // handler → m1 → m2 → helper; var_check → m2
    let a = atlas(
        vec![
            call("handler", "m1"),
            call("m1", "m2"),
            call("m2", "helper"),
            call("var_check", "m2"),
            call("emit", "elsewhere"),
        ],
        &[],
        vec![],
        json!({"surfaces": [
            {"kind": "tcl_command", "name": "place_design", "handlers": ["handler"],
                "reg": "src/reg.cpp:7"},
            {"kind": "app_var", "name": "max_fanout", "handlers": ["handler", "var_check"]},
            {"kind": "message", "name": "PLC-001", "handlers": ["emit"]},
            {"kind": "message", "name": "PLC-002", "handlers": ["helper", "handler"]},
            {"kind": "tcl_command", "name": "no_handlers"},
        ]}),
    );
    let surfaces = |targets: &[&str]| -> Vec<(String, String, String)> {
        run(&a, targets, &ImpactOptions::default())
            .surfaces
            .into_iter()
            .map(|s| (s.kind, s.name, s.via_handler))
            .collect()
    };
    let s = |k: &str, n: &str, h: &str| (k.to_string(), n.to_string(), h.to_string());
    // three hops below the Tcl command; the nearer of two handlers; the target itself first
    assert_eq!(
        surfaces(&["helper"]),
        [
            s("app_var", "max_fanout", "var_check"),
            s("message", "PLC-002", "helper"),
            s("tcl_command", "place_design", "handler"),
        ]
    );
    // the handler itself; equally near handlers in name order
    assert_eq!(
        surfaces(&["handler"]),
        [
            s("app_var", "max_fanout", "handler"),
            s("message", "PLC-002", "handler"),
            s("tcl_command", "place_design", "handler"),
        ]
    );
    assert_eq!(surfaces(&["elsewhere"]), [s("message", "PLC-001", "emit")]);
    let r = run(&a, &["helper"], &ImpactOptions::default());
    assert_eq!(r.surfaces[2].reg.as_deref(), Some("src/reg.cpp:7"));
    // the depth limit does not hide a surface
    let r = run(&a, &["helper"], &opts(ChangeKind::Body, 1, false));
    assert_eq!(r.surfaces.len(), 3);
}

fn factors(r: &ImpactResult) -> Vec<(&str, usize, u32)> {
    r.risk
        .factors
        .iter()
        .map(|f| (f.name.as_str(), f.value, f.points))
        .collect()
}

#[test]
fn risk_factors_for_each_change_kind() {
    let a = chain();
    for (change, name, points, score, level) in [
        (ChangeKind::Delete, "delete", 20, 64, "high"),
        (ChangeKind::Signature, "signature", 15, 59, "high"),
        (ChangeKind::Move, "move", 10, 54, "high"),
        (ChangeKind::Rename, "rename", 10, 54, "high"),
        (ChangeKind::Body, "body", 5, 49, "medium"),
    ] {
        let r = run(&a, &["t1"], &opts(change, 3, false));
        assert_eq!(r.change, name);
        assert_eq!(
            factors(&r),
            [
                ("change_kind", 1, points),
                ("direct_callers", 2, 6),
                ("transitive_callers", 3, 3),
                ("commands", 2, 10),
                ("inferred_callers", 1, 10),
                ("no_tests", 1, 15),
            ]
        );
        assert_eq!(
            (r.risk.score, r.risk.level.as_str()),
            (score, level),
            "{name}"
        );
        assert_eq!(ChangeKind::parse(name), Some(change));
    }
}

#[test]
fn risk_levels_and_the_no_tests_penalty() {
    // nothing calls it and no test reaches it
    let a = chain();
    let r = run(&a, &["alone"], &ImpactOptions::default());
    assert_eq!(factors(&r), [("change_kind", 1, 5), ("no_tests", 1, 15)]);
    assert_eq!((r.risk.score, r.risk.level.as_str()), (20, "low"));
    let r = run(&a, &["alone"], &opts(ChangeKind::Delete, 3, false));
    assert_eq!((r.risk.score, r.risk.level.as_str()), (35, "medium"));

    // a test takes the penalty away
    let tested = atlas(
        vec![call("test_fn", "f")],
        &[],
        vec![],
        json!({"tests": [{"name": "covers_f", "entry": ["test_fn"]}]}),
    );
    let r = run(&tested, &["f"], &ImpactOptions::default());
    assert_eq!(
        factors(&r),
        [("change_kind", 1, 5), ("direct_callers", 1, 3)]
    );
    assert_eq!((r.risk.score, r.risk.level.as_str()), (8, "low"));
    assert_eq!(r.tests.len(), 1);
    assert_eq!(
        (r.tests[0].source.as_str(), r.tests[0].distance),
        ("static", Some(1))
    );

    // every factor at its cap: the sum is 120, the score 100
    let mut edges: Vec<Value> = (0..10).map(|i| call(&format!("c{i}"), "t")).collect();
    edges.extend((0..20).map(|i| call(&format!("p{i:02}"), "c0")));
    let wide = atlas(
        edges,
        &[],
        (0..5)
            .map(|i| cmd(&format!("cmd{i}"), &format!("c{i}")))
            .collect(),
        json!({"surfaces": (0..4).map(|i| json!({"kind": "tcl_command",
            "name": format!("s{i}"), "handlers": [format!("c{i}")]})).collect::<Vec<_>>()}),
    );
    let r = run(&wide, &["t"], &opts(ChangeKind::Delete, 3, false));
    assert_eq!(
        factors(&r),
        [
            ("change_kind", 1, 20),
            ("direct_callers", 10, 25),
            ("transitive_callers", 20, 15),
            ("commands", 5, 20),
            ("public_surfaces", 4, 25),
            ("no_tests", 1, 15),
        ]
    );
    assert_eq!((r.risk.score, r.risk.level.as_str()), (100, "critical"));
}

/// test_far → mid → near_fn → f; `g` is called by nothing.
fn tested() -> Atlas {
    atlas(
        vec![
            call("near_fn", "f"),
            call("mid", "near_fn"),
            call("test_far", "mid"),
        ],
        &["g", "idle"],
        vec![],
        json!({"tests": [
            {"name": "far", "crate": "k", "framework": "gtest", "entry": ["test_far"]},
            {"name": "near", "crate": "k", "kind": "unit", "entry": ["test_far", "near_fn", "mid"]},
            {"name": "tie", "entry": ["near_fn", "f", "idle"]},
            {"name": "unrelated", "entry": ["idle"]},
            {"name": "no_entry"},
        ]}),
    )
}

type Row<'a> = (&'a str, &'a str, Option<usize>, Option<&'a str>);

fn rows(r: &TestsForResult) -> Vec<Row<'_>> {
    r.tests
        .iter()
        .map(|t| {
            (
                t.name.as_str(),
                t.source.as_str(),
                t.distance,
                t.entry.as_deref(),
            )
        })
        .collect()
}

#[test]
fn tests_for_static_matches() {
    let a = tested();
    let r = run_tests(&a, &["f"], None);
    assert_eq!(
        rows(&r),
        [
            ("tie", "static", Some(0), Some("f")),
            ("near", "static", Some(1), Some("near_fn")),
            ("far", "static", Some(3), Some("test_far")),
        ]
    );
    assert_eq!(
        (r.static_count, r.coverage_count, r.has_coverage_sidecar),
        (3, 0, false)
    );
    let far = &r.tests[2];
    assert_eq!(
        (far.krate.as_deref(), far.framework.as_deref()),
        (Some("k"), Some("gtest"))
    );

    // `no_entry` may be the test of anything
    let unmapped = TestsForResult {
        zero_tests_reason: Some(ZeroTestsReason::Unmapped),
        ..TestsForResult::default()
    };
    assert_eq!(run_tests(&a, &["g"], None), unmapped);
    assert_eq!(run_tests(&a, &[], None), TestsForResult::default());
    // several targets: the distance to the nearest
    let r = run_tests(&a, &["f", "mid"], None);
    assert_eq!(
        rows(&r)[..2],
        [
            ("near", "static", Some(0), Some("mid")),
            ("tie", "static", Some(0), Some("f"))
        ]
    );
}

fn sidecar() -> CoverageSidecar {
    CoverageSidecar::from_json(
        &json!({
            "schema": "repo-atlas-coverage/1",
            "symbols": ["f", "usr:g", "usr:f", "elsewhere"],
            "tests": [
                {"id": "cov:far", "name": "far", "kind": "ctest", "symbolIndices": [0, 2]},
                {"id": "cov:by_id", "kind": "ctest", "symbolIndices": [0]},
                {"id": "cov:by_usr", "name": "by_usr", "symbolIndices": [1, 2]},
                {"id": "cov:other", "symbolIndices": [3]},
            ],
        })
        .to_string(),
    )
    .unwrap()
}

#[test]
fn tests_for_coverage_only() {
    let (a, cov) = (tested(), sidecar());
    // g has no static test; the sidecar names it by its symbol
    let r = run_tests(&a, &["g"], Some(&cov));
    assert_eq!(rows(&r), [("by_usr", "coverage", None, None)]);
    assert_eq!(
        (r.static_count, r.coverage_count, r.has_coverage_sidecar),
        (0, 1, true)
    );
    // a sidecar with nothing for the target, and no targets at all
    let r = run_tests(&a, &["idle"], Some(&cov));
    assert_eq!(
        rows(&r),
        [
            ("tie", "static", Some(0), Some("idle")),
            ("unrelated", "static", Some(0), Some("idle"))
        ]
    );
    assert_eq!((r.coverage_count, r.has_coverage_sidecar), (0, true));
    let r = run_tests(&a, &[], Some(&cov));
    assert!(r.tests.is_empty() && r.has_coverage_sidecar);
}

#[test]
fn tests_for_merges_static_and_coverage() {
    let (a, cov) = (tested(), sidecar());
    let r = run_tests(&a, &["f"], Some(&cov));
    assert_eq!(
        rows(&r),
        [
            ("tie", "static", Some(0), Some("f")),
            ("near", "static", Some(1), Some("near_fn")),
            ("far", "static+coverage", Some(3), Some("test_far")),
            // by ID, named by its id; by symbol; each once
            ("by_usr", "coverage", None, None),
            ("cov:by_id", "coverage", None, None),
        ]
    );
    assert_eq!((r.static_count, r.coverage_count), (3, 3));
    // the merged test keeps the static framework, a coverage-only one takes the sidecar's kind
    assert_eq!(r.tests[2].framework.as_deref(), Some("gtest"));
    assert_eq!(r.tests[4].framework.as_deref(), Some("ctest"));
    assert_eq!(r.tests[3].framework, None);

    // impact carries the same tests, so the sidecar takes the no_tests penalty away
    let engine = Engine::new(&a).unwrap();
    let view = engine.view(0);
    let with = impact(&a, &view, &["g"], &ImpactOptions::default(), Some(&cov));
    assert_eq!(
        (with.tests.len(), with.tests[0].source.as_str()),
        (1, "coverage")
    );
    assert_eq!(with.risk.score, 5);
    let without = impact(&a, &view, &["g"], &ImpactOptions::default(), None);
    assert_eq!(without.risk.score, 20);
}

#[test]
fn coverage_sidecar_rejects_bad_documents() {
    let err = |doc: &str| CoverageSidecar::from_json(doc).unwrap_err();
    assert!(err("{").starts_with("coverage JSON:"));
    assert!(err(r#"{"symbols": []}"#).starts_with("coverage JSON:"));
    assert!(
        err(r#"{"schema": "repo-atlas-coverage/1", "extra": 1}"#).starts_with("coverage JSON:")
    );
    assert!(err(r#"{"schema": "repo-atlas-coverage/2"}"#).contains("unsupported coverage schema"));
    let out_of_range = err(r#"{"schema": "repo-atlas-coverage/1", "symbols": ["a"],
            "tests": [{"id": "t", "symbolIndices": [0, 1]}]}"#);
    assert!(
        out_of_range.contains("'t'") && out_of_range.contains("index 1"),
        "{out_of_range}"
    );
    let empty = CoverageSidecar::from_json(r#"{"schema": "repo-atlas-coverage/1"}"#).unwrap();
    assert!(empty.index_by_symbol().is_empty());
}

fn cov(rest: Value) -> CoverageSidecar {
    let mut doc = json!({"schema": "repo-atlas-coverage/1"});
    for (k, v) in rest.as_object().unwrap() {
        doc[k] = v.clone();
    }
    CoverageSidecar::from_json(&doc.to_string()).unwrap()
}

#[test]
fn zero_tests_reasons_without_a_sidecar() {
    use ZeroTestsReason::{NoCoverage, None as Unknown, OutOfScope, Unmapped};
    let lone = |rest: Value| atlas(vec![], &["g", "idle"], vec![], rest);
    let reason = |a: &Atlas| {
        let found = run_tests(a, &["g"], None).zero_tests_reason;
        let of_impact = run(a, &["g"], &ImpactOptions::default()).zero_tests_reason;
        assert_eq!(found, of_impact);
        found
    };
    let mut a = lone(json!({}));
    assert_eq!(reason(&a), Some(Unknown));
    // what is no function of the atlas has no reason
    assert_eq!(run_tests(&a, &["gone"], None).zero_tests_reason, None);
    a.base.functions[0].indirect_calls = Some(0);
    assert_eq!(reason(&a), Some(Unknown));
    a.base.functions[0].indirect_calls = Some(1);
    assert_eq!(reason(&a), Some(NoCoverage));

    let test = |more: Value| {
        let mut t = json!({"name": "t", "entry": ["idle"]});
        for (k, v) in more.as_object().unwrap() {
            t[k] = v.clone();
        }
        lone(json!({"tests": [t]}))
    };
    assert_eq!(reason(&test(json!({}))), Some(NoCoverage));
    assert_eq!(reason(&test(json!({"unresolved": []}))), Some(NoCoverage));
    for gap in [
        json!({"entry": []}),
        json!({"entry": ["idle", "gone"]}),
        json!({"unresolved": ["dyn call"]}),
    ] {
        let mut a = test(gap);
        assert_eq!(reason(&a), Some(Unmapped));
        // packages with tests, without and then with that of `g`
        for (name, want) in [("other", OutOfScope), ("k", Unmapped)] {
            let packages = json!([{"name": name, "dir": "d"}]);
            a.base.test_coverage = Some(serde_json::from_value(packages).unwrap());
            assert_eq!(reason(&a), Some(want));
        }
    }
}

#[test]
fn zero_tests_reasons_with_a_sidecar() {
    use ZeroTestsReason::{MeasuredZero, NoCoverage, None as Unknown, OutOfScope, Unmapped};
    let a = tested();
    let reason = |rest: Value| run_tests(&a, &["g"], Some(&cov(rest))).zero_tests_reason;
    for zero in ["g", "usr:g"] {
        let doc = json!({"measuredZeroSymbols": [zero], "observedFiles": ["src/f.rs"]});
        assert_eq!(reason(doc), Some(MeasuredZero));
    }
    let doc = json!({"observedFiles": ["src/f.rs"], "unmappedFiles": ["src/f.rs"]});
    assert_eq!(reason(doc), Some(OutOfScope));
    let both = ["src/f.rs", "src/g.rs"];
    let doc = json!({"observedFiles": both, "unmappedFiles": ["src/g.rs"]});
    assert_eq!(reason(doc), Some(Unmapped));
    // the unmapped records of another file say nothing about this one
    let stats = json!({"totalRecords": 9, "mappedRecords": 0, "unmappedRecords": 9});
    let doc = json!({"observedFiles": both, "unmappedFiles": ["src/f.rs"], "stats": stats});
    assert_eq!(reason(doc), Some(NoCoverage));
    assert_eq!(reason(json!({"tests": [{"id": "t"}]})), Some(NoCoverage));
    assert_eq!(reason(json!({})), Some(Unknown));
}

#[test]
fn a_test_mapped_to_the_file_is_listed_last_and_keeps_the_no_tests_penalty() {
    let a = tested();
    let files = ["src/f.rs", "src/g.rs"];
    let sidecar = cov(json!({"symbols": ["f"], "observedFiles": files, "tests": [
        {"id": "a_suite", "kind": "ctest", "mappedFiles": files},
        {"id": "z_ran", "symbolIndices": [0], "mappedFiles": files},
        {"id": "far", "mappedFiles": ["src/f.rs"]},
        {"id": "other", "mappedFiles": ["src/idle.rs"]},
    ]}));
    let r = run_tests(&a, &["f"], Some(&sidecar));
    assert_eq!(
        rows(&r)[2..],
        [
            ("far", "static", Some(3), Some("test_far")),
            ("z_ran", "coverage", None, None),
            ("a_suite", "file_map", None, None),
        ]
    );
    assert_eq!(
        (r.static_count, r.coverage_count, r.file_map_count),
        (3, 1, 1)
    );
    let r = run_tests(&a, &["g"], Some(&sidecar));
    assert_eq!((r.tests.len(), r.file_map_count), (2, 2));
    assert_eq!(r.zero_tests_reason, None);
    let engine = Engine::new(&a).unwrap();
    let view = engine.view(0);
    let r = impact(&a, &view, &["g"], &ImpactOptions::default(), Some(&sidecar));
    assert_eq!((r.tests.len(), r.zero_tests_reason), (2, None));
    assert_eq!(factors(&r), [("change_kind", 1, 5), ("no_tests", 1, 15)]);
}
