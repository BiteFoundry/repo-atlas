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
        end_line: None,
        unresolved_calls: None,
        indirect_calls: None,
        unindexed_calls: None,
        external_calls: None,
        meta: None,
        partial: None,
        sem_hash: None,
        sem_lines: None,
        dep_hash: None,
        signature: None,
        metrics: None,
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
        unresolved: None,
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
            library: None,
        },
        index: None,
        snapshot: None,
        compile_config: None,
        surfaces: None,
        refs: None,
        file_hashes: None,
        no_code: None,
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
            test_coverage: None,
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
                    test_coverage: None,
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
                    test_coverage: None,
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
            library: None,
        },
        index: None,
        snapshot: None,
        compile_config: None,
        surfaces: None,
        refs: None,
        file_hashes: None,
        no_code: None,
        crates: vec![Crate {
            id: "core".into(),
            name: "core".into(),
        }],
        base: Base {
            test_coverage: None,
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
                test_coverage: None,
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

fn covered_diff_atlas(path: &str) -> Atlas {
    Atlas::from_value(serde_json::json!({
        "schema": SCHEMA,
        "repo": {"name": "coverage"},
        "crates": [{"id": "alpha", "name": "alpha"}],
        "base": {
            "commit": {"sha": "aaaa111"},
            "functions": [func("alpha::a", "alpha", "fn a() { old(); }")],
            "edges": [], "commands": [],
            "testCoverage": [
                {"name": "alpha", "dir": "crates/alpha", "deps": []},
                {"name": "beta", "dir": "crates/beta", "deps": ["alpha"]},
                {"name": "gamma", "dir": "crates/gamma", "deps": []}
            ],
            "tests": [
                {"id": "alpha::test:suite::reader", "name": "reader", "crate": "alpha",
                 "inputFiles": ["crates/alpha/fixture.txt"], "entry": ["alpha::a"], "deps": [
                    dep("alpha::HELPER", TestDepKind::Helper, "fn helper() {}")]},
                {"id": "alpha::test:suite::peer", "name": "peer", "crate": "alpha",
                 "inputFiles": [], "entry": [], "deps": []},
                {"id": "alpha::test:separate::unrelated", "name": "unrelated", "crate": "alpha",
                 "inputFiles": [], "entry": [], "deps": []},
                {"id": "beta::lib:beta::downstream", "name": "downstream", "crate": "beta",
                 "inputFiles": [], "entry": [], "deps": []},
                {"id": "gamma::lib:gamma::outside", "name": "outside", "crate": "gamma",
                 "inputFiles": [], "entry": [], "deps": []}
            ]
        },
        "commits": [{
            "sha": "bbbb222",
            "files": [{"path": path, "add": 0, "del": 1}],
            "delta": {"functions": (path == "crates/alpha/src/lib.rs").then(||
                serde_json::json!({"modified": [func("alpha::a", "alpha", "fn a() { new(); }")]}))}
        }]
    }))
    .unwrap()
}

#[test]
fn test_selection_is_monotonic_when_evidence_is_removed() {
    use std::collections::BTreeSet;
    let selected = |atlas: &Atlas| {
        Engine::new(atlas)
            .unwrap()
            .diff(0, 1)
            .tests
            .into_iter()
            .map(|t| t.name)
            .collect::<BTreeSet<_>>()
    };
    let change_test = |atlas: &mut Atlas, test: Test| {
        atlas.commits.as_mut().unwrap()[0]
            .delta
            .as_mut()
            .unwrap()
            .tests = Some(TestDelta {
            added: None,
            modified: Some(vec![test]),
            removed: None,
        });
    };
    let input_case = covered_diff_atlas("crates/alpha/fixture.txt");
    let entry_case = covered_diff_atlas("crates/alpha/src/lib.rs");
    let mut dep_case = covered_diff_atlas("crates/alpha/src/lib.rs");
    dep_case.commits.as_mut().unwrap()[0]
        .delta
        .as_mut()
        .unwrap()
        .functions = None;
    let mut head = dep_case.base.tests.as_ref().unwrap()[0].clone();
    head.deps.as_mut().unwrap()[0].hash = atlas_model::hash::body_hash("fn helper() { newer() }");
    change_test(&mut dep_case, head.clone());

    let missing_inputs: fn(&mut Test) = |t| t.input_files = None;
    for (mut atlas, head, erase) in [
        (input_case.clone(), None, missing_inputs),
        (entry_case, None, |t: &mut Test| t.entry = None),
        (dep_case, Some(head), |t: &mut Test| t.deps = None),
        (input_case.clone(), None, |t: &mut Test| {
            t.unresolved = Some(vec!["dynamic include path".into()]);
        }),
    ] {
        let initial = selected(&atlas);
        assert_eq!(initial, BTreeSet::from(["reader".into()]));
        let mut head = head.unwrap_or_else(|| atlas.base.tests.as_ref().unwrap()[0].clone());
        erase(&mut head);
        change_test(&mut atlas, head);
        let engine = Engine::new(&atlas).unwrap();
        let diff = engine.diff(0, 1);
        assert!(initial.is_subset(&selected(&atlas)));
        assert_eq!(
            selected(&atlas),
            BTreeSet::from(["reader".into(), "peer".into()])
        );
        assert!(
            diff.nextest()
                .contains("(package(=alpha) & kind(test) & binary(=suite))")
        );
        assert_eq!(engine.verdicts()[1], Some(diff.verdict));
    }

    // The actual removal of an input can leave a complete (empty) list on the head test.
    let mut atlas = input_case.clone();
    let mut head = atlas.base.tests.as_ref().unwrap()[0].clone();
    head.input_files = Some(vec![]);
    change_test(&mut atlas, head);
    let diff = Engine::new(&atlas).unwrap().diff(0, 1);
    assert_eq!(diff.tests.len(), 1);
    assert_eq!(
        diff.tests[0].reason,
        Reason::InputFile {
            path: "crates/alpha/fixture.txt".into()
        }
    );

    // Less identity evidence escalates the same gap from a binary to its package and the workspace.
    let mut atlas = input_case;
    atlas.base.tests.as_mut().unwrap()[0].unresolved = Some(vec!["dynamic input".into()]);
    let binary = selected(&atlas);
    atlas.base.tests.as_mut().unwrap()[0].id = None;
    let package = selected(&atlas);
    assert!(binary.is_subset(&package));
    assert!(package.contains("downstream") && !package.contains("outside"));
    atlas.base.tests.as_mut().unwrap()[0].krate = None;
    let full = selected(&atlas);
    assert!(package.is_subset(&full) && full.contains("outside"));
}

#[test]
fn unowned_files_widen_commands_to_packages_and_then_the_workspace() {
    let mut atlas = covered_diff_atlas("crates/alpha/unowned.txt");
    let engine = Engine::new(&atlas).unwrap();
    let diff = engine.diff(0, 1);
    assert_eq!(diff.verdict, atlas_engine::Verdict::Widen);
    assert!(diff.nextest().contains("rdeps(alpha)"));
    assert!(diff.tests.iter().any(|t| t.name == "downstream"));
    assert_eq!(
        diff.skipped
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["outside"]
    );
    assert_eq!(
        golden::diff(&diff)["rules"][4]["evidence"]["packages"],
        serde_json::json!(["alpha"])
    );

    atlas.repo.lang = Some("cpp".into());
    let diff = Engine::new(&atlas).unwrap().diff(0, 1);
    assert!(diff.skipped.is_empty());
    assert_eq!(diff.ctest(), "ctest --output-on-failure");

    // CTest widens the known binary by enumerating its registered tests.
    let mut atlas = covered_diff_atlas("crates/alpha/fixture.txt");
    atlas.repo.lang = Some("cpp".into());
    atlas.base.tests.as_mut().unwrap()[0].unresolved = Some(vec!["opaque input".into()]);
    let diff = Engine::new(&atlas).unwrap().diff(0, 1);
    assert_eq!(
        diff.ctest(),
        "ctest --output-on-failure \\\n  -R '^(reader|peer|unrelated)$'"
    );
    assert_eq!(diff.skipped.len(), 2);

    let atlas = covered_diff_atlas("shared/unowned.txt");
    let diff = Engine::new(&atlas).unwrap().diff(0, 1);
    assert_eq!(diff.verdict, atlas_engine::Verdict::Full);
    assert!(diff.skipped.is_empty());
    assert_eq!(diff.nextest(), "cargo nextest run --workspace");
}
