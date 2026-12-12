use super::*;

fn direct_index(src: &str) -> Index {
    let mut ix = Index::default();
    let mut defs = Vec::new();
    for (path, kind, item, name) in [
        ("Host#", Kind::Type, "struct Host;", "Host;"),
        ("Service#", Kind::Trait, "trait Service", "Service {"),
        (
            "impl#[Host]inherent().",
            Kind::Function,
            "fn inherent()",
            "inherent() {",
        ),
        (
            "impl#[Host][Service]serve().",
            Kind::Function,
            "fn serve() {}",
            "serve() {}",
        ),
        (
            "impl_inner().",
            Kind::Function,
            "fn impl_inner()",
            "impl_inner() {",
        ),
        ("free().", Kind::Function, "fn free()", "free() {"),
        (
            "inside_closure().",
            Kind::Function,
            "fn inside_closure()",
            "inside_closure() {",
        ),
        (
            "only_inferred().",
            Kind::Function,
            "fn only_inferred()",
            "only_inferred() {",
        ),
        (
            "only_dormant().",
            Kind::Function,
            "fn only_dormant()",
            "only_dormant() {",
        ),
        (
            "only_discarded().",
            Kind::Function,
            "fn only_discarded()",
            "only_discarded() {",
        ),
        ("already().", Kind::Function, "fn already()", "already() {"),
        (
            "other/inner().",
            Kind::Function,
            "pub fn inner()",
            "inner() {}",
        ),
        (
            "left/same().",
            Kind::Function,
            "pub fn same() {}",
            "same() {}",
        ),
        (
            "right/same().",
            Kind::Function,
            "pub fn same() -> ()",
            "same() -> ()",
        ),
        ("outer().", Kind::Function, "fn outer(", "outer(flag"),
        ("inner().", Kind::Function, "fn inner() {\n", "inner() {\n"),
    ] {
        let sym = format!("rust-analyzer cargo demo 0.1.0 {path}");
        add_sym(&mut ix, &sym, kind);
        defs.push(ScipDef {
            symbol: Sym::from(sym.as_str()),
            at: pos_of(src, name),
            range: item_range(src, item),
        });
    }
    ix.documents = vec![make_doc(
        "src/lib.rs",
        defs,
        vec![
            ScipRef {
                symbol: Sym::from("rust-analyzer cargo demo 0.1.0 already()."),
                at: pos_of(src, "already();"),
            },
            ScipRef {
                symbol: Sym::from("rust-analyzer cargo external 0.1.0 register()."),
                at: pos_of(src, "register(||"),
            },
            ScipRef {
                symbol: Sym::from("rust-analyzer cargo core 0.0.0 iter/Iterator#map()."),
                at: pos_of(src, "map(|_|"),
            },
        ],
    )];
    ix
}

fn direct_mir(src: &str) -> String {
    let inherent = pos_of(src, "impl Host {").line + 1;
    let concrete = pos_of(src, "impl Service for Host {").line + 1;
    let method = format!("<impl at src/lib.rs:{inherent}:1: {inherent}:10>::inherent");
    let serve = format!("<impl at src/lib.rs:{concrete}:1: {concrete}:22>::serve");
    let span = |kind: &str, needle: &str, nth| {
        let Pos { line, col } = pos_of_nth(src, needle, nth);
        let (line, col) = (line + 1, col + 1);
        format!("{{{kind}@src/lib.rs:{line}:{col}: {line}:{}}}", col + 2)
    };
    let impl_closure = span("closure", "|| inside_closure()", 0);
    let inner_closure = span("closure", "|| inside_closure()", 1);
    let dormant = span("closure", "|| { only_dormant()", 0);
    let discarded = span("closure", "|_| only_discarded()", 0);
    let inferred = span("closure", "|| {\n        only_inferred()", 0);
    let inferred_nested = span("closure", "|| inside_closure()", 2);
    let future = span("async block", "async { free(); }", 0);
    let mut mir = String::new();
    for (head, calls) in [
        ("outer(_1: bool)".into(), &[][..]),
        (
            "outer::{closure#0}(_1: Pin<&mut {async fn body of outer()}>)".into(),
            &[
                "Host::inherent()",
                "<Host as Service>::serve()",
                "same()",
                "already()",
            ][..],
        ),
        (
            format!("outer::{{closure#0}}::{{closure#0}}(_1: Pin<&mut {future}>)"),
            &["free()"],
        ),
        (
            format!("outer::{{closure#0}}::{{closure#1}}(_1: &{dormant})"),
            &["only_dormant()", "Host::inherent()"],
        ),
        (
            format!("outer::{{closure#0}}::{{closure#3}}(_1: &{discarded})"),
            &["only_discarded()"],
        ),
        (
            format!("outer::{{closure#0}}::{{closure#2}}(_1: &{inferred})"),
            &["only_inferred()", "Host::inherent()"],
        ),
        (
            format!("outer::{{closure#0}}::{{closure#2}}::{{closure#0}}(_1: &{inferred_nested})"),
            &["inside_closure()"],
        ),
        ("outer::inner()".into(), &["free()"]),
        (
            format!("outer::inner::{{closure#0}}(_1: &{inner_closure})"),
            &["inside_closure()"],
        ),
        (format!("{method}()"), &[]),
        (format!("{method}::impl_inner()"), &[]),
        (
            format!("{method}::impl_inner::{{closure#0}}(_1: &{impl_closure})"),
            &["inside_closure()"],
        ),
        (format!("{serve}()"), &[]),
        ("free()".into(), &["free()"]),
        ("inside_closure()".into(), &[]),
        ("only_inferred()".into(), &[]),
        ("only_dormant()".into(), &[]),
        ("only_discarded()".into(), &[]),
        ("already()".into(), &[]),
        ("other::inner()".into(), &[]),
        ("left::same()".into(), &[]),
        ("right::same()".into(), &[]),
    ] {
        use std::fmt::Write;
        writeln!(mir, "fn {head} -> () {{").unwrap();
        for (bb, call) in calls.iter().enumerate() {
            writeln!(
                mir,
                "    bb{bb}: {{\n        _0 = {call} -> [return: bb{}, unwind continue];\n    }}",
                bb + 1,
            )
            .unwrap();
        }
        writeln!(
            mir,
            "    bb{}: {{\n        return;\n    }}\n}}\n",
            calls.len()
        )
        .unwrap();
    }

    mir
}

const DIRECT_SOURCE: &str = r#"
struct Host;
trait Service { fn serve(); }
impl Host {
    fn inherent() {
        fn impl_inner() {
            (|| inside_closure())();
        }
        impl_inner();
    }
}
impl Service for Host {
    fn serve() {}
}
fn free() { free(); }
fn inside_closure() {}
fn only_inferred() {}
fn only_dormant() {}
fn only_discarded() {}
fn already() {}
mod other { pub fn inner() {} }
mod left { pub fn same() {} }
mod right { pub fn same() -> () {} }
async fn outer(flag: bool) {
    fn inner() {
        free();
        (|| inside_closure())();
    }
    Host::inherent();
    <Host as Service>::serve();
    left::same();
    inner();
    async { free(); }.await;
    let _dormant = || { only_dormant(); Host::inherent(); };
    let _ = [0].into_iter().map(|_| only_discarded());
    external::register(|| {
        only_inferred();
        Host::inherent();
        (|| inside_closure())();
    });
    if flag { already(); }
}
"#;

#[test]
fn mir_direct_calls_fill_missing_edges_and_keep_named_owners() {
    let src = DIRECT_SOURCE;
    let ix = direct_index(src);
    let mir = direct_mir(src);
    let ws = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            dir: String::new(),
            description: None,
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                optional_feature: false,
                required_features: Vec::new(),
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            features: None,
            dep_edges: None,
        }],
    };
    let read = |p: &str| (p == "src/lib.rs").then(|| src.to_string());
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
    let (base, _) = crate::try_extract_with_mir(&input, &env, &[]).expect("base");
    assert_eq!(base.base.edges.len(), 1);
    assert!(base.base.edges[0].cond.is_some());
    let (atlas, report) = crate::try_extract_with_mir(
        &input,
        &env,
        &[MirUnit {
            package: "demo".into(),
            target_name: "demo".into(),
            root_file: "src/lib.rs".into(),
            text: mir,
        }],
    )
    .expect("direct MIR calls");
    let existing = &base.base.edges[0];
    assert!(atlas.base.edges.contains(existing));
    let added: Vec<_> = atlas
        .base
        .edges
        .iter()
        .filter(|&edge| edge != existing)
        .map(|e| {
            assert_eq!(e.kind, EdgeKind::Call);
            assert_eq!(e.via.as_deref(), Some("MIR call"));
            assert_eq!(e.cond, None);
            ((e.from.as_str(), e.to.as_str()), e.conf)
        })
        .collect();
    assert_eq!(
        added
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>(),
        [
            (("demo::impl_inner", "demo::inside_closure"), None),
            (("demo::inner", "demo::free"), None),
            (("demo::inner", "demo::inside_closure"), None),
            (("demo::free", "demo::free"), None),
            (("demo::outer", "demo::<Host as Service>::serve"), None),
            (("demo::outer", "demo::Host::inherent"), None),
            (("demo::outer", "demo::free"), None),
            (
                ("demo::outer", "demo::only_inferred"),
                Some(Confidence::Inferred)
            ),
            (
                ("demo::outer", "demo::only_dormant"),
                Some(Confidence::Inferred)
            ),
            (
                ("demo::outer", "demo::inside_closure"),
                Some(Confidence::Inferred)
            ),
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(atlas.base.edges.len(), 11);
    assert_eq!(report.edges.get("call"), Some(&11));
    assert_eq!(report.inferred_edges, 3);
}

#[test]
fn nested_cfg_regression_mir_resolves_qualified_callees_and_bare_pick() {
    let src = r#"
fn first() {
    fn helper() {}
    helper();
}
fn second() {
    fn helper() { }
    helper();
}
fn solo() {
    fn pick() {}
    pick();
}
"#;
    let mut ix = Index::default();
    let defs = [
        ("first", "fn first()", "first()"),
        ("helper", "fn helper() {}", "helper() {}"),
        ("second", "fn second()", "second()"),
        ("helper", "fn helper() { }", "helper() { }"),
        ("solo", "fn solo()", "solo()"),
        ("pick", "fn pick() {}", "pick() {}"),
    ]
    .into_iter()
    .map(|(name, header, pos)| {
        let sym = format!("rust-analyzer cargo demo 0.1.0 {name}().");
        add_sym(&mut ix, &sym, Kind::Function);
        ScipDef {
            symbol: sym.into(),
            at: pos_of(src, pos),
            range: item_range(src, header),
        }
    })
    .collect();
    ix.documents = vec![make_doc("src/lib.rs", defs, Vec::new())];
    let ws = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let (repo, commit, config) = dummy_repo();
    let input = crate::Input {
        index: &ix,
        workspace: &ws,
        read: &|p| (p == "src/lib.rs").then(|| src.to_string()),
        repo,
        commit,
        config: &config,
    };
    let mut mir = String::new();
    for (outer, callee) in [
        ("first", "first::helper"),
        ("second", "second::helper"),
        ("solo", "pick"),
    ] {
        use std::fmt::Write;
        writeln!(
                mir,
                "fn {outer}() -> () {{\n    bb0: {{\n        _0 = {callee}() -> [return: bb1, unwind continue];\n    }}\n    bb1: {{\n        return;\n    }}\n}}\n"
            )
            .unwrap();
        writeln!(
            mir,
            "fn {callee}() -> () {{\n    bb0: {{\n        return;\n    }}\n}}\n"
        )
        .unwrap();
    }
    let (atlas, _) = crate::try_extract_with_mir(
        &input,
        &BuildEnv::direct(&config),
        &[MirUnit {
            package: "demo".into(),
            target_name: "demo".into(),
            root_file: "src/lib.rs".into(),
            text: mir,
        }],
    )
    .expect("direct MIR calls");
    let edges: Vec<_> = atlas
        .base
        .edges
        .iter()
        .map(|e| {
            assert_eq!(e.kind, EdgeKind::Call);
            assert_eq!(e.via.as_deref(), Some("MIR call"));
            assert_eq!(e.conf, None);
            (e.from.as_str(), e.to.as_str())
        })
        .collect();
    assert_eq!(
        edges,
        [
            ("demo::first", "demo::helper@src/lib.rs"),
            ("demo::second", "demo::helper@src/lib.rs#2"),
            ("demo::solo", "demo::pick"),
        ]
    );
}

#[test]
fn mir_direct_merge_preserves_other_edge_kinds() {
    let existing = Site {
        to: 1,
        kind: EdgeKind::Spawn,
        cond: Some(vec![crate::Guard {
            label: "flag".into(),
            full: None,
        }]),
        via: Some("spawn evidence".into()),
        inferred: true,
        site: None,
    };
    let mir = |to, inferred| Site {
        to,
        kind: EdgeKind::Call,
        cond: None,
        via: Some("MIR call".into()),
        inferred,
        site: None,
    };
    let mut outgoing = vec![vec![existing.clone()], vec![], vec![]];
    crate::add_mir_sites(&mut outgoing, vec![(0, mir(1, true)), (0, mir(2, false))]);
    let sites = &outgoing[0];
    assert_eq!(sites.len(), 2);
    assert_eq!(sites[0].to, existing.to);
    assert_eq!(sites[0].kind, existing.kind);
    assert_eq!(sites[0].cond, existing.cond);
    assert_eq!(sites[0].via, existing.via);
    assert!(sites[0].inferred);
    assert_eq!(sites[1].to, 2);
    assert_eq!(sites[1].via.as_deref(), Some("MIR call"));
    assert!(!sites[1].inferred);
}

fn ambiguous_index(lib_src: &str) -> Index {
    let std_drop = "rust-analyzer cargo core std ops/drop/Drop#";
    let hidden_ty = "rust-analyzer cargo demo 0.1.0 a/Hidden#";
    let hidden_drop = "rust-analyzer cargo demo 0.1.0 a/impl#[Hidden][Drop]drop().";
    let dup_a = "rust-analyzer cargo demo 0.1.0 a/dup().";
    let dup_b = "rust-analyzer cargo demo 0.1.0 b/dup().";
    let unparsed_owner = "rust-analyzer cargo demo 0.1.0 unparsed_param_owner().";

    let mut ix = Index::default();
    add_sym(&mut ix, std_drop, Kind::Trait);
    add_sym(&mut ix, hidden_ty, Kind::Type);
    for s in [hidden_drop, dup_a, dup_b, unparsed_owner] {
        add_sym(&mut ix, s, Kind::Function);
    }

    let mut refs = vec![
        ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of(lib_src, "Drop for Hidden"),
        },
        ScipRef {
            symbol: Sym::from(hidden_ty),
            at: Pos {
                line: pos_of(lib_src, "for Hidden {").line,
                col: pos_of(lib_src, "for Hidden {").col + 4,
            },
        },
    ];
    refs.sort_by_key(|r| r.at);

    ix.documents = vec![make_doc(
        "src/lib.rs",
        vec![
            ScipDef {
                symbol: Sym::from(hidden_ty),
                at: pos_of(lib_src, "Hidden;"),
                range: item_range(lib_src, "pub struct Hidden;"),
            },
            ScipDef {
                symbol: Sym::from(hidden_drop),
                at: pos_of(lib_src, "drop(&mut self)"),
                range: item_range(lib_src, "fn drop(&mut self)"),
            },
            ScipDef {
                symbol: Sym::from(dup_a),
                at: pos_of_nth(lib_src, "dup()", 0),
                range: item_range(lib_src, "pub fn dup() {\n        let _h = Hidden;"),
            },
            ScipDef {
                symbol: Sym::from(dup_b),
                at: pos_of_nth(lib_src, "dup()", 1),
                range: item_range(lib_src, "pub fn dup() {}"),
            },
            ScipDef {
                symbol: Sym::from(unparsed_owner),
                at: pos_of(lib_src, "unparsed_param_owner()"),
                range: item_range(lib_src, "pub fn unparsed_param_owner()"),
            },
        ],
        refs,
    )];

    ix
}

#[test]
fn refuses_ambiguous_bare_callers_and_unrecoverable_short_param_types() {
    let lib_src = r#"pub mod a {
    pub struct Hidden;
    impl Drop for Hidden {
        fn drop(&mut self) {}
    }
    pub fn dup() {
        let _h = Hidden;
    }
}
pub mod b {
    pub fn dup() {}
}
pub fn unparsed_param_owner() {}
"#;

    let ix = ambiguous_index(lib_src);
    let ws = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            dir: String::new(),
            description: None,
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                optional_feature: false,
                required_features: Vec::new(),
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            features: None,
            dep_edges: None,
        }],
    };

    // 1. Bare `fn dup()` with two active `dup` fns -> ambiguous, MUST NOT guess either.
    // 2. `unparsed_param_owner(_1: Hidden)` where FnSig has 0 params (arity mismatch) and
    //    MIR gave a bare short submodule type `Hidden` -> MUST NOT guess `a::Hidden`.
    let mir = r#"
fn dup() -> () {
    let mut _0: ();
    let _1: a::Hidden;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn unparsed_param_owner() -> () {
    let mut _0: ();
    let _1: Hidden;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;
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
    let units = vec![MirUnit {
        package: "demo".into(),
        target_name: "demo".into(),
        root_file: "src/lib.rs".into(),
        text: mir.into(),
    }];
    let (atlas, _) = crate::try_extract_with_mir(&input, &env, &units).expect("extract");
    let drop_edges: Vec<_> = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.via.as_deref() == Some("implicit Drop"))
        .collect();
    assert!(
        drop_edges.is_empty(),
        "ambiguous bare caller and bare submodule type must produce 0 edges, got: {drop_edges:#?}"
    );
}
