use super::fixture::build;
use atlas_model::schema::{Confidence, EdgeKind};
use std::collections::HashSet;

#[test]
fn const_and_static_initializers_connect_used_callbacks_without_unused_leakage() {
    let (atlas, report) = build();

    // Schema validation passes with zero errors.
    let val = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(val.ok(), "{:?}", val.errors);

    let find_edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
    };

    // 1. Used const function-pointer table (RTT clipboard pattern)
    let copy_edge = find_edge("runner::apply_action", "ui_common::copy_text_to_clipboard")
        .expect("apply_action -> copy_text_to_clipboard");
    assert_eq!(copy_edge.kind, EdgeKind::Call);
    assert_eq!(copy_edge.conf, Some(Confidence::Inferred));
    assert_eq!(copy_edge.via.as_deref(), Some("const SYSTEM_CLIPBOARD"));

    let read_edge = find_edge(
        "runner::apply_action",
        "ui_common::read_text_from_clipboard",
    )
    .expect("apply_action -> read_text_from_clipboard");
    assert_eq!(read_edge.kind, EdgeKind::Call);
    assert_eq!(read_edge.conf, Some(Confidence::Inferred));
    assert_eq!(read_edge.via.as_deref(), Some("const SYSTEM_CLIPBOARD"));

    // 2. Transitive const chain + cycle guard
    let chain_edge =
        find_edge("runner::main", "runner::chained_leaf").expect("main -> chained_leaf");
    assert_eq!(chain_edge.conf, Some(Confidence::Inferred));
    assert_eq!(
        chain_edge.via.as_deref(),
        Some("const OUTER_CB → const INNER_CB")
    );
    let cyc_edge = find_edge("runner::main", "runner::cyc_leaf").expect("main -> cyc_leaf");
    assert_eq!(cyc_edge.conf, Some(Confidence::Inferred));
    assert_eq!(cyc_edge.via.as_deref(), Some("const CYC_A"));

    // 3. Static initializer
    let static_edge =
        find_edge("runner::main", "runner::static_handler").expect("main -> static_handler");
    assert_eq!(static_edge.conf, Some(Confidence::Inferred));
    assert_eq!(static_edge.via.as_deref(), Some("static STATIC_HOOKS"));

    // 4. Same-named constants in different modules resolve by SCIP symbol
    let alpha_edge =
        find_edge("runner::main", "runner::alpha::cb_alpha").expect("main -> alpha::cb_alpha");
    assert_eq!(alpha_edge.conf, Some(Confidence::Inferred));
    assert_eq!(alpha_edge.via.as_deref(), Some("const alpha::TABLE"));
    assert!(find_edge("runner::main", "runner::beta::cb_beta").is_none());

    // 5. Existing function-value reference inside a function body stays direct
    let inline_edge =
        find_edge("runner::run_inline", "runner::inline_value_cb").expect("inline_value_cb");
    assert_eq!(inline_edge.kind, EdgeKind::Call);
    assert_eq!(inline_edge.conf, None);
    assert_eq!(inline_edge.via, None);

    // 6. Command reachability: all 4 clipboard functions + used callbacks are reached;
    // unused tables, beta::TABLE, unused static, and test-only const target remain unreached.
    let history = atlas_model::History::new(&atlas);
    let view = atlas_engine::View::new(history.snapshot(0));
    let unreached: HashSet<&str> = view.unreached().nowhere.into_iter().collect();

    for must_reach in [
        "ui_common::copy_text_to_clipboard",
        "ui_common::read_text_from_clipboard",
        "ui_common::to_wide_null",
        "ui_common::decode_wide_null",
        "runner::chained_leaf",
        "runner::cyc_leaf",
        "runner::static_handler",
        "runner::alpha::cb_alpha",
        "runner::inline_value_cb",
    ] {
        assert!(
            !unreached.contains(must_reach),
            "{must_reach} should be reached from bin:runner"
        );
    }

    for must_stay_unreached in [
        "ui_common::unused_copy",
        "ui_common::unused_read",
        "ui_common::unused_helper",
        "runner::unused_static_handler",
        "runner::beta::cb_beta",
        "runner::test_only_target",
    ] {
        assert!(
            unreached.contains(must_stay_unreached),
            "{must_stay_unreached} must NOT be reached from bin:runner"
        );
    }

    // 7. Test reading TEST_TABLE still reaches runner::test_only_target in test.entry
    let test = atlas
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|t| t.name == "tests::uses_test_const")
        .expect("uses_test_const");
    assert_eq!(
        test.entry.as_deref(),
        Some(&["runner::test_only_target".to_string()][..])
    );

    // 8. Inferred edge count matches base.edges
    let inferred_count = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.conf == Some(Confidence::Inferred))
        .count();
    assert_eq!(report.inferred_edges, inferred_count);
}
