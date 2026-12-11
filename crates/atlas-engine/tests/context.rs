//! Context-sensitive reachability, scene, diff, validation, binary packing, and backward
//! compatibility tests for `Edge.ctx`.

use atlas_engine::{Engine, Graph, Item, Node, NowhereReach, View};
use atlas_model::packed;
use atlas_model::schema::{
    Atlas, Base, BaseCommit, Command, Commit, Confidence, Crate, Delta, Edge, EdgeContext,
    EdgeKind, Function, FunctionDelta, Repo, Test, TestEntryCtx,
};
use atlas_model::{History, SCHEMA, validate};
use pretty_assertions::assert_eq;
use std::collections::HashSet;

fn func(id: &str) -> Function {
    let code = format!("fn {}() {{}}", id.rsplit("::").next().unwrap_or(id));
    Function {
        id: id.into(),
        symbol: None,
        krate: "app".into(),
        name: id.rsplit("::").next().unwrap_or(id).into(),
        file: "src/lib.rs".into(),
        line: 1,
        summary: Some(format!("fn {id}")),
        keywords: None,
        doc: None,
        hash: atlas_model::hash::body_hash(&code),
        code,
        hub: None,
        note: None,
        lib_trait: None,
        end_line: None,
        unresolved_calls: None,
        indirect_calls: None,
        meta: None,
        partial: None,
        sem_hash: None,
        sem_lines: None,
        dep_hash: None,
        signature: None,
        metrics: None,
    }
}

fn edge(from: &str, to: &str, kind: EdgeKind, ctx: Option<Vec<EdgeContext>>) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        cond: None,
        via: None,
        conf: (kind == EdgeKind::Dyn || kind == EdgeKind::Chan).then_some(Confidence::Inferred),
        ctx,
        sites: None,
        candidates: None,
    }
}

fn rule(from: Option<&str>, to: Option<&str>) -> EdgeContext {
    EdgeContext {
        from: from.map(str::to_string),
        to: to.map(str::to_string),
    }
}

fn cmd(id: &str, root: &str) -> Command {
    Command {
        id: id.into(),
        group: "bin".into(),
        verb: "RUN".into(),
        label: id.into(),
        root: root.into(),
        desc: None,
        reg: None,
    }
}

fn test_entry(name: &str, entry: &[&str]) -> Test {
    Test {
        id: None,
        name: name.into(),
        krate: Some("app".into()),
        kind: None,
        framework: None,
        entry: Some(entry.iter().map(|s| (*s).to_string()).collect()),
        deps: None,
        entry_ctx: None,
        unresolved: None,
        input_files: None,
        since: None,
    }
}

fn base_atlas(
    functions: Vec<Function>,
    edges: Vec<Edge>,
    commands: Vec<Command>,
    tests: Vec<Test>,
    commits: Vec<Commit>,
) -> Atlas {
    Atlas {
        schema: SCHEMA.into(),
        repo: Repo {
            name: "ctx-demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        index: None,
        snapshot: None,
        compile_config: None,
        surfaces: None,
        refs: None,
        no_code: None,
        crates: vec![Crate {
            id: "app".into(),
            name: "app".into(),
        }],
        base: Base {
            test_coverage: None,
            commit: BaseCommit {
                sha: "0000001".into(),
                title: Some("init".into()),
                pr: None,
                merged_at: None,
            },
            functions,
            edges,
            commands,
            tests: None,
        },
        commits: (!commits.is_empty()).then_some(commits),
        tests: (!tests.is_empty()).then_some(tests),
        couplings: None,
        policy: None,
        ui: None,
        statechart: None,
    }
}

/// Shared `dispatch -> nested` with product (`c0`), driver (`c1`), and unconstrained (`None`)
/// callers, plus two commits modifying a driver-only impl vs a product impl.
fn shared_pipeline_atlas() -> Atlas {
    let functions = vec![
        func("app::prod_main"),
        func("app::driver_entry"),
        func("app::open_entry"),
        func("app::dispatch"),
        func("app::nested"),
        func("app::BgImpl::run"),
        func("app::InlineImpl::run"),
        func("app::Runner::run_io"),
        func("app::prod_recv"),
        func("app::driver_recv"),
    ];
    let edges = vec![
        edge(
            "app::prod_main",
            "app::dispatch",
            EdgeKind::Spawn,
            Some(vec![rule(None, Some("c0"))]),
        ),
        edge(
            "app::driver_entry",
            "app::dispatch",
            EdgeKind::Call,
            Some(vec![rule(None, Some("c1"))]),
        ),
        edge("app::open_entry", "app::dispatch", EdgeKind::Call, None),
        edge(
            "app::dispatch",
            "app::nested",
            EdgeKind::Call,
            Some(vec![
                rule(Some("c0"), Some("c0")),
                rule(Some("c1"), Some("c1")),
            ]),
        ),
        edge(
            "app::nested",
            "app::BgImpl::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c0"), None)]),
        ),
        edge(
            "app::nested",
            "app::InlineImpl::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c1"), None)]),
        ),
        edge(
            "app::nested",
            "app::Runner::run_io",
            EdgeKind::Call,
            Some(vec![rule(Some("c1"), None)]),
        ),
        edge(
            "app::nested",
            "app::prod_recv",
            EdgeKind::Chan,
            Some(vec![rule(Some("c0"), None)]),
        ),
        edge(
            "app::nested",
            "app::driver_recv",
            EdgeKind::Chan,
            Some(vec![rule(Some("c1"), None)]),
        ),
    ];
    let commands = vec![cmd("bin:prod", "app::prod_main")];
    let tests = vec![
        test_entry("test_prod_flow", &["app::prod_main"]),
        test_entry("test_driver_flow", &["app::driver_entry"]),
        test_entry("test_open_flow", &["app::open_entry"]),
    ];
    let mut mod_inline = func("app::InlineImpl::run");
    mod_inline.code = "fn run() { record(); }".into();
    mod_inline.hash = atlas_model::hash::body_hash(&mod_inline.code);
    let mut mod_bg = func("app::BgImpl::run");
    mod_bg.code = "fn run() { record(); }".into();
    mod_bg.hash = atlas_model::hash::body_hash(&mod_bg.code);
    let commits = vec![
        Commit {
            sha: "0000002".into(),
            title: Some("change driver-only impl".into()),
            pr: None,
            merged_at: None,
            files: None,
            delta: Some(Delta {
                test_coverage: None,
                functions: Some(FunctionDelta {
                    added: None,
                    modified: Some(vec![mod_inline]),
                    removed: None,
                }),
                edges: None,
                commands: None,
                tests: None,
            }),
        },
        Commit {
            sha: "0000003".into(),
            title: Some("change prod impl".into()),
            pr: None,
            merged_at: None,
            files: None,
            delta: Some(Delta {
                test_coverage: None,
                functions: Some(FunctionDelta {
                    added: None,
                    modified: Some(vec![mod_bg]),
                    removed: None,
                }),
                edges: None,
                commands: None,
                tests: None,
            }),
        },
    ];
    base_atlas(functions, edges, commands, tests, commits)
}

#[test]
fn graph_methods_agree_with_forward_bfs_under_contexts() {
    let atlas = shared_pipeline_atlas();
    let h = History::new(&atlas);
    let snap = h.snapshot(0);
    for g in [
        Graph::new(&snap),
        Graph::with_hidden(&snap, |e| e.kind == EdgeKind::Chan),
    ] {
        let all: Vec<Node> = g.functions().collect();
        for step in [1usize, 2, 3] {
            let targets: Vec<Node> = all.iter().rev().step_by(step).copied().collect();
            let near = g.nearest(&targets);
            let toward = g.toward(&targets);
            let reaching: Vec<Vec<bool>> = targets.iter().map(|&t| g.reaches(t)).collect();
            for &u in &all {
                let r = g.bfs(u);
                let mut want_near: Option<(u32, u32)> = None;
                let mut want_toward: Option<(u32, u32, usize)> = None;
                for (i, &t) in targets.iter().enumerate() {
                    if let Some(st) = r.get(t) {
                        if want_near.is_none_or(|(d, _)| st.d - 1 < d) {
                            want_near = Some((st.d - 1, i as u32));
                        }
                        if want_toward.is_none_or(|(d, ind, _)| (st.d - 1, st.ind) < (d, ind)) {
                            want_toward = Some((st.d - 1, st.ind, i));
                        }
                    }
                    assert_eq!(
                        reaching[i][u as usize],
                        r.has(t),
                        "reaches mismatch {} -> {}",
                        g.id(u),
                        g.id(t)
                    );
                }
                let got_near = (near.hops[u as usize] != u32::MAX)
                    .then(|| (near.hops[u as usize], near.first[u as usize]));
                assert_eq!(got_near, want_near, "nearest mismatch for {}", g.id(u));

                let got_toward = (toward.hops[u as usize] != u32::MAX).then(|| {
                    (
                        toward.hops[u as usize],
                        toward.ind[u as usize],
                        toward.first[u as usize] as usize,
                    )
                });
                assert_eq!(got_toward, want_toward, "toward mismatch for {}", g.id(u));

                if let Some((_, _, idx)) = want_toward {
                    let (wn, we) = g.walk(u, &toward).expect("walk must succeed");
                    let (bn, be) = r.chain(targets[idx]);
                    assert_eq!(wn, bn, "walk nodes mismatch from {}", g.id(u));
                    assert!(we.iter().zip(&be).all(|(a, b)| std::ptr::eq(*a, *b)));
                }
            }
        }

        let starts: Vec<Option<Node>> = all.iter().copied().map(Some).collect();
        let counts = g.reach_counts(&starts);
        for (i, &u) in all.iter().enumerate() {
            let r = g.bfs(u);
            let want_count = r.order().len() as u32;
            let want_depth = r
                .order()
                .iter()
                .map(|&m| r.get(m).expect("reached").d)
                .max()
                .unwrap_or(0);
            assert_eq!(
                counts[i],
                (want_count, want_depth),
                "reach_counts {}",
                g.id(u)
            );
        }
    }
}

#[test]
fn context_separates_product_driver_and_open_paths_across_view_scene_and_diff() {
    let atlas = shared_pipeline_atlas();
    let engine = Engine::new(&atlas).expect("engine");
    let view = engine.view(0);

    // Product command reaches BgImpl::run and prod_recv, but NOT driver targets.
    assert!(view.path_to("bin:prod", "app::dispatch").is_some());
    assert!(view.path_to("bin:prod", "app::nested").is_some());
    assert!(view.path_to("bin:prod", "app::BgImpl::run").is_some());
    assert!(view.path_to("bin:prod", "app::prod_recv").is_some());
    assert!(view.path_to("bin:prod", "app::InlineImpl::run").is_none());
    assert!(view.path_to("bin:prod", "app::Runner::run_io").is_none());
    assert!(view.path_to("bin:prod", "app::driver_recv").is_none());

    // Canonical IDs preserved in scene and edges filtered to active context.
    let scene = view.command_scene("bin:prod", 100).expect("scene");
    let scene_fns: HashSet<&str> = scene
        .nodes
        .iter()
        .filter_map(|n| match n.item {
            Item::Function(id) => Some(id),
            _ => None,
        })
        .collect();
    assert!(scene_fns.contains("app::dispatch"));
    assert!(scene_fns.contains("app::BgImpl::run"));
    assert!(scene_fns.contains("app::prod_recv"));
    assert!(!scene_fns.contains("app::InlineImpl::run"));
    assert!(!scene_fns.contains("app::Runner::run_io"));
    assert!(!scene_fns.contains("app::driver_recv"));

    // Driver entry reaches InlineImpl::run, Runner::run_io, driver_recv, NOT BgImpl/prod_recv.
    let drv_node = view.graph.node("app::driver_entry").unwrap();
    let drv_r = view.graph.bfs(drv_node);
    assert!(drv_r.has(view.graph.node("app::InlineImpl::run").unwrap()));
    assert!(drv_r.has(view.graph.node("app::Runner::run_io").unwrap()));
    assert!(drv_r.has(view.graph.node("app::driver_recv").unwrap()));
    assert!(!drv_r.has(view.graph.node("app::BgImpl::run").unwrap()));
    assert!(!drv_r.has(view.graph.node("app::prod_recv").unwrap()));

    // Unconstrained entry conservatively reaches every branch.
    let open_node = view.graph.node("app::open_entry").unwrap();
    let open_r = view.graph.bfs(open_node);
    for id in [
        "app::BgImpl::run",
        "app::InlineImpl::run",
        "app::Runner::run_io",
        "app::prod_recv",
        "app::driver_recv",
    ] {
        assert!(
            open_r.has(view.graph.node(id).unwrap()),
            "open should reach {id}"
        );
    }

    // Unreached / nowhere breakdown classifies driver-only functions as testOnly.
    let unr = view.unreached();
    assert_eq!(
        unr.nowhere,
        vec![
            "app::driver_entry",
            "app::open_entry",
            "app::InlineImpl::run",
            "app::Runner::run_io",
            "app::driver_recv",
        ]
    );
    let test_roots = ["app::prod_main", "app::driver_entry", "app::open_entry"];
    let example_roots: [&str; 0] = [];
    match view.nowhere_reach(Some(&test_roots), Some(&example_roots)) {
        NowhereReach::Complete {
            test_only,
            unreached,
            ..
        } => {
            assert_eq!(test_only, unr.nowhere);
            assert!(unreached.is_empty());
        }
        NowhereReach::Unknown => panic!("expected Complete breakdown"),
    }

    // Diff 0 -> 1 modifies driver-only `InlineImpl::run`:
    //   - `bin:prod` is NOT impacted
    //   - `test_driver_flow` and `test_open_flow` ARE selected; `test_prod_flow` is NOT!
    let d1 = engine.diff(0, 1);
    assert!(
        d1.impact.is_empty(),
        "driver-only change must not impact bin:prod"
    );
    let sel1: Vec<&str> = d1.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(sel1, vec!["test_driver_flow", "test_open_flow"]);

    // Diff 1 -> 2 modifies product `BgImpl::run`:
    //   - `bin:prod` IS impacted
    //   - `test_prod_flow` and `test_open_flow` ARE selected; `test_driver_flow` is NOT!
    let d2 = engine.diff(1, 2);
    assert_eq!(d2.impact.len(), 1);
    assert_eq!(d2.impact[0].command, "bin:prod");
    assert_eq!(d2.impact[0].via, "app::BgImpl::run");
    let sel2: Vec<&str> = d2.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(sel2, vec!["test_prod_flow", "test_open_flow"]);
}

#[test]
fn single_root_reentering_shared_function_in_two_contexts_preserves_both_paths() {
    let atlas = base_atlas(
        vec![
            func("app::root"),
            func("app::branch_a"),
            func("app::branch_b"),
            func("app::shared"),
            func("app::leaf_a"),
            func("app::leaf_b"),
        ],
        vec![
            edge("app::root", "app::branch_a", EdgeKind::Call, None),
            edge("app::root", "app::branch_b", EdgeKind::Call, None),
            edge(
                "app::branch_a",
                "app::shared",
                EdgeKind::Call,
                Some(vec![rule(None, Some("c0"))]),
            ),
            edge(
                "app::branch_b",
                "app::shared",
                EdgeKind::Call,
                Some(vec![rule(None, Some("c1"))]),
            ),
            edge(
                "app::shared",
                "app::leaf_a",
                EdgeKind::Dyn,
                Some(vec![rule(Some("c0"), None)]),
            ),
            edge(
                "app::shared",
                "app::leaf_b",
                EdgeKind::Dyn,
                Some(vec![rule(Some("c1"), None)]),
            ),
        ],
        vec![cmd("bin:root", "app::root")],
        Vec::new(),
        Vec::new(),
    );
    let h = History::new(&atlas);
    let snap = h.snapshot(0);
    let view = View::new(snap);

    let (path_a, _) = view.path_to("bin:root", "app::leaf_a").expect("leaf_a");
    assert_eq!(
        path_a,
        vec!["app::root", "app::branch_a", "app::shared", "app::leaf_a"]
    );
    let (path_b, _) = view.path_to("bin:root", "app::leaf_b").expect("leaf_b");
    assert_eq!(
        path_b,
        vec!["app::root", "app::branch_b", "app::shared", "app::leaf_b"]
    );
    assert!(view.unreached().nowhere.is_empty());
}

#[test]
fn direct_and_mutual_recursion_with_contexts_terminates_and_preserves_reach() {
    let atlas = base_atlas(
        vec![
            func("app::root"),
            func("app::rec_a"),
            func("app::rec_b"),
            func("app::leaf_ok"),
            func("app::leaf_blocked"),
        ],
        vec![
            edge(
                "app::root",
                "app::rec_a",
                EdgeKind::Call,
                Some(vec![rule(None, Some("c0"))]),
            ),
            edge(
                "app::rec_a",
                "app::rec_a",
                EdgeKind::Call,
                Some(vec![rule(Some("c0"), Some("c0"))]),
            ),
            edge(
                "app::rec_a",
                "app::rec_b",
                EdgeKind::Call,
                Some(vec![rule(Some("c0"), Some("c0"))]),
            ),
            edge(
                "app::rec_b",
                "app::rec_a",
                EdgeKind::Call,
                Some(vec![rule(Some("c0"), Some("c0"))]),
            ),
            edge(
                "app::rec_b",
                "app::leaf_ok",
                EdgeKind::Dyn,
                Some(vec![rule(Some("c0"), None)]),
            ),
            edge(
                "app::rec_b",
                "app::leaf_blocked",
                EdgeKind::Dyn,
                Some(vec![rule(Some("c1"), None)]),
            ),
        ],
        vec![cmd("bin:root", "app::root")],
        Vec::new(),
        Vec::new(),
    );
    let h = History::new(&atlas);
    let snap = h.snapshot(0);
    let view = View::new(snap);

    assert_eq!(
        view.path_to("bin:root", "app::leaf_ok").map(|(p, _)| p),
        Some(vec![
            "app::root",
            "app::rec_a",
            "app::rec_b",
            "app::leaf_ok"
        ])
    );
    assert!(view.path_to("bin:root", "app::leaf_blocked").is_none());
    assert_eq!(view.unreached().nowhere, vec!["app::leaf_blocked"]);
}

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

#[test]
fn tests_for_follows_entry_contexts_and_ignores_non_function_targets() {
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
    let atlas = base_atlas(functions, edges, Vec::new(), tests, Vec::new());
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

#[test]
fn impact_commands_follow_edge_contexts_with_and_without_inferred_edges() {
    let functions = vec![
        func("app::a_main"),
        func("app::b_main"),
        func("app::c_main"),
        func("app::d_main"),
        func("app::shared"),
        func("app::a_only"),
    ];
    let enter = |ctx: &'static str| Some(vec![rule(None, Some(ctx))]);
    let edges = vec![
        edge("app::a_main", "app::shared", EdgeKind::Call, enter("ca")),
        // the sibling executable enters `shared` in its own context
        edge("app::b_main", "app::shared", EdgeKind::Call, enter("cb")),
        edge("app::c_main", "app::shared", EdgeKind::Spawn, enter("ca")),
        // inferred: hidden by `direct_only`
        edge("app::d_main", "app::shared", EdgeKind::Dyn, enter("ca")),
        edge(
            "app::shared",
            "app::a_only",
            EdgeKind::Call,
            Some(vec![rule(Some("ca"), None)]),
        ),
    ];
    let commands = vec![
        cmd("bin:a", "app::a_main"),
        cmd("bin:b", "app::b_main"),
        cmd("bin:c", "app::c_main"),
        cmd("bin:d", "app::d_main"),
    ];
    let atlas = base_atlas(functions, edges, commands, Vec::new(), Vec::new());
    let engine = Engine::new(&atlas).expect("engine");
    let view = engine.view(0);
    let run = |direct_only: bool| {
        let opts = atlas_engine::ImpactOptions {
            direct_only,
            ..Default::default()
        };
        atlas_engine::impact(&atlas, &view, &["app::a_only"], &opts, None)
    };
    let commands = |r: &atlas_engine::ImpactResult| -> Vec<(String, usize, bool)> {
        r.commands
            .iter()
            .map(|c| (c.id.clone(), c.distance, c.indirect))
            .collect()
    };
    let callers = |r: &atlas_engine::ImpactResult| -> Vec<String> {
        r.transitive.iter().map(|c| c.id.clone()).collect()
    };

    let all = run(false);
    assert_eq!(
        commands(&all),
        vec![
            ("bin:a".to_string(), 2, false),
            ("bin:c".to_string(), 2, true),
            ("bin:d".to_string(), 2, false),
        ]
    );
    // function callers stay context-blind: `b_main` is still a transitive caller
    assert_eq!(
        callers(&all),
        vec!["app::a_main", "app::b_main", "app::c_main", "app::d_main"]
    );

    let direct = run(true);
    assert_eq!(
        commands(&direct),
        vec![
            ("bin:a".to_string(), 2, false),
            ("bin:c".to_string(), 2, true),
        ]
    );
    assert_eq!(
        callers(&direct),
        vec!["app::a_main", "app::b_main", "app::c_main"]
    );
}
