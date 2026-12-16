use super::*;

use pretty_assertions::assert_eq;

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

    // between two functions: the context entered on the way decides which leaf follows
    assert_eq!(
        view.path_between("app::branch_a", "app::leaf_a")
            .map(|(p, _)| p),
        Some(vec!["app::branch_a", "app::shared", "app::leaf_a"])
    );
    assert_eq!(
        view.path_between("app::branch_a", "app::leaf_b")
            .map(|(p, _)| p),
        None
    );
    // starting inside, no context is known yet, so either leaf follows
    let (path, edges) = view
        .path_between("app::shared", "app::leaf_b")
        .expect("leaf_b");
    assert_eq!(path, ["app::shared", "app::leaf_b"]);
    assert_eq!((edges.len(), edges[0].to.as_str()), (1, "app::leaf_b"));
    assert_eq!(
        view.path_between("app::shared", "app::shared"),
        Some((vec!["app::shared"], vec![]))
    );
    assert_eq!(
        view.path_between("app::leaf_a", "app::root")
            .map(|(p, _)| p),
        None
    );
    assert_eq!(
        view.path_between("app::missing", "app::root")
            .map(|(p, _)| p),
        None
    );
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
