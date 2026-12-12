use super::*;

#[test]
fn drop_snapshots_cover_normal_and_unwind_sites_and_prune_dead_blocks() {
    let mir = r#"
fn sample(_1: Guard, _2: Pair) -> () {
    let _3: Unreachable;
    bb0: {
        _0 = may_unwind() -> [return: bb1, unwind: bb4];
    }
    bb1: {
        drop(_1) -> [return: bb2, unwind continue];
    }
    bb2: {
        drop((_2.0: Inner)) -> [return: bb3, unwind continue];
    }
    bb3: {
        return;
    }
    bb4 (cleanup): {
        drop((_2.0: Inner)) -> [return: bb5, unwind terminate(cleanup)];
    }
    bb5 (cleanup): {
        drop(_1) -> [return: bb6, unwind terminate(cleanup)];
    }
    bb6 (cleanup): {
        resume;
    }
    bb7: {
        drop(_3) -> [return: bb3, unwind continue];
    }
}
"#;
    assert_eq!(
        analyze_fn_drops(&parse_mir_functions(mir)[0]),
        FnDropAnalysis {
            live: vec![LiveLocalDrop {
                local: 1,
                is_param: true,
                ty: "Guard".into(),
                path_kind: DropPathKind::NormalAndUnwind,
                proven_vec_elems: vec![],
                proven_enum_inners: vec![]
            }],
            live_projections: vec![LiveProjectionDrop {
                ty: "Inner".into(),
                path_kind: DropPathKind::NormalAndUnwind
            }],
            dead_drops: vec![3],
        }
    );
}

#[test]
fn prunes_dead_drop_after_unconditional_move_drop_flag() {
    // Mirrors RTT's `merge_notion_proposal`: `_45` is set true then immediately false before unwind.
    let mir = r#"
fn review::<impl at crates\rtt-notes\src\review.rs:398:1: 398:17>::merge_notion_proposal(_1: &ReviewQueue) -> () {
    let mut _0: ();
    let _8: exporter::TempMarkdownFile;
    let mut _13: exporter::TempMarkdownFile;
    let mut _45: bool;
    scope 1 {
        debug tmp => _8;
    }

    bb0: {
        _45 = const false;
        goto -> bb1;
    }

    bb1: {
        _45 = const true;
        _8 = move _13;
        _45 = const false;
        _0 = callee(move _8) -> [return: bb2, unwind: bb4];
    }

    bb2: {
        return;
    }

    bb3 (cleanup): {
        drop(_8) -> [return: bb5, unwind terminate(cleanup)];
    }

    bb4 (cleanup): {
        switchInt(copy _45) -> [0: bb5, otherwise: bb3];
    }

    bb5 (cleanup): {
        resume;
    }
}
"#;
    let fns = parse_mir_functions(mir);
    assert_eq!(fns.len(), 1);
    let analysis = analyze_fn_drops(&fns[0]);
    assert!(
        analysis.live.is_empty(),
        "expected dead drop to be pruned: {analysis:?}"
    );
    assert_eq!(analysis.dead_drops, vec![8]);
}

#[test]
fn keeps_live_branch_drop_and_distinguishes_normal_vs_unwind_vs_abort() {
    let unwind_mir = r#"
fn branch_move(_1: bool) -> Option<a::Guard> {
    let mut _0: std::option::Option<a::Guard>;
    let _2: a::Guard;
    let mut _4: bool;

    bb0: {
        _4 = const false;
        _4 = const true;
        switchInt(copy _1) -> [0: bb2, otherwise: bb1];
    }
    bb1: {
        _4 = const false;
        goto -> bb3;
    }
    bb2: {
        goto -> bb3;
    }
    bb3: {
        switchInt(copy _4) -> [0: bb4, otherwise: bb5];
    }
    bb4: {
        return;
    }
    bb5: {
        drop(_2) -> [return: bb4, unwind continue];
    }
}

fn panic_only() -> a::Guard {
    let mut _0: a::Guard;
    let _1: a::Guard;
    let _2: ();

    bb0: {
        _2 = may_panic() -> [return: bb1, unwind: bb2];
    }
    bb1: {
        _0 = move _1;
        return;
    }
    bb2 (cleanup): {
        drop(_1) -> [return: bb3, unwind terminate(cleanup)];
    }
    bb3 (cleanup): {
        resume;
    }
}

fn dead_cleanup_abort() -> a::Guard {
    let mut _0: a::Guard;
    let _1: a::Guard;
    let _2: ();

    bb0: {
        _2 = may_panic() -> [return: bb1, unwind unreachable];
    }
    bb1: {
        _0 = move _1;
        return;
    }
    bb2 (cleanup): {
        drop(_1) -> [return: bb3, unwind terminate(cleanup)];
    }
    bb3 (cleanup): {
        resume;
    }
}
"#;
    let fns = parse_mir_functions(unwind_mir);
    assert_eq!(fns.len(), 3);

    let a0 = analyze_fn_drops(&fns[0]);
    assert_eq!(a0.live.len(), 1);
    assert_eq!(a0.live[0].local, 2);
    assert_eq!(a0.live[0].path_kind, DropPathKind::NormalOnly);

    let a1 = analyze_fn_drops(&fns[1]);
    assert_eq!(a1.live.len(), 1);
    assert_eq!(a1.live[0].local, 1);
    assert_eq!(a1.live[0].path_kind, DropPathKind::UnwindOnly);

    let a2 = analyze_fn_drops(&fns[2]);
    assert!(a2.live.is_empty());
    assert_eq!(a2.dead_drops, vec![1]);
}

#[test]
fn handles_typed_field_projection_drops_and_ignores_untyped_deref_and_false_edges() {
    let mir = r#"
fn proj_and_false_edge(_1: a::Guard) -> () {
    let mut _0: ();
    let _2: a::Guard;
    bb0: {
        drop((_1.0: a::Inner)) -> [return: bb1, unwind continue];
    }
    bb1: {
        drop((*_1)) -> [return: bb2, unwind continue];
    }
    bb2: {
        falseEdge -> [real: bb3, imaginary: bb4];
    }
    bb3: {
        return;
    }
    bb4: {
        drop(_2) -> [return: bb3, unwind continue];
    }
}
"#;
    let fns = parse_mir_functions(mir);
    let analysis = analyze_fn_drops(&fns[0]);
    assert!(analysis.live.is_empty());
    assert_eq!(analysis.live_projections.len(), 1);
    assert_eq!(analysis.live_projections[0].ty, "a::Inner");
    assert_eq!(
        analysis.live_projections[0].path_kind,
        DropPathKind::NormalOnly
    );
    assert_eq!(analysis.dead_drops, vec![2]);
}

#[test]
fn typed_projection_drops_respect_parser_drop_flags_and_variant_downcast_none() {
    assert_eq!(
        parse_typed_projection_drop_terminator(
            "drop((_8.1: writer::WriterHandle)) -> [return: bb1, unwind continue];"
        ),
        Some(("writer::WriterHandle".to_string(), None))
    );
    assert_eq!(
        parse_typed_projection_drop_terminator(
            "drop(((*_1).0: a::Guard)) -> [return: bb1, unwind continue];"
        ),
        Some(("a::Guard".to_string(), None))
    );
    assert_eq!(
        parse_typed_projection_drop_terminator(
            "drop(((_4 as Some).0: hotkey::HotkeyHandle)) -> [return: bb1, unwind continue];"
        ),
        Some(("hotkey::HotkeyHandle".to_string(), Some((4, 1))))
    );
    assert_eq!(
        parse_typed_projection_drop_terminator(
            "drop(((_5 as Err).0: a::ErrGuard)) -> [return: bb1, unwind continue];"
        ),
        Some(("a::ErrGuard".to_string(), Some((5, 2))))
    );
    assert_eq!(
        parse_typed_projection_drop_terminator("drop((*_1)) -> [return: bb1, unwind continue];"),
        None
    );
    assert_eq!(
        parse_typed_projection_drop_terminator("drop(_1[_2]) -> [return: bb1, unwind continue];"),
        None
    );
    assert_eq!(
        parse_typed_projection_drop_terminator("drop(_1) -> [return: bb1, unwind continue];"),
        None
    );

    let mir = r#"
fn dead_field_proj_drop(_1: a::Pair) -> () {
    let mut _0: ();
    let mut _2: bool;
    bb0: {
        _2 = const true;
        _2 = const false;
        switchInt(copy _2) -> [0: bb2, otherwise: bb1];
    }
    bb1: {
        drop((_1.1: a::Guard)) -> [return: bb2, unwind continue];
    }
    bb2: {
        return;
    }
}

fn variant_downcast_none_vs_unknown() -> () {
    let mut _0: ();
    let _1: std::option::Option<a::Guard>;
    let _2: std::option::Option<a::Guard>;
    let _3: ();
    bb0: {
        _1 = Option::<a::Guard>::None;
        _2 = make_opt() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = may_panic() -> [return: bb2, unwind: bb3];
    }
    bb2: {
        return;
    }
    bb3 (cleanup): {
        drop(((_1 as Some).0: a::Guard)) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        drop(((_2 as Some).0: a::Inner)) -> [return: bb5, unwind terminate(cleanup)];
    }
    bb5 (cleanup): {
        resume;
    }
}
"#;
    let fns = parse_mir_functions(mir);
    assert_eq!(fns.len(), 2);

    let a_dead = analyze_fn_drops(&fns[0]);
    assert!(a_dead.live_projections.is_empty());

    let a_downcast = analyze_fn_drops(&fns[1]);
    assert_eq!(a_downcast.live_projections.len(), 1);
    assert_eq!(a_downcast.live_projections[0].ty, "a::Inner");
    assert_eq!(
        a_downcast.live_projections[0].path_kind,
        DropPathKind::UnwindOnly
    );
}
