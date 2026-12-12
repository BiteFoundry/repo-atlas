use super::*;

use pretty_assertions::assert_eq;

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
