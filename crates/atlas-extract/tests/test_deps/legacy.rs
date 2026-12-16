use super::fixture::commit_meta;
use atlas_common::history::{Step, extend, extend_with_tip_tests, last_snapshot};
use atlas_engine::{Engine, Reason};
use atlas_model::schema::{Atlas, Repo, Test, TestDep, TestDepKind};
use atlas_model::validate;
use pretty_assertions::assert_eq;

#[test]
fn legacy_upgrade_never_matches_by_name_alone_handles_ambiguity_and_preserves_older_revs() {
    let make_base = |tests: Vec<Test>, sha: &str| -> Atlas {
        let mut a = Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                name: "legacy-edge".into(),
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
            crates: vec![atlas_model::schema::Crate {
                id: "alpha".into(),
                name: "alpha".into(),
            }],
            base: atlas_model::schema::Base {
                test_coverage: None,
                commit: commit_meta(sha, sha),
                functions: vec![
                    atlas_model::schema::Function {
                        id: "alpha::f1".into(),
                        symbol: Some("rust-analyzer cargo alpha 0.1.0 f1().".into()),
                        krate: "alpha".into(),
                        name: "f1".into(),
                        file: "alpha/src/lib.rs".into(),
                        line: 1,
                        summary: None,
                        keywords: None,
                        doc: None,
                        hash: atlas_model::hash::body_hash("pub fn f1() {}"),
                        code: "pub fn f1() {}".into(),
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
                    },
                    atlas_model::schema::Function {
                        id: "alpha::f2".into(),
                        symbol: Some("rust-analyzer cargo alpha 0.1.0 f2().".into()),
                        krate: "alpha".into(),
                        name: "f2".into(),
                        file: "alpha/src/lib.rs".into(),
                        line: 2,
                        summary: None,
                        keywords: None,
                        doc: None,
                        hash: atlas_model::hash::body_hash("pub fn f2() {}"),
                        code: "pub fn f2() {}".into(),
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
                    },
                ],
                edges: vec![],
                commands: vec![atlas_model::schema::Command {
                    id: "cmd:f1".into(),
                    group: "CLI".into(),
                    verb: "CLI".into(),
                    label: "f1".into(),
                    root: "alpha::f1".into(),
                    desc: None,
                    reg: None,
                }],
                tests: None,
            },
            commits: Some(vec![atlas_model::schema::Commit {
                sha: "b000002".into(),
                title: Some("B".into()),
                pr: None,
                merged_at: None,
                files: Some(vec![]),
                delta: Some(atlas_model::schema::Delta {
                    test_coverage: None,
                    functions: None,
                    edges: None,
                    commands: None,
                    tests: None,
                }),
            }]),
            tests: Some(tests),
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        };
        a.base.commit.sha = "a000001".into();
        a
    };

    let t = |id: Option<&str>,
             name: &str,
             krate: Option<&str>,
             kind: &str,
             entry: &[&str],
             deps: Vec<TestDep>,
             since: Option<&str>|
     -> Test {
        Test {
            id: id.map(String::from),
            name: name.into(),
            krate: krate.map(String::from),
            kind: Some(kind.into()),
            framework: None,
            entry_ctx: None,
            entry: Some(entry.iter().map(|s| (*s).to_string()).collect()),
            deps: (!deps.is_empty()).then_some(deps),
            unresolved: None,
            input_files: None,
            since: since.map(String::from),
        }
    };

    // 1. Legacy test with `crate: None` must NEVER be matched by name alone.
    let legacy_no_crate = make_base(
        vec![t(None, "smoke", None, "단위", &["alpha::f1"], vec![], None)],
        "a000001",
    );
    let mut step_c = make_base(
        vec![t(
            Some("alpha::lib:alpha::smoke"),
            "smoke",
            Some("alpha"),
            "단위",
            &["alpha::f1"],
            vec![],
            None,
        )],
        "c000003",
    );
    step_c.commits = None;
    let prev = last_snapshot(&legacy_no_crate);
    let out = extend_with_tip_tests(
        legacy_no_crate,
        prev,
        step_c.tests.as_deref(),
        vec![Step {
            commit: commit_meta("c000003", "C"),
            files: vec![],
            atlas: step_c.clone(),
        }],
    );
    assert_eq!(out.base.tests.as_ref().unwrap()[0].id, None);

    // 2. Same-crate multi-target addition at C:
    //    At B only `lib:alpha::smoke` existed; at C `bin:alpha::smoke` is added.
    //    - With tip re-index at B: `lib` matches cleanly, only `bin` is NEW.
    //    - Without tip re-index: ambiguous (1 legacy vs 2 in C) -> conservatively not guessed.
    let legacy_one = make_base(
        vec![t(
            None,
            "smoke",
            Some("alpha"),
            "단위",
            &["alpha::f1"],
            vec![],
            None,
        )],
        "a000001",
    );
    let mut tip_b = vec![t(
        Some("alpha::lib:alpha::smoke"),
        "smoke",
        Some("alpha"),
        "단위",
        &["alpha::f1"],
        vec![TestDep {
            id: "alpha::LIMIT".into(),
            kind: TestDepKind::Const,
            hash: atlas_model::hash::body_hash("pub const LIMIT: u32 = 1;"),
        }],
        None,
    )];
    tip_b[0].input_files = Some(vec!["cases.txt".into()]);
    let mut step_c_two = make_base(
        vec![
            t(
                Some("alpha::lib:alpha::smoke"),
                "smoke",
                Some("alpha"),
                "단위",
                &["alpha::f1"],
                vec![TestDep {
                    id: "alpha::LIMIT".into(),
                    kind: TestDepKind::Const,
                    hash: atlas_model::hash::body_hash("pub const LIMIT: u32 = 2;"),
                }],
                None,
            ),
            t(
                Some("alpha::bin:alpha::smoke"),
                "smoke",
                Some("alpha"),
                "단위",
                &["alpha::f2"],
                vec![],
                None,
            ),
        ],
        "c000003",
    );
    step_c_two.commits = None;

    // 2a. With tip re-index: base (A) gets NO fabricated deps, A..B has 0 false selections,
    //     B..C detects `lib` via real observed const change (`LIMIT`) and `bin` as `New`!
    let with_tip = extend_with_tip_tests(
        legacy_one.clone(),
        last_snapshot(&legacy_one),
        Some(&tip_b),
        vec![Step {
            commit: commit_meta("c000003", "C adds bin smoke and updates LIMIT"),
            files: vec![],
            atlas: step_c_two.clone(),
        }],
    );
    assert!(validate(&serde_json::to_value(&with_tip).unwrap()).ok());
    assert_eq!(
        with_tip.base.tests.as_ref().unwrap()[0].id.as_deref(),
        Some("alpha::lib:alpha::smoke")
    );
    assert_eq!(
        with_tip.base.tests.as_ref().unwrap()[0].deps,
        None,
        "must not fabricate deps onto older base revision A"
    );
    let eng_tip = Engine::new(&with_tip).unwrap();
    assert!(
        with_tip.base.tests.as_ref().unwrap()[0]
            .input_files
            .is_none()
    );
    let at_tip = eng_tip.history().snapshot(1);
    assert_eq!(
        at_tip.tests.unwrap().values().next().unwrap().input_files,
        tip_b[0].input_files
    );
    assert!(
        eng_tip.diff(0, 1).tests.is_empty(),
        "A..B must not falsely select from observed tip B deps"
    );
    assert_eq!(
        eng_tip
            .diff(1, 2)
            .tests
            .iter()
            .map(|x| (x.id.as_deref(), &x.reason))
            .collect::<Vec<_>>(),
        vec![
            (
                Some("alpha::lib:alpha::smoke"),
                &Reason::Dep {
                    id: "alpha::LIMIT".into(),
                    kind: TestDepKind::Const,
                }
            ),
            (Some("alpha::bin:alpha::smoke"), &Reason::New),
        ]
    );

    // 2b. Without tip re-index: 1 legacy test vs 2 candidates in C is ambiguous -> not guessed.
    let without_tip = extend(
        legacy_one.clone(),
        last_snapshot(&legacy_one),
        vec![Step {
            commit: commit_meta("c000003", "C without tip"),
            files: vec![],
            atlas: step_c_two,
        }],
    );
    assert_eq!(without_tip.base.tests.as_ref().unwrap()[0].id, None);

    // 3. Two existing integration targets with the same name at B:
    //    - Distinct entries disambiguate 1-to-1 when tip-reindexed.
    //    - Identical entries remain ambiguous and are NOT guessed.
    let legacy_two_distinct = make_base(
        vec![
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f1"],
                vec![],
                None,
            ),
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f2"],
                vec![],
                Some("b000002"),
            ),
        ],
        "a000001",
    );
    let tip_two_distinct = vec![
        t(
            Some("alpha::test:one::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f1"],
            vec![],
            None,
        ),
        t(
            Some("alpha::test:two::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f2"],
            vec![],
            None,
        ),
    ];
    let mut step_c_same_two = make_base(tip_two_distinct.clone(), "c000003");
    step_c_same_two.commits = None;
    let resolved_two = extend_with_tip_tests(
        legacy_two_distinct.clone(),
        last_snapshot(&legacy_two_distinct),
        Some(&tip_two_distinct),
        vec![Step {
            commit: commit_meta("c000003", "C noop"),
            files: vec![],
            atlas: step_c_same_two,
        }],
    );
    let eng_two = Engine::new(&resolved_two).unwrap();
    // Neither existing test is falsely marked NEW in B..C, and `two` remains NEW in A..B.
    assert!(eng_two.diff(1, 2).tests.is_empty());
    assert_eq!(
        eng_two
            .diff(0, 1)
            .tests
            .iter()
            .map(|x| (x.id.as_deref(), &x.reason))
            .collect::<Vec<_>>(),
        vec![(Some("alpha::test:two::smoke"), &Reason::New)]
    );

    let legacy_two_ambig = make_base(
        vec![
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f1"],
                vec![],
                None,
            ),
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f1"],
                vec![],
                Some("b000002"),
            ),
        ],
        "a000001",
    );
    let tip_two_ambig = vec![
        t(
            Some("alpha::test:one::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f1"],
            vec![],
            None,
        ),
        t(
            Some("alpha::test:two::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f1"],
            vec![],
            None,
        ),
    ];
    let mut step_c_ambig = make_base(tip_two_ambig.clone(), "c000003");
    step_c_ambig.commits = None;
    let ambig_out = extend_with_tip_tests(
        legacy_two_ambig.clone(),
        last_snapshot(&legacy_two_ambig),
        Some(&tip_two_ambig),
        vec![Step {
            commit: commit_meta("c000003", "C ambig"),
            files: vec![],
            atlas: step_c_ambig,
        }],
    );
    assert!(
        ambig_out
            .base
            .tests
            .iter()
            .flatten()
            .all(|x| x.id.is_none()),
        "ambiguous legacy tests with identical crate/kind/name/entry must not be guessed"
    );
}
