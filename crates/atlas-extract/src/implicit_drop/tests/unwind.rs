use super::*;

fn fn_range_nth(lib_src: &str, needle: &str, nth: usize) -> Range {
    let p = pos_of_nth(lib_src, needle, nth);
    let line_start = lib_src
        .lines()
        .take(p.line as usize)
        .map(|l| l.len() + 1)
        .sum::<usize>();
    let byte = line_start + p.col as usize;
    let bytes = lib_src.as_bytes();
    let mut i = byte;
    let mut depth = 0i32;
    let mut seen = false;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            depth += 1;
            seen = true;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if seen && depth == 0 {
                i += 1;
                break;
            }
        }
        i += 1;
    }
    let end_line = lib_src[..i].bytes().filter(|&b| b == b'\n').count() as u32;
    let end_ls = lib_src[..i].rfind('\n').map_or(0, |k| k + 1);
    Range {
        start: p,
        end: Pos {
            line: end_line,
            col: (i - end_ls) as u32,
        },
    }
}

fn cfg_index(lib_src: &str) -> Index {
    let std_drop = "rust-analyzer cargo core std ops/drop/Drop#";
    let cfg_ty = "rust-analyzer cargo cfg-demo 0.1.0 CfgGuard#";
    let cfg_drop = "rust-analyzer cargo cfg-demo 0.1.0 impl#[CfgGuard][Drop]drop().";
    let own_cfg = "rust-analyzer cargo cfg-demo 0.1.0 own_cfg_guard().";
    let panic_only = "rust-analyzer cargo cfg-demo 0.1.0 panic_only_guard().";

    let mut ix = Index::default();
    add_sym(&mut ix, std_drop, Kind::Trait);
    add_sym(&mut ix, cfg_ty, Kind::Type);
    for s in [cfg_drop, own_cfg, panic_only] {
        add_sym(&mut ix, s, Kind::Function);
    }

    let drop0_fn = pos_of_nth(lib_src, "fn drop(&mut self)", 0);
    let drop1_fn = pos_of_nth(lib_src, "fn drop(&mut self)", 1);
    let mut refs = vec![
        ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of_nth(lib_src, "Drop for CfgGuard", 0),
        },
        ScipRef {
            symbol: Sym::from(cfg_ty),
            at: Pos {
                line: pos_of_nth(lib_src, "for CfgGuard {", 0).line,
                col: pos_of_nth(lib_src, "for CfgGuard {", 0).col + 4,
            },
        },
        ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of_nth(lib_src, "Drop for CfgGuard", 1),
        },
        ScipRef {
            symbol: Sym::from(cfg_ty),
            at: Pos {
                line: pos_of_nth(lib_src, "for CfgGuard {", 1).line,
                col: pos_of_nth(lib_src, "for CfgGuard {", 1).col + 4,
            },
        },
    ];
    refs.sort_by_key(|r| r.at);

    ix.documents = vec![make_doc(
        "src/lib.rs",
        vec![
            ScipDef {
                symbol: Sym::from(cfg_ty),
                at: pos_of(lib_src, "CfgGuard;"),
                range: item_range(lib_src, "pub struct CfgGuard;"),
            },
            ScipDef {
                symbol: Sym::from(cfg_drop),
                at: Pos {
                    line: drop0_fn.line,
                    col: drop0_fn.col + 3,
                },
                range: fn_range_nth(lib_src, "fn drop(&mut self)", 0),
            },
            ScipDef {
                symbol: Sym::from(cfg_drop),
                at: Pos {
                    line: drop1_fn.line,
                    col: drop1_fn.col + 3,
                },
                range: fn_range_nth(lib_src, "fn drop(&mut self)", 1),
            },
            ScipDef {
                symbol: Sym::from(own_cfg),
                at: pos_of(lib_src, "own_cfg_guard()"),
                range: item_range(lib_src, "pub fn own_cfg_guard()"),
            },
            ScipDef {
                symbol: Sym::from(panic_only),
                at: pos_of(lib_src, "panic_only_guard()"),
                range: item_range(lib_src, "pub fn panic_only_guard()"),
            },
        ],
        refs,
    )];

    ix
}

fn cfg_mir(lib_src: &str) -> (String, String) {
    let active_drop_line = pos_of_nth(lib_src, "impl Drop for CfgGuard", 0).line + 1;
    let unwind_mir = format!(
        r#"// WARNING: This output format is intended for human consumers only
fn <impl at src\lib.rs:{active_drop_line}:1: {active_drop_line}:23>::drop(_1: &mut CfgGuard) -> () {{
    let mut _0: ();
    bb0: {{
        return;
    }}
}}

fn own_cfg_guard() -> () {{
    let mut _0: ();
    let _1: CfgGuard;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn panic_only_guard() -> CfgGuard {{
    let mut _0: CfgGuard;
    let _1: CfgGuard;
    let _2: !;
    bb0: {{
        _2 = core::panicking::panic(const "boom") -> unwind: bb1;
    }}
    bb1 (cleanup): {{
        drop(_1) -> [return: bb2, unwind terminate(cleanup)];
    }}
    bb2 (cleanup): {{
        resume;
    }}
}}
"#
    );

    let abort_mir = format!(
        r#"// WARNING: This output format is intended for human consumers only
fn <impl at src\lib.rs:{active_drop_line}:1: {active_drop_line}:23>::drop(_1: &mut CfgGuard) -> () {{
    let mut _0: ();
    bb0: {{
        return;
    }}
}}

fn own_cfg_guard() -> () {{
    let mut _0: ();
    let _1: CfgGuard;
    bb0: {{
        drop(_1) -> [return: bb1, unwind unreachable];
    }}
    bb1: {{
        return;
    }}
}}

fn panic_only_guard() -> CfgGuard {{
    let mut _0: CfgGuard;
    let _1: !;
    bb0: {{
        _1 = core::panicking::panic(const "boom") -> unwind unreachable;
    }}
}}
"#
    );

    (unwind_mir, abort_mir)
}

fn cfg_workspace() -> Workspace {
    let mut features = std::collections::BTreeMap::new();
    features.insert("alt".into(), Vec::new());
    Workspace {
        packages: vec![Package {
            name: "cfg-demo".into(),
            dir: String::new(),
            description: None,
            targets: vec![Target {
                name: "cfg_demo".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                optional_feature: false,
                required_features: Vec::new(),
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            features: Some(features),
            dep_edges: Some(Vec::new()),
        }],
    }
}

#[test]
fn cfg_gated_drop_and_unwind_vs_abort_mir() {
    let lib_src = r#"pub struct CfgGuard;

#[cfg(not(feature = "alt"))]
impl Drop for CfgGuard {
    fn drop(&mut self) {}
}

#[cfg(feature = "alt")]
impl Drop for CfgGuard {
    fn drop(&mut self) {}
}

pub fn own_cfg_guard() {
    let _g = CfgGuard;
}

pub fn panic_only_guard() -> CfgGuard {
    let g = CfgGuard;
    panic!("boom");
}
"#;

    let ix = cfg_index(lib_src);
    let (unwind_mir, abort_mir) = cfg_mir(lib_src);
    let ws = cfg_workspace();
    let read = |p: &str| (p == "src/lib.rs").then(|| lib_src.to_string());
    let (repo, commit, config) = dummy_repo();
    let input = crate::Input {
        index: &ix,
        workspace: &ws,
        read: &read,
        repo,
        commit,
        config: &config,
    };
    let env = BuildEnv::direct(&config);

    // Unwind build: both `own_cfg_guard` and `panic_only_guard` link to the single active Drop impl.
    let (unwind_atlas, _) = crate::try_extract_with_mir(
        &input,
        &env,
        &[MirUnit {
            package: "cfg-demo".into(),
            target_name: "cfg_demo".into(),
            root_file: "src/lib.rs".into(),
            text: unwind_mir,
        }],
    )
    .expect("unwind");
    let unwind_edges: Vec<(&str, &str)> = unwind_atlas
        .base
        .edges
        .iter()
        .filter(|e| e.via.as_deref() == Some("implicit Drop"))
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        unwind_edges,
        vec![
            (
                "cfg_demo::own_cfg_guard",
                "cfg_demo::<CfgGuard as Drop>::drop"
            ),
            (
                "cfg_demo::panic_only_guard",
                "cfg_demo::<CfgGuard as Drop>::drop"
            ),
        ]
    );

    // Abort build: `own_cfg_guard` keeps its normal drop edge, while `panic_only_guard` has 0.
    let (abort_atlas, _) = crate::try_extract_with_mir(
        &input,
        &env,
        &[MirUnit {
            package: "cfg-demo".into(),
            target_name: "cfg_demo".into(),
            root_file: "src/lib.rs".into(),
            text: abort_mir,
        }],
    )
    .expect("abort");
    let abort_edges: Vec<(&str, &str)> = abort_atlas
        .base
        .edges
        .iter()
        .filter(|e| e.via.as_deref() == Some("implicit Drop"))
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        abort_edges,
        vec![(
            "cfg_demo::own_cfg_guard",
            "cfg_demo::<CfgGuard as Drop>::drop"
        )]
    );
}

const CLONE_MIR: &str = r#"
fn connect::<impl at src/connect.rs:10:10: 10:15>::clone(_1: &connect::Peer) -> connect::Peer {
    let mut _0: connect::Peer;
    let mut _2: std::string::String;
    let _3: &std::string::String;
    bb0: {
        _3 = &((*_1).0: std::string::String);
        _2 = <std::string::String as Clone>::clone(move _3) -> [return: bb1, unwind continue];
    }
    bb1: {
        _0 = connect::Peer { name: move _2 };
        return;
    }
}

fn connect::<impl at src/connect.rs:20:1: 20:20>::host(_1: &connect::ReadyClient) -> &connect::Peer {
    let mut _0: &connect::Peer;
    bb0: {
        _0 = &((*_1).0: connect::Peer);
        return;
    }
}

fn connect::<impl at src/connect.rs:30:1: 30:22>::clone(_1: &connect::BadClone) -> connect::BadClone {
    let mut _0: connect::BadClone;
    let _2: !;
    bb0: {
        _2 = core::panicking::panic(const "boom") -> unwind continue;
    }
}

fn connect::move_after_arc_clone(_1: connect::Guard) -> () {
    let mut _0: ();
    let _2: std::sync::Arc<u32>;
    let _3: &std::sync::Arc<u32>;
    let _4: std::option::Option<connect::Guard>;
    bb0: {
        _3 = &(_1.0: std::sync::Arc<u32>);
        _2 = <std::sync::Arc<u32> as Clone>::clone(move _3) -> [return: bb1, unwind: bb3];
    }
    bb1: {
        _4 = Option::<connect::Guard>::Some(move _1);
        return;
    }
    bb3 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        resume;
    }
}

fn connect::move_after_getter_and_derived_clone(_1: connect::ReadyClient) -> () {
    let mut _0: ();
    let _2: &connect::Peer;
    let _3: &connect::ReadyClient;
    let _4: connect::Peer;
    let _5: std::option::Option<connect::ReadyClient>;
    bb0: {
        _3 = &_1;
        _2 = connect::ReadyClient::host(move _3) -> [return: bb1, unwind: bb4];
    }
    bb1: {
        _4 = <connect::Peer as Clone>::clone(move _2) -> [return: bb2, unwind: bb4];
    }
    bb2: {
        _5 = Option::<connect::ReadyClient>::Some(move _1);
        return;
    }
    bb4 (cleanup): {
        drop(_1) -> [return: bb5, unwind terminate(cleanup)];
    }
    bb5 (cleanup): {
        resume;
    }
}

fn connect::move_after_panicking_clone(_1: connect::Guard, _2: &connect::BadClone) -> () {
    let mut _0: ();
    let _3: connect::BadClone;
    let _4: std::option::Option<connect::Guard>;
    bb0: {
        _3 = <connect::BadClone as Clone>::clone(_2) -> [return: bb1, unwind: bb3];
    }
    bb1: {
        _4 = Option::<connect::Guard>::Some(move _1);
        return;
    }
    bb3 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        resume;
    }
}
"#;

#[test]
fn prunes_unwind_drop_across_infallible_clone_and_nounwind_getters_but_keeps_panicking_clone() {
    let mir = CLONE_MIR;
    let fns = parse_mir_functions(mir);
    assert_eq!(fns.len(), 6);
    let summary = compute_nounwind_summary([(Some("app"), fns.as_slice())]);

    let a_arc = analyze_fn_drops_with(&fns[3], Some(&summary), Some("app"));
    assert!(
        a_arc.live.is_empty(),
        "Arc::clone before move must not leave a spurious unwind drop: {:?}",
        a_arc.live
    );

    let a_getter = analyze_fn_drops_with(&fns[4], Some(&summary), Some("app"));
    assert!(
        a_getter.live.is_empty(),
        "nounwind getter + derived Clone before move must not leave a spurious unwind drop: {:?}",
        a_getter.live
    );

    let a_bad = analyze_fn_drops_with(&fns[5], Some(&summary), Some("app"));
    assert_eq!(
        a_bad.live.len(),
        1,
        "manual panicking Clone before move must preserve its unwind drop: {:?}",
        a_bad.live
    );
    assert_eq!(a_bad.live[0].path_kind, DropPathKind::UnwindOnly);

    for ty in [
        "u32",
        "&[connect::BadClone]",
        "std::rc::Rc<connect::BadClone>",
    ] {
        assert!(
            summary.is_infallible(&format!("<{ty} as Clone>::clone"), Some("app")),
            "{ty}"
        );
    }
    for ty in [
        "external::Missing",
        "external::Peer",
        "std::vec::Vec<connect::BadClone>",
    ] {
        let caller = &mir[mir.find("fn connect::move_after_panicking_clone").unwrap()..];
        let caller = caller.replace("connect::BadClone", ty);
        let fns = parse_mir_functions(&caller);
        for summary in [Some(&summary), None] {
            let analysis = analyze_fn_drops_with(&fns[0], summary, Some("app"));
            assert_eq!(analysis.live.len(), 1, "{ty}");
            assert_eq!(analysis.live[0].path_kind, DropPathKind::UnwindOnly, "{ty}");
        }
    }
}
