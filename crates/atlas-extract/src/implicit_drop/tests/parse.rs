use super::*;

#[test]
fn projected_coroutine_call_retains_its_source_span() {
    let span = "src/lib.rs:6:14: 6:30";
    for (term, is_call) in [
        (
            "(((*_3) as variant#2).0: T) = <T as Default>::default() -> [return: bb1]",
            true,
        ),
        ("drop(((*_3) as variant#2).0) -> [return: bb1]", false),
        ("switchInt(copy _4) -> [0: bb1, otherwise: bb2]", false),
    ] {
        let mir = format!(
            "fn f() -> () {{\n    bb0: {{\n        {term}; // scope 0 at {span}\n    }}\n}}"
        );
        let functions = parse_mir_functions(&mir);
        let block = &functions[0].blocks[&0];
        assert_eq!(block.call_span.as_deref(), is_call.then_some(span));
        assert_eq!(
            block
                .assigned_call()
                .map(|(dest, call)| (dest, call.callee)),
            is_call.then_some((None, "<T as Default>::default"))
        );
    }
}

#[test]
fn shared_operands_agree_with_mir_call_grammar() {
    fn check(block: &MirBasicBlock) {
        let Some(term) = block.terminator else { return };
        let spaced = term.rsplit_once(" -> ").map(|(s, _)| s);
        let assigned = term
            .rsplit_once(" -> [")
            .and_then(|(s, _)| s.split_once(" = "));
        for before in [
            term.rsplit_once("->").map(|(s, _)| s),
            spaced,
            assigned.map(|(_, rhs)| rhs),
        ]
        .into_iter()
        .flatten()
        {
            let expected = split_mir_call(before);
            let actual = block.call_before(before);
            assert_eq!(
                actual.map(|(lhs, c)| (lhs, c.callee, c.args.clone())),
                expected,
                "{term}"
            );
            if let Some((_, call)) = actual {
                assert_eq!(
                    (call.base, call.generics.clone()),
                    strip_mir_turbofish(call.callee),
                    "{term}"
                );
                assert_eq!(
                    call.normalized.as_deref().unwrap_or(call.base),
                    call.base.replace("r#", "")
                );
                assert!(std::ptr::eq(call, block.call_before(before).unwrap().1));
            }
        }
        let expected = assigned.and_then(|(lhs, rhs)| {
            let (_, callee, args) = split_mir_call(rhs)?;
            Some((parse_local_id(lhs), callee, args.len()))
        });
        assert_eq!(
            block
                .assigned_call()
                .map(|(lhs, c)| (lhs, c.callee, c.args.len())),
            expected,
            "{term}"
        );
    }

    for term in [
        "_1 = r#mod::r#type::<fn((u8, u8)) -> u8, Vec<(A, B)>>(copy _2, nested((1,2)), [3,4]) -> [return: bb1]",
        "_1 = foo::<>() -> [return: bb0]",
        "(_2.0: u8) = Foo::f(move _3) -> [return: bb1]",
        "_1 = _2 = nested(x) -> [return: bb1]",
        "_4=copy _2(move _1)->[return: bb1]",
        "drop((_1.0: T)) -> [return: bb1]",
        "goto -> bb1",
        "return;",
        "_1 = foo(a -> [return: bb0]",
        "_1 = foo() trailing -> [return: bb0]",
        "_1 = foo() -> [odd -> tail]",
        "_1 = foo() -> [odd->tail]",
        "_1 = () -> [return: bb0]",
    ] {
        let body = format!("fn test() -> () {{\n    bb0: {{\n        {term}\n    }}\n}}");
        check(&parse_mir_functions(&body)[0].blocks[&0]);
    }
    let mir = "fn f() -> () {\n    bb0: {\n        _7 = r#mod::r#type::<fn(u8) -> u8, (A, B)>(copy _2, nested((1, 2))) -> [return: bb1];\n    }\n}";
    let functions = parse_mir_functions(mir);
    let block = &functions[0].blocks[&0];
    let (dest, call) = block.assigned_call().unwrap();
    assert_eq!(dest, Some(7));
    assert_eq!(call.normalized.as_deref(), Some("mod::type"));
    assert_eq!(
        call.generics.as_deref(),
        Some(["fn(u8) -> u8", "(A, B)"].as_slice())
    );
    assert_eq!(call.args, ["copy _2", "nested((1, 2))"]);
    let before = block.terminator.unwrap().rsplit_once("->").unwrap().0;
    assert!(std::ptr::eq(call, block.call_before(before).unwrap().1));

    for fixture in [
        include_str!("../../../tests/fixtures/fmt_macro.mir"),
        include_str!("../../../tests/fixtures/convert.mir"),
        include_str!("../../../tests/fixtures/serde-1.mir"),
    ] {
        for body in parse_mir_functions(fixture) {
            for block in body.blocks.values() {
                check(block);
            }
        }
    }
}

/// A MIR aggregate line can carry a non-ASCII string constant; scanning it for
/// `move _N` / `copy _N` operands must not slice inside a multi-byte character.
#[test]
fn aggregate_operands_with_non_ascii_const() {
    assert_eq!(
        extract_aggregate_operand_locals("(const \"컴파일\", move _2)"),
        vec![(2, true)]
    );
    assert_eq!(
        extract_aggregate_operand_locals(
            "Holder { name: const \"이름\", a: copy _3, b: move _14 }"
        ),
        vec![(3, false), (14, true)]
    );
}

#[test]
fn parses_impl_and_path_headers() {
    let h = parse_fn_header(
        r"meter::<impl at crates\rtt-audio\src\meter.rs:121:1: 121:25>::with_frame_observer",
    )
    .expect("impl header");
    assert_eq!(
        h,
        MirFnHeader::ImplMethod {
            module_prefix: vec!["meter".into()],
            impl_span: ImplSpan {
                file: "crates/rtt-audio/src/meter.rs".into(),
                start_line: 121,
                start_col: 1,
                end_line: 121,
                end_col: 25,
            },
            method: "with_frame_observer".into(),
        }
    );

    let win_abs = parse_fn_header(r"a::<impl at C:\Users\user\proj\src\lib.rs:5:5: 5:24>::drop")
        .expect("windows abs impl header");
    assert_eq!(
        win_abs,
        MirFnHeader::ImplMethod {
            module_prefix: vec!["a".into()],
            impl_span: ImplSpan {
                file: "C:/Users/user/proj/src/lib.rs".into(),
                start_line: 5,
                start_col: 5,
                end_line: 5,
                end_col: 24,
            },
            method: "drop".into(),
        }
    );

    assert_eq!(
        parse_fn_header("m1::deep::dup"),
        Some(MirFnHeader::PathFn {
            segments: vec!["m1".into(), "deep".into(), "dup".into()]
        })
    );
    assert_eq!(
        parse_fn_header("load_target"),
        Some(MirFnHeader::PathFn {
            segments: vec!["load_target".into()]
        })
    );
    assert!(parse_fn_header("foo::{closure#0}").is_none());
    assert!(parse_fn_header("afn::{coroutine#0}").is_none());
}

#[test]
fn skips_ctfe_and_handles_fn_trait_arrow_in_params() {
    let mir = r#"
// MIR FOR CTFE
fn a::Guard(_1: i32) -> a::Guard {
    let mut _0: a::Guard;
    bb0: {
        return;
    }
}

fn meter::<impl at crates\rtt-audio\src\meter.rs:121:1: 121:25>::with_frame_observer(_1: WasapiActivityMeter, _2: Arc<dyn Fn(u32, u32) -> bool + Send + Sync>) -> WasapiActivityMeter {
    let mut _0: meter::WasapiActivityMeter;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;
    let fns = parse_mir_functions(mir);
    assert_eq!(fns.len(), 1);
    assert_eq!(fns[0].params.len(), 2);
    assert_eq!(fns[0].params[0], (1, "WasapiActivityMeter".into()));
    assert_eq!(
        fns[0].params[1],
        (2, "Arc<dyn Fn(u32, u32) -> bool + Send + Sync>".into())
    );
}

#[test]
fn concrete_type_parser_filters_refs_wrappers_and_strips_top_level_generics() {
    assert_eq!(
        parse_concrete_mir_type("terminal::TerminalGuard<terminal::CrosstermOps>"),
        Some(MirTypePath {
            segments: vec!["terminal".into(), "TerminalGuard".into()]
        })
    );
    assert_eq!(
        parse_concrete_mir_type("rtt_runtime::single_instance::SingleInstanceGuard"),
        Some(MirTypePath {
            segments: vec![
                "rtt_runtime".into(),
                "single_instance".into(),
                "SingleInstanceGuard".into(),
            ]
        })
    );
    assert!(parse_concrete_mir_type("&a::Guard").is_none());
    assert!(parse_concrete_mir_type("&mut a::Guard").is_none());
    assert!(parse_concrete_mir_type("*mut a::Guard").is_none());
    assert!(parse_concrete_mir_type("(a::Guard, u32)").is_none());
    assert!(parse_concrete_mir_type("[a::Guard; 2]").is_none());
    assert!(parse_concrete_mir_type("dyn MyTrait").is_none());
    assert!(parse_concrete_mir_type("u32").is_none());
    assert!(parse_concrete_mir_type("!").is_none());
}
