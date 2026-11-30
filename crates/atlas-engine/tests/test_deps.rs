//! Focused regression tests for commit-scoped test history, same-name identity, and
//! non-graph test impact dependencies (`const`, `type`, `helper`) in `atlas-engine`,
//! `atlas-model` validation, and `atlas-model::packed`.
use atlas_engine::{Engine, Reason, golden};
use atlas_model::packed::{decode_with_code, encode};
use atlas_model::schema::{
    Atlas, Base, BaseCommit, Command, Commit, Crate, Delta, Function, FunctionDelta, Repo, Test,
    TestDelta, TestDep, TestDepKind,
};
use atlas_model::{SCHEMA, validate};
use pretty_assertions::assert_eq;

fn func(id: &str, krate: &str, code: &str) -> Function {
    Function {
        id: id.into(),
        symbol: Some(format!("rust-analyzer cargo {krate} 0.1.0 {id}().")),
        krate: krate.into(),
        name: id.rsplit("::").next().unwrap_or(id).into(),
        file: format!("crates/{krate}/src/lib.rs"),
        line: 1,
        summary: Some(format!("Summary of {id}.")),
        keywords: None,
        doc: None,
        hash: atlas_model::hash::body_hash(code),
        code: code.into(),
        hub: None,
        note: None,
        lib_trait: None,
    }
}

fn dep(id: &str, kind: TestDepKind, code: &str) -> TestDep {
    TestDep {
        id: id.into(),
        kind,
        hash: atlas_model::hash::body_hash(code),
    }
}

fn test_rec(
    id: Option<&str>,
    name: &str,
    krate: &str,
    entry: &[&str],
    deps: Vec<TestDep>,
    since: Option<&str>,
) -> Test {
    Test {
        id: id.map(String::from),
        name: name.into(),
        krate: Some(krate.into()),
        kind: Some("단위".into()),
        framework: None,
        entry_ctx: None,
        entry: Some(entry.iter().map(|s| (*s).to_string()).collect()),
        deps: (!deps.is_empty()).then_some(deps),
        input_files: None,
        since: since.map(String::from),
    }
}

#[test]
fn commit_scoped_test_history_preserves_historical_entries_and_same_name_identity() {
    let fa_v1 = func("alpha::a", "alpha", "pub fn a() -> i32 { 1 }");
    let fa_v2 = func("alpha::a", "alpha", "pub fn a() -> i32 { 2 }");
    let fb = func("alpha::b", "alpha", "pub fn b() -> i32 { 10 }");
    let fu = func("beta::untouched", "beta", "pub fn untouched() -> i32 { 3 }");

    let alpha_test_ab = test_rec(
        Some("alpha::lib:alpha::tests::tracks_a"),
        "tests::tracks_a",
        "alpha",
        &["alpha::a"],
        vec![],
        None,
    );
    let alpha_test_c = test_rec(
        Some("alpha::lib:alpha::tests::tracks_a"),
        "tests::tracks_a",
        "alpha",
        &["alpha::b"],
        vec![],
        None,
    );
    let beta_same_name = test_rec(
        Some("beta::lib:beta::tests::tracks_a"),
        "tests::tracks_a",
        "beta",
        &["beta::untouched"],
        vec![],
        None,
    );
    let beta_unique = test_rec(
        Some("beta::lib:beta::tests::new_unique"),
        "tests::new_unique",
        "beta",
        &["beta::untouched"],
        vec![],
        None,
    );

    let atlas = Atlas {
        schema: SCHEMA.into(),
        repo: Repo {
            name: "hist-demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        index: None,
        crates: vec![
            Crate {
                id: "alpha".into(),
                name: "alpha".into(),
            },
            Crate {
                id: "beta".into(),
                name: "beta".into(),
            },
        ],
        base: Base {
            commit: BaseCommit {
                sha: "aaaa111".into(),
                title: Some("A initial".into()),
                pr: None,
                merged_at: None,
            },
            functions: vec![fa_v1, fb, fu],
            edges: vec![],
            commands: vec![Command {
                id: "cmd:a".into(),
                group: "CLI".into(),
                verb: "CLI".into(),
                label: "a".into(),
                root: "alpha::a".into(),
                desc: None,
                reg: Some("crates/alpha/src/lib.rs:1".into()),
            }],
            tests: Some(vec![alpha_test_ab.clone()]),
        },
        commits: Some(vec![
            Commit {
                sha: "bbbb222".into(),
                title: Some("B modifies alpha::a".into()),
                pr: None,
                merged_at: None,
                files: None,
                delta: Some(Delta {
                    functions: Some(FunctionDelta {
                        added: None,
                        modified: Some(vec![fa_v2]),
                        removed: None,
                    }),
                    edges: None,
                    commands: None,
                    tests: None,
                }),
            },
            Commit {
                sha: "cccc333".into(),
                title: Some("C retargets alpha test and adds beta tests".into()),
                pr: None,
                merged_at: None,
                files: None,
                delta: Some(Delta {
                    functions: None,
                    edges: None,
                    commands: None,
                    tests: Some(TestDelta {
                        added: Some(vec![beta_same_name.clone(), beta_unique.clone()]),
                        modified: Some(vec![alpha_test_c.clone()]),
                        removed: None,
                    }),
                }),
            },
        ]),
        tests: Some(vec![
            alpha_test_c,
            Test {
                since: Some("cccc333".into()),
                ..beta_same_name
            },
            Test {
                since: Some("cccc333".into()),
                ..beta_unique
            },
        ]),
        couplings: None,
        policy: None,
        ui: None,
        statechart: None,
    };

    let report = validate(&serde_json::to_value(&atlas).unwrap());
    assert!(report.ok(), "{:?}", report.errors);

    // Packed binary round-trip preserves base.tests, delta.tests, Test.id and Test.deps.
    let (structure, code) = encode(&atlas);
    let decoded = decode_with_code(&structure, &code).expect("decode");
    assert_eq!(decoded, atlas);

    for candidate in [&atlas, &decoded] {
        let engine = Engine::new(candidate).expect("engine");

        // Historical A..B still uses commit B's entry (`alpha::a`), not C's (`alpha::b`).
        let ab = engine.diff(0, 1);
        assert_eq!(ab.tests.len(), 1);
        assert_eq!(
            ab.tests[0].id.as_deref(),
            Some("alpha::lib:alpha::tests::tracks_a")
        );
        assert_eq!(
            ab.tests[0].reason,
            Reason::Call {
                function: "alpha::a".into(),
                d: 1
            }
        );
        assert!(ab.skipped.is_empty());

        // B..C selects both new beta tests (including same-name `tests::tracks_a`) and skips alpha's.
        let bc = engine.diff(1, 2);
        assert!(
            bc.nextest()
                .contains("(package(=beta) & kind(lib) & binary(=beta) & test(=tests::tracks_a))")
        );
        let selected_ids: Vec<_> = bc
            .tests
            .iter()
            .map(|t| (t.id.as_deref(), &t.reason))
            .collect();
        assert_eq!(
            selected_ids,
            vec![
                (Some("beta::lib:beta::tests::tracks_a"), &Reason::New),
                (Some("beta::lib:beta::tests::new_unique"), &Reason::New),
            ]
        );
        assert_eq!(
            bc.skipped
                .iter()
                .map(|t| t.id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("alpha::lib:alpha::tests::tracks_a")]
        );
    }
}

#[test]
fn non_graph_dep_changes_select_only_dependent_tests_and_emit_typed_reasons() {
    let noop = func("core::noop", "core", "pub fn noop() {}");
    let const_v1 = dep(
        "core::LIMIT",
        TestDepKind::Const,
        "pub const LIMIT: u32 = 1;",
    );
    let const_v2 = dep(
        "core::LIMIT",
        TestDepKind::Const,
        "pub const LIMIT: u32 = 2;",
    );
    let const_other = dep(
        "core::OTHER",
        TestDepKind::Const,
        "pub const OTHER: u32 = 9;",
    );
    let type_v1 = dep(
        "core::Record",
        TestDepKind::Type,
        "#[derive(Serialize)] pub struct Record { pub name: String }",
    );
    let type_v2 = dep(
        "core::Record",
        TestDepKind::Type,
        "#[derive(Serialize)] pub struct Record { #[serde(rename = \"n\")] pub name: String }",
    );
    let helper_v1 = dep(
        "testkit::parse",
        TestDepKind::Helper,
        "pub fn parse(s: &str) -> usize { s.len() }",
    );
    let helper_v2 = dep(
        "testkit::parse",
        TestDepKind::Helper,
        "pub fn parse(s: &str) -> usize { s.trim().len() }",
    );

    let t_const_v1 = test_rec(
        Some("core::lib:core::tests::uses_limit"),
        "tests::uses_limit",
        "core",
        &[],
        vec![const_v1.clone()],
        None,
    );
    let t_const_v2 = test_rec(
        Some("core::lib:core::tests::uses_limit"),
        "tests::uses_limit",
        "core",
        &[],
        vec![const_v2.clone()],
        None,
    );
    let t_other = test_rec(
        Some("core::lib:core::tests::uses_other"),
        "tests::uses_other",
        "core",
        &[],
        vec![const_other.clone()],
        None,
    );
    let t_type_v1 = test_rec(
        Some("core::lib:core::tests::uses_record"),
        "tests::uses_record",
        "core",
        &[],
        vec![type_v1],
        None,
    );
    let t_type_v2 = test_rec(
        Some("core::lib:core::tests::uses_record"),
        "tests::uses_record",
        "core",
        &[],
        vec![type_v2],
        None,
    );
    let t_helper_v1 = test_rec(
        Some("core::lib:core::tests::uses_helper"),
        "tests::uses_helper",
        "core",
        &[],
        vec![helper_v1],
        None,
    );
    let t_helper_v2 = test_rec(
        Some("core::lib:core::tests::uses_helper"),
        "tests::uses_helper",
        "core",
        &[],
        vec![helper_v2],
        None,
    );
    // Test that merely switches to an unchanged dep in commit 1 must NOT be falsely selected.
    let t_switch_v1 = test_rec(
        Some("core::lib:core::tests::switches_to_other"),
        "tests::switches_to_other",
        "core",
        &["core::noop"],
        vec![],
        None,
    );
    let t_switch_v2 = test_rec(
        Some("core::lib:core::tests::switches_to_other"),
        "tests::switches_to_other",
        "core",
        &["core::noop"],
        vec![const_other],
        None,
    );

    let atlas = Atlas {
        schema: SCHEMA.into(),
        repo: Repo {
            name: "deps-demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        index: None,
        crates: vec![Crate {
            id: "core".into(),
            name: "core".into(),
        }],
        base: Base {
            commit: BaseCommit {
                sha: "1111111".into(),
                title: Some("base".into()),
                pr: None,
                merged_at: None,
            },
            functions: vec![noop],
            edges: vec![],
            commands: vec![Command {
                id: "cmd:noop".into(),
                group: "CLI".into(),
                verb: "CLI".into(),
                label: "noop".into(),
                root: "core::noop".into(),
                desc: None,
                reg: Some("crates/core/src/lib.rs:1".into()),
            }],
            tests: Some(vec![
                t_const_v1,
                t_other.clone(),
                t_type_v1,
                t_helper_v1,
                t_switch_v1,
            ]),
        },
        commits: Some(vec![Commit {
            sha: "2222222".into(),
            title: Some("update const, serde type, helper".into()),
            pr: None,
            merged_at: None,
            files: None,
            delta: Some(Delta {
                functions: None,
                edges: None,
                commands: None,
                tests: Some(TestDelta {
                    added: None,
                    modified: Some(vec![
                        t_const_v2.clone(),
                        t_type_v2.clone(),
                        t_helper_v2.clone(),
                        t_switch_v2.clone(),
                    ]),
                    removed: None,
                }),
            }),
        }]),
        tests: Some(vec![
            t_const_v2,
            t_other,
            t_type_v2,
            t_helper_v2,
            t_switch_v2,
        ]),
        couplings: None,
        policy: None,
        ui: None,
        statechart: None,
    };

    // Dep-only tests must validate without `test_entry_empty` warnings or errors.
    let val = validate(&serde_json::to_value(&atlas).unwrap());
    assert!(val.ok(), "{:?}", val.errors);
    assert!(
        val.warnings.iter().all(|w| w.code != "test_entry_empty"),
        "tests with non-empty deps should not warn test_entry_empty: {:?}",
        val.warnings
    );

    // Invalid TestDepKind in raw JSON is rejected by validation.
    let mut bad = serde_json::to_value(&atlas).unwrap();
    bad["tests"][0]["deps"][0]["kind"] = serde_json::json!("bogus");
    let bad_val = validate(&bad);
    assert!(
        bad_val
            .errors
            .iter()
            .any(|e| e.code == "field_type_invalid"),
        "{:?}",
        bad_val.errors
    );
    assert!(Atlas::from_value(bad).is_err());

    let engine = Engine::new(&atlas).expect("engine");
    let d = engine.diff(0, 1);
    assert!(
        d.impact.is_empty(),
        "non-graph test deps must not pollute product command impact"
    );
    let got: Vec<(&str, &Reason)> = d
        .tests
        .iter()
        .map(|t| (t.name.as_str(), &t.reason))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                "tests::uses_limit",
                &Reason::Dep {
                    id: "core::LIMIT".into(),
                    kind: TestDepKind::Const,
                }
            ),
            (
                "tests::uses_record",
                &Reason::Dep {
                    id: "core::Record".into(),
                    kind: TestDepKind::Type,
                }
            ),
            (
                "tests::uses_helper",
                &Reason::Dep {
                    id: "testkit::parse".into(),
                    kind: TestDepKind::Helper,
                }
            ),
        ]
    );
    let skipped: Vec<&str> = d.skipped.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        skipped,
        vec!["tests::uses_other", "tests::switches_to_other"]
    );

    // Verify golden JSON serialization of `Reason::Dep` and `id`.
    let j = golden::diff(&d);
    assert_eq!(
        j["tests"][1],
        serde_json::json!({
            "id": "core::lib:core::tests::uses_record",
            "name": "tests::uses_record",
            "reason": {
                "kind": "dep",
                "depKind": "type",
                "id": "core::Record",
            }
        })
    );
}
