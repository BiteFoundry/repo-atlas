use super::*;

use pretty_assertions::assert_eq;

#[test]
fn persisted_json_packed_binary_validate_and_older_atlas_compat() {
    let atlas = shared_pipeline_atlas();

    // JSON persistence & reload
    let json = serde_json::to_string(&atlas).expect("serialize");
    let reloaded = Atlas::from_json(&json).expect("reload");
    assert_eq!(reloaded.base.edges, atlas.base.edges);

    // Validator agrees with View::unreached and passes with 0 errors
    let val: serde_json::Value = serde_json::from_str(&json).expect("value");
    let report = validate(&val);
    assert!(report.ok(), "validate errors: {:?}", report.errors);
    let unreach_warn = report
        .warnings
        .iter()
        .find(|i| i.code == "fn_unreachable")
        .expect("fn_unreachable warning");
    assert!(
        unreach_warn.message.contains("5개"),
        "expected 5 unreachable functions, got: {}",
        unreach_warn.message
    );

    // Binary packed v4 round-trip preserves ctx rules and reachability
    let (blob, code) = packed::encode(&reloaded);
    let decoded = packed::decode_with_code(&blob, &code).expect("decode");
    assert_eq!(decoded.base.edges, reloaded.base.edges);
    let eng_orig = Engine::new(&reloaded).expect("orig engine");
    let eng_dec = Engine::new(&decoded).expect("dec engine");
    assert_eq!(
        eng_orig.view(0).unreached().nowhere,
        eng_dec.view(0).unreached().nowhere
    );
    assert_eq!(eng_orig.diff(0, 1).impact, eng_dec.diff(0, 1).impact);
    assert_eq!(eng_orig.diff(0, 1).tests, eng_dec.diff(0, 1).tests);

    // Older atlas JSON without `ctx` field loads, validates, and runs identically
    let legacy_json = r#"{
      "schema": "repo-atlas/1",
      "repo": { "name": "legacy" },
      "crates": [{ "id": "m", "name": "m" }],
      "base": {
        "commit": { "sha": "abc1234" },
        "commands": [{ "id": "bin:a", "group": "bin", "verb": "RUN", "label": "a", "root": "m::a" }],
        "functions": [
          { "id": "m::a", "crate": "m", "name": "a", "file": "src/main.rs", "line": 1, "code": "fn a() {}", "hash": "5915d7eb9e5621b9" },
          { "id": "m::b", "crate": "m", "name": "b", "file": "src/main.rs", "line": 5, "code": "fn b() {}", "hash": "cf40b43d02eef8e2" }
        ],
        "edges": [{ "from": "m::a", "to": "m::b", "kind": "call" }]
      }
    }"#;
    let legacy_val: serde_json::Value = serde_json::from_str(legacy_json).expect("legacy val");
    assert!(
        validate(&legacy_val).ok(),
        "{:?}",
        validate(&legacy_val).errors
    );
    let legacy = Atlas::from_json(legacy_json).expect("legacy json");
    assert!(legacy.base.edges[0].ctx.is_none());
    let l_eng = Engine::new(&legacy).expect("legacy engine");
    assert!(l_eng.view(0).path_to("bin:a", "m::b").is_some());
}

fn test_entry_with_ctx(name: &str, entry: &[&str], entry_ctx: &[(&str, &[&str])]) -> Test {
    Test {
        id: None,
        deps: None,
        name: name.into(),
        krate: Some("app".into()),
        kind: None,
        framework: None,
        entry: Some(entry.iter().map(|s| (*s).to_string()).collect()),
        entry_ctx: Some(
            entry_ctx
                .iter()
                .map(|(e, ctxs)| TestEntryCtx {
                    entry: (*e).to_string(),
                    ctx: ctxs.iter().map(|c| (*c).to_string()).collect(),
                })
                .collect(),
        ),
        unresolved: None,
        input_files: None,
        since: None,
    }
}

fn commit_modifying(sha: &str, fn_id: &str) -> Commit {
    let mut f = func(fn_id);
    f.code = format!("fn {}() {{ let _ = {}; }}", f.name, sha.len());
    f.hash = atlas_model::hash::body_hash(&f.code);
    Commit {
        sha: sha.into(),
        title: Some(format!("modify {fn_id}")),
        pr: None,
        merged_at: None,
        files: None,
        delta: Some(Delta {
            test_coverage: None,
            tests: None,
            functions: Some(FunctionDelta {
                added: None,
                modified: Some(vec![f]),
                removed: None,
            }),
            edges: None,
            commands: None,
        }),
    }
}

#[test]
fn test_entry_ctx_separates_shared_entry_handles_unmaterialized_cli_guard_and_roundtrips() {
    let functions = vec![
        // Generic driver entry shared by multiple tests with distinct per-test contexts.
        func("app::driver_step"),
        func("app::dispatch"),
        func("app::ImplA::run"),
        func("app::ImplB::run"),
        // CLI main entry with an early-exit `--version` context (`c_ver`, unmaterialized on
        // outgoing guarded edges) and a fallthrough context (`c_run`).
        func("app::cli_main"),
        func("app::parse_flags"),
        func("app::show_help"),
        func("app::run_app"),
    ];
    let edges = vec![
        edge(
            "app::driver_step",
            "app::dispatch",
            EdgeKind::Call,
            Some(vec![
                rule(Some("c0"), Some("c0")),
                rule(Some("c1"), Some("c1")),
            ]),
        ),
        edge(
            "app::dispatch",
            "app::ImplA::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c0"), None)]),
        ),
        edge(
            "app::dispatch",
            "app::ImplB::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c1"), None)]),
        ),
        // Pre-guard unconditional call.
        edge("app::cli_main", "app::parse_flags", EdgeKind::Call, None),
        // Guarded help call (reachable from `c_help` and unconstrained `None`).
        edge(
            "app::cli_main",
            "app::show_help",
            EdgeKind::Call,
            Some(vec![rule(Some("c_help"), None)]),
        ),
        // Post-guard app call (reachable from `c_run` and unconstrained `None`, NOT `c_ver` or `c_help`).
        edge(
            "app::cli_main",
            "app::run_app",
            EdgeKind::Call,
            Some(vec![rule(Some("c_run"), None)]),
        ),
    ];
    let commands = vec![cmd("bin:cli", "app::cli_main")];
    let tests = vec![
        test_entry_with_ctx(
            "test_impl_a",
            &["app::driver_step"],
            &[("app::driver_step", &["c0"])],
        ),
        test_entry_with_ctx(
            "test_impl_b",
            &["app::driver_step"],
            &[("app::driver_step", &["c1"])],
        ),
        test_entry_with_ctx(
            "test_dual",
            &["app::driver_step"],
            &[("app::driver_step", &["c0", "c1"])],
        ),
        test_entry("test_unconstrained_driver", &["app::driver_step"]),
        // `c_ver` never appears in any EdgeContext::from/to (blocked on every guarded edge).
        test_entry_with_ctx(
            "test_cli_version",
            &["app::cli_main"],
            &[("app::cli_main", &["c_ver"])],
        ),
        test_entry_with_ctx(
            "test_cli_help",
            &["app::cli_main"],
            &[("app::cli_main", &["c_help"])],
        ),
        test_entry("test_cli_unknown_args", &["app::cli_main"]),
    ];
    let commits = vec![
        commit_modifying("0000002", "app::ImplA::run"),
        commit_modifying("0000003", "app::ImplB::run"),
        commit_modifying("0000004", "app::dispatch"),
        commit_modifying("0000005", "app::run_app"),
        commit_modifying("0000006", "app::parse_flags"),
        commit_modifying("0000007", "app::show_help"),
        commit_modifying("0000008", "app::cli_main"),
    ];
    let atlas = base_atlas(functions, edges, commands, tests, commits);

    // JSON persistence, validation, and packed v4 round-trip preserve `Test.entry_ctx`.
    let json = serde_json::to_string(&atlas).expect("serialize");
    let val: serde_json::Value = serde_json::from_str(&json).expect("value");
    let rep = validate(&val);
    assert!(rep.ok(), "validate errors: {:?}", rep.errors);
    let reloaded = Atlas::from_json(&json).expect("reload");
    let (blob, code) = packed::encode(&reloaded);
    let decoded = packed::decode_with_code(&blob, &code).expect("decode");
    assert_eq!(decoded.tests, reloaded.tests);

    let engine = Engine::new(&decoded).expect("engine");
    let selected = |from: usize, to: usize| -> Vec<String> {
        let mut names: Vec<String> = engine
            .diff(from, to)
            .tests
            .into_iter()
            .map(|t| t.name)
            .collect();
        names.sort();
        names
    };

    // 0 -> 1: ImplA::run -> test_impl_a + test_dual + unconstrained (NOT test_impl_b).
    assert_eq!(
        selected(0, 1),
        vec!["test_dual", "test_impl_a", "test_unconstrained_driver"]
    );
    // 1 -> 2: ImplB::run -> test_impl_b + test_dual + unconstrained (NOT test_impl_a).
    assert_eq!(
        selected(1, 2),
        vec!["test_dual", "test_impl_b", "test_unconstrained_driver"]
    );
    // 2 -> 3: shared dispatch -> all 4 driver tests.
    assert_eq!(
        selected(2, 3),
        vec![
            "test_dual",
            "test_impl_a",
            "test_impl_b",
            "test_unconstrained_driver"
        ]
    );
    // 3 -> 4: post-guard run_app -> bin:cli impacted, ONLY unknown-args test selected;
    //         version and help early-exit tests skipped.
    let d_run = engine.diff(3, 4);
    assert_eq!(d_run.impact.len(), 1);
    assert_eq!(d_run.impact[0].command, "bin:cli");
    assert_eq!(selected(3, 4), vec!["test_cli_unknown_args"]);
    // 4 -> 5: pre-guard parse_flags -> all 3 CLI tests (including unmaterialized `c_ver`!).
    assert_eq!(
        selected(4, 5),
        vec!["test_cli_help", "test_cli_unknown_args", "test_cli_version"]
    );
    // 5 -> 6: show_help -> help + unknown-args (NOT version).
    assert_eq!(
        selected(5, 6),
        vec!["test_cli_help", "test_cli_unknown_args"]
    );
    // 6 -> 7: cli_main itself (0-hop) -> all 3 CLI tests (including unmaterialized `c_ver`!).
    assert_eq!(
        selected(6, 7),
        vec!["test_cli_help", "test_cli_unknown_args", "test_cli_version"]
    );
}

fn entry_context_atlas() -> Atlas {
    let functions = vec![
        func("app::driver_step"),
        func("app::dispatch"),
        func("app::ImplA::run"),
        func("app::ImplB::run"),
        func("app::cli_main"),
        func("app::parse_flags"),
        func("app::run_app"),
    ];
    let edges = vec![
        edge(
            "app::driver_step",
            "app::dispatch",
            EdgeKind::Call,
            Some(vec![
                rule(Some("c0"), Some("c0")),
                rule(Some("c1"), Some("c1")),
            ]),
        ),
        edge(
            "app::dispatch",
            "app::ImplA::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c0"), None)]),
        ),
        edge(
            "app::dispatch",
            "app::ImplB::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c1"), None)]),
        ),
        // an edge target that is not a function of the atlas
        edge("app::dispatch", "ext::log", EdgeKind::Call, None),
        edge("app::cli_main", "app::parse_flags", EdgeKind::Call, None),
        edge(
            "app::cli_main",
            "app::run_app",
            EdgeKind::Call,
            Some(vec![rule(Some("c_run"), None)]),
        ),
    ];
    let tests = vec![
        test_entry_with_ctx(
            "test_impl_a",
            &["app::driver_step"],
            &[("app::driver_step", &["c0"])],
        ),
        test_entry_with_ctx(
            "test_impl_b",
            &["app::driver_step"],
            &[("app::driver_step", &["c1"])],
        ),
        test_entry("test_plain_driver", &["app::driver_step"]),
        // `c_ver` is on no edge rule, so `(cli_main, c_ver)` is not a materialized state
        test_entry_with_ctx(
            "test_cli_version",
            &["app::cli_main"],
            &[("app::cli_main", &["c_ver"])],
        ),
        test_entry("test_cli_plain", &["app::cli_main"]),
    ];
    base_atlas(functions, edges, Vec::new(), tests, Vec::new())
}

#[test]
fn tests_for_follows_entry_contexts_and_ignores_non_function_targets() {
    let atlas = entry_context_atlas();
    let engine = Engine::new(&atlas).expect("engine");
    let view = engine.view(0);
    let found = |target: &str| -> Vec<(String, Option<usize>)> {
        atlas_engine::tests_for(&atlas, &view, &[target], None)
            .tests
            .into_iter()
            .map(|t| (t.name, t.distance))
            .collect()
    };
    let names = |list: &[(&str, usize)]| -> Vec<(String, Option<usize>)> {
        list.iter()
            .map(|&(n, d)| (n.to_string(), Some(d)))
            .collect()
    };

    // two tests share `driver_step`; each reaches only the impl of its own context
    assert_eq!(
        found("app::ImplA::run"),
        names(&[("test_impl_a", 2), ("test_plain_driver", 2)])
    );
    assert_eq!(
        found("app::ImplB::run"),
        names(&[("test_impl_b", 2), ("test_plain_driver", 2)])
    );
    assert_eq!(
        found("app::dispatch"),
        names(&[
            ("test_impl_a", 1),
            ("test_impl_b", 1),
            ("test_plain_driver", 1)
        ])
    );
    // the unmaterialized `c_ver` passes the unguarded edge and is blocked on the guarded one
    assert_eq!(
        found("app::parse_flags"),
        names(&[("test_cli_plain", 1), ("test_cli_version", 1)])
    );
    assert_eq!(found("app::run_app"), names(&[("test_cli_plain", 1)]));
    assert_eq!(
        found("app::cli_main"),
        names(&[("test_cli_plain", 0), ("test_cli_version", 0)])
    );
    assert_eq!(found("ext::log"), Vec::new());
}

fn check_counts(atlas: &Atlas, view: &View<'_>) {
    let graph = &view.graph;
    let nodes = (0..graph.len() as Node).collect::<Vec<_>>();
    let any = atlas_engine::functions_reached_by_any_test(atlas, view);
    let tests = atlas_engine::static_test_counts_batch(atlas, view, &nodes);
    let commands = view.command_counts_batch(&nodes);
    for (i, &node) in nodes.iter().enumerate() {
        let id = graph.id(node);
        let expected = atlas_engine::tests_for(atlas, view, &[id], None).static_count;
        assert_eq!(any[i], expected > 0, "prepass: {id}");
        assert_eq!(tests[i], expected, "forward: {id}");
        assert_eq!(
            atlas_engine::static_test_count_for(atlas, view, id),
            expected,
            "reverse: {id}"
        );
        let kin = view.kinship(id).len();
        assert_eq!(commands[i], kin, "command batch: {id}");
        assert_eq!(view.command_count_for(id), kin, "command reverse: {id}");
    }
    let reach = atlas_engine::StaticTestReach::new(atlas, view);
    for k in [0, 1, nodes.len()] {
        let mut passes = 0;
        let actual = reach
            .counts_while(&nodes[..k], || {
                passes += 1;
                true
            })
            .unwrap();
        assert_eq!(actual, tests[..k]);
        assert_eq!(passes, k.min(atlas.tests.as_ref().map_or(0, Vec::len)));
        let mut passes = 0;
        let actual = view
            .command_counts_while(&nodes[..k], || {
                passes += 1;
                true
            })
            .unwrap();
        assert_eq!(actual, commands[..k]);
        let roots: HashSet<_> = view
            .snapshot
            .commands
            .iter()
            .filter_map(|c| graph.node(&c.root))
            .collect();
        assert_eq!(passes, k.min(roots.len()));
    }
}

#[test]
fn e01_1_all_nodes_match_static_tests_for_with_and_without_other_entries() {
    let mut atlas = entry_context_atlas();
    for (parse, run) in [(2, 1), (1, 0)] {
        if parse == 1 {
            atlas
                .tests
                .as_mut()
                .unwrap()
                .retain(|t| t.name == "test_cli_version");
        }
        let view = Engine::new(&atlas).unwrap().view(0);
        check_counts(&atlas, &view);
        let count = |id| atlas_engine::static_test_count_for(&atlas, &view, id);
        assert_eq!(count("app::parse_flags"), parse);
        assert_eq!(count("app::run_app"), run);
        assert_eq!(count("absent"), 0);
    }
}

#[test]
fn e01_2_shared_chain_diamond_cycle_and_context_fanout() {
    let mut functions: Vec<_> = [
        "entry", "choose", "left", "right", "join", "blocked", "leaf",
    ]
    .into_iter()
    .map(func)
    .collect();
    let mut outputs: Vec<_> = (0..40)
        .map(|i| rule(None, Some(&format!("ctx{i}"))))
        .collect();
    outputs.push(outputs[0].clone());
    let mut edges = vec![
        edge("entry", "choose", EdgeKind::Call, Some(outputs)),
        edge(
            "entry",
            "blocked",
            EdgeKind::Call,
            Some(vec![rule(Some("blocked_ctx"), None)]),
        ),
        edge(
            "choose",
            "left",
            EdgeKind::Call,
            Some(vec![rule(Some("ctx0"), None)]),
        ),
        edge(
            "choose",
            "right",
            EdgeKind::Call,
            Some(vec![rule(Some("ctx39"), None)]),
        ),
        edge("left", "join", EdgeKind::Call, None),
        edge("right", "join", EdgeKind::Call, None),
        edge("join", "left", EdgeKind::Call, None),
    ];
    for i in 0..128 {
        let next = format!("chain{i}");
        let prev = if i == 0 {
            "join".into()
        } else {
            format!("chain{}", i - 1)
        };
        functions.push(func(&next));
        edges.push(edge(&prev, &next, EdgeKind::Call, None));
    }
    let commands = (0..256).map(|i| cmd(&format!("cmd{i}"), "entry")).collect();
    let mut tests: Vec<_> = (0..48)
        .map(|i| {
            test_entry_with_ctx(
                &format!("shared{i}"),
                &["entry"],
                &[
                    ("entry", &["shared", "shared"]),
                    ("entry", &["blocked_ctx"]),
                ],
            )
        })
        .collect();
    tests.push(test_entry_with_ctx(
        "multi",
        &["left", "right", "entry", "missing"],
        &[("entry", &["shared"]), ("left", &["plain"]), ("right", &[])],
    ));
    tests.push(test_entry_with_ctx(
        "zero",
        &["leaf"],
        &[("leaf", &["a", "b", "c"])],
    ));
    tests.push(test_entry_with_ctx(
        "first_empty",
        &["entry"],
        &[("entry", &[]), ("entry", &["shared"])],
    ));
    let atlas = base_atlas(functions, edges, commands, tests, vec![]);
    let view = Engine::new(&atlas).unwrap().view(0);
    check_counts(&atlas, &view);
    let count = |id| atlas_engine::static_test_count_for(&atlas, &view, id);
    assert_eq!(count("chain127"), 50);
    assert_eq!(count("blocked"), 1);
    assert_eq!(count("leaf"), 1);
    assert_eq!(view.command_count_for("join"), 256);
    let reach = atlas_engine::StaticTestReach::new(&atlas, &view);
    let nodes: Vec<_> = view.graph.functions().collect();
    for targets in [&nodes[..2], &nodes] {
        let mut started = false;
        assert_eq!(
            reach.counts_while(targets, || !std::mem::replace(&mut started, true)),
            None
        );
    }
    assert_eq!(view.command_counts_while(&nodes, || false), None);
}

#[test]
fn e01_2_zero_outgoing_contexts_and_hidden_edges() {
    let mut atlas = entry_context_atlas();
    atlas.tests = Some(vec![test_entry_with_ctx(
        "leaf",
        &["app::run_app"],
        &[("app::run_app", &["missing", "other", "third"])],
    )]);
    let view = Engine::new(&atlas).unwrap().view(0);
    check_counts(&atlas, &view);
    assert_eq!(
        atlas_engine::static_test_count_for(&atlas, &view, "app::run_app"),
        1
    );

    let mut atlas = entry_context_atlas();
    atlas.base.commands = vec![
        cmd("cli", "app::cli_main"),
        cmd("driver", "app::driver_step"),
    ];
    let snapshot = Engine::new(&atlas).unwrap().view(0).snapshot;
    let hidden = View::with_hidden(snapshot, |e| {
        matches!(e.to.as_str(), "app::parse_flags" | "app::ImplA::run")
    });
    check_counts(&atlas, &hidden);
}
