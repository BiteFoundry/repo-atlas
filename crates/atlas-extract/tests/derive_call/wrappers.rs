use super::fixture::{at, fn_def, sym, type_def};
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Repo};
use std::collections::HashMap;

#[test]
fn derive_wrapper_semantics_type_identity_and_raw_vs_derived_breakdown() {
    let src = r#"use std::sync::Arc;

pub struct Inner;

impl Clone for Inner {
    fn clone(&self) -> Self {
        Inner
    }
}

impl Default for Inner {
    fn default() -> Self {
        Inner
    }
}

pub mod shadow {
    pub struct Option<T>(pub T);
    pub struct Box<T>(pub T);
    impl Clone for Option<super::Inner> {
        fn clone(&self) -> Self { Self(super::Inner) }
    }
    impl Default for Box<super::Inner> {
        fn default() -> Self { Self(super::Inner) }
    }
}

#[derive(Clone)]
pub struct OptClone {
    pub value: Option<Inner>,
}

#[derive(Clone)]
pub struct ArcClone {
    pub value: Arc<Inner>,
}

#[derive(Default)]
pub struct BoxDefault {
    pub value: Box<Inner>,
}

#[derive(Default)]
pub struct EmptyDefault {
    pub opt: Option<Inner>,
    pub list: Vec<Inner>,
}

#[derive(Clone)]
pub struct ShadowOptClone {
    pub value: shadow::Option<Inner>,
}

#[derive(Default)]
pub struct ShadowBoxDefault {
    pub value: shadow::Box<Inner>,
}

fn clone_option(v: &OptClone) {
    let _ = v.clone();
}

fn clone_arc(v: &ArcClone) {
    let _ = v.clone();
}

fn default_box() {
    let _ = BoxDefault::default();
}

fn default_empty() {
    let _ = EmptyDefault::default();
}

fn clone_shadow_option(v: &ShadowOptClone) {
    let _ = v.clone();
}

fn default_shadow_box() {
    let _ = ShadowBoxDefault::default();
}

fn main() {
    clone_option(&OptClone { value: Some(Inner) });
    clone_arc(&ArcClone { value: Arc::new(Inner) });
    default_box();
    default_empty();
    clone_shadow_option(&ShadowOptClone { value: shadow::Option(Inner) });
    default_shadow_box();
    #[cfg(not(windows))]
    {
        inactive_platform_call();
    }
    #[cfg(any())]
    { definitely_inactive(); }
    #[cfg(all())]
    { definitely_active(); }
    mystery_call();
}
fn definitely_active() {}
fn mystery_call() {}
"#;

    let mut symbols = HashMap::new();
    let mut add_sym = |s: Sym, kind: Kind| {
        symbols.insert(
            s,
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
    };

    let core_option: Sym = "rust-analyzer cargo core 1.0.0 option/Option#".into();
    let alloc_box: Sym = "rust-analyzer cargo alloc 1.0.0 boxed/Box#".into();
    let alloc_vec: Sym = "rust-analyzer cargo alloc 1.0.0 vec/Vec#".into();
    let alloc_arc: Sym = "rust-analyzer cargo alloc 1.0.0 sync/Arc#".into();
    let core_clone: Sym = "rust-analyzer cargo core 1.0.0 clone/Clone#".into();
    let core_default: Sym = "rust-analyzer cargo core 1.0.0 default/Default#".into();
    for s in [
        &core_option,
        &alloc_box,
        &alloc_vec,
        &alloc_arc,
        &core_clone,
        &core_default,
    ] {
        add_sym(s.clone(), Kind::Type);
    }

    for desc in [
        "Inner#",
        "shadow/Option#",
        "shadow/Box#",
        "OptClone#",
        "ArcClone#",
        "BoxDefault#",
        "EmptyDefault#",
        "ShadowOptClone#",
        "ShadowBoxDefault#",
    ] {
        add_sym(sym("app", desc), Kind::Type);
    }
    for (desc, kind) in [
        ("impl#[Inner][Clone]clone().", Kind::Method),
        ("impl#[Inner][Default]default().", Kind::StaticMethod),
        ("clone_option().", Kind::Function),
        ("clone_arc().", Kind::Function),
        ("default_box().", Kind::Function),
        ("default_empty().", Kind::Function),
        ("clone_shadow_option().", Kind::Function),
        ("default_shadow_box().", Kind::Function),
        ("main().", Kind::Function),
        // Derived impls (no definitions in SCIP!)
        ("impl#[OptClone][Clone]clone().", Kind::Method),
        ("impl#[ArcClone][Clone]clone().", Kind::Method),
        ("impl#[BoxDefault][Default]default().", Kind::StaticMethod),
        ("impl#[EmptyDefault][Default]default().", Kind::StaticMethod),
        ("impl#[ShadowOptClone][Clone]clone().", Kind::Method),
        (
            "impl#[ShadowBoxDefault][Default]default().",
            Kind::StaticMethod,
        ),
    ] {
        add_sym(sym("app", desc), kind);
    }

    let mut defs = vec![
        type_def(
            src,
            "app",
            "Inner",
            "pub struct Inner;",
            "pub struct Inner;",
        ),
        fn_def(
            src,
            "app",
            "impl#[Inner][Clone]clone().",
            "fn clone(&self) -> Self {",
            3,
        ),
        fn_def(
            src,
            "app",
            "impl#[Inner][Default]default().",
            "fn default() -> Self {",
            3,
        ),
        Def {
            symbol: sym("app", "shadow/Option#"),
            at: at(src, "pub struct Option<T>", 0, 11),
            range: Range {
                start: at(src, "pub struct Option<T>", 0, 0),
                end: at(src, "pub struct Option<T>(pub T);", 0, 28),
            },
        },
        Def {
            symbol: sym("app", "shadow/Box#"),
            at: at(src, "pub struct Box<T>", 0, 11),
            range: Range {
                start: at(src, "pub struct Box<T>", 0, 0),
                end: at(src, "pub struct Box<T>(pub T);", 0, 25),
            },
        },
        type_def(
            src,
            "app",
            "OptClone",
            "#[derive(Clone)]\npub struct OptClone",
            "Option<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "ArcClone",
            "#[derive(Clone)]\npub struct ArcClone",
            "Arc<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "BoxDefault",
            "#[derive(Default)]\npub struct BoxDefault",
            "Box<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "EmptyDefault",
            "#[derive(Default)]\npub struct EmptyDefault",
            "Vec<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "ShadowOptClone",
            "#[derive(Clone)]\npub struct ShadowOptClone",
            "shadow::Option<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "ShadowBoxDefault",
            "#[derive(Default)]\npub struct ShadowBoxDefault",
            "shadow::Box<Inner>,\n}",
        ),
        fn_def(src, "app", "clone_option().", "fn clone_option(", 3),
        fn_def(src, "app", "clone_arc().", "fn clone_arc(", 3),
        fn_def(src, "app", "default_box().", "fn default_box(", 3),
        fn_def(src, "app", "default_empty().", "fn default_empty(", 3),
        fn_def(
            src,
            "app",
            "clone_shadow_option().",
            "fn clone_shadow_option(",
            3,
        ),
        fn_def(
            src,
            "app",
            "default_shadow_box().",
            "fn default_shadow_box(",
            3,
        ),
        {
            let p = at(src, "fn main() {", 0, 0);
            let end_line = at(src, "fn definitely_active", 0, 0).line - 1;
            Def {
                symbol: sym("app", "main()."),
                at: Pos {
                    line: p.line,
                    col: p.col + 3,
                },
                range: Range {
                    start: Pos {
                        line: p.line,
                        col: 0,
                    },
                    end: Pos {
                        line: end_line,
                        col: 1,
                    },
                },
            }
        },
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let mut refs = vec![
        // Impl headers
        Ref {
            symbol: core_clone,
            at: at(src, "impl Clone for Inner", 0, 5),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "impl Clone for Inner", 0, 15),
        },
        Ref {
            symbol: core_default,
            at: at(src, "impl Default for Inner", 0, 5),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "impl Default for Inner", 0, 17),
        },
        // Field type refs (distinguishing core/alloc std symbols from workspace shadow::Option / shadow::Box!)
        Ref {
            symbol: core_option.clone(),
            at: at(src, "pub value: Option<Inner>,", 0, 11),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub value: Option<Inner>,", 0, 18),
        },
        Ref {
            symbol: alloc_arc,
            at: at(src, "pub value: Arc<Inner>,", 0, 11),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub value: Arc<Inner>,", 0, 15),
        },
        Ref {
            symbol: alloc_box,
            at: at(src, "pub value: Box<Inner>,", 0, 11),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub value: Box<Inner>,", 0, 15),
        },
        Ref {
            symbol: core_option,
            at: at(src, "pub opt: Option<Inner>,", 0, 9),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub opt: Option<Inner>,", 0, 16),
        },
        Ref {
            symbol: alloc_vec,
            at: at(src, "pub list: Vec<Inner>,", 0, 10),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub list: Vec<Inner>,", 0, 14),
        },
        Ref {
            symbol: sym("app", "shadow/Option#"),
            at: at(src, "shadow::Option<Inner>,", 0, 8),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "shadow::Option<Inner>,", 0, 15),
        },
        Ref {
            symbol: sym("app", "shadow/Box#"),
            at: at(src, "shadow::Box<Inner>,", 0, 8),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "shadow::Box<Inner>,", 0, 12),
        },
        // Derived calls
        Ref {
            symbol: sym("app", "impl#[OptClone][Clone]clone()."),
            at: at(src, "v.clone();", 0, 2),
        },
        Ref {
            symbol: sym("app", "impl#[ArcClone][Clone]clone()."),
            at: at(src, "v.clone();", 1, 2),
        },
        Ref {
            symbol: sym("app", "impl#[BoxDefault][Default]default()."),
            at: at(src, "BoxDefault::default()", 0, 12),
        },
        Ref {
            symbol: sym("app", "impl#[EmptyDefault][Default]default()."),
            at: at(src, "EmptyDefault::default()", 0, 14),
        },
        Ref {
            symbol: sym("app", "impl#[ShadowOptClone][Clone]clone()."),
            at: at(src, "v.clone();", 2, 2),
        },
        Ref {
            symbol: sym("app", "impl#[ShadowBoxDefault][Default]default()."),
            at: at(src, "ShadowBoxDefault::default()", 0, 18),
        },
        // Calls from main
        Ref {
            symbol: sym("app", "clone_option()."),
            at: at(src, "clone_option(&", 0, 0),
        },
        Ref {
            symbol: sym("app", "clone_arc()."),
            at: at(src, "clone_arc(&", 0, 0),
        },
        Ref {
            symbol: sym("app", "default_box()."),
            at: at(src, "default_box();", 0, 0),
        },
        Ref {
            symbol: sym("app", "default_empty()."),
            at: at(src, "default_empty();", 0, 0),
        },
        Ref {
            symbol: sym("app", "clone_shadow_option()."),
            at: at(src, "clone_shadow_option(&", 0, 0),
        },
        Ref {
            symbol: sym("app", "default_shadow_box()."),
            at: at(src, "default_shadow_box();", 0, 0),
        },
        // External Arc::new and constructor refs in main so they do not count as no_symbol
        Ref {
            symbol: "rust-analyzer cargo core 1.0.0 option/Option#Some#".into(),
            at: at(src, "Some(Inner)", 0, 0),
        },
        Ref {
            symbol: sym("app", "shadow/Option#"),
            at: at(src, "shadow::Option(Inner)", 0, 8),
        },
        Ref {
            symbol: "rust-analyzer cargo alloc 1.0.0 sync/impl#[`Arc<T>`]new().".into(),
            at: at(src, "Arc::new(", 0, 5),
        },
        // Intentionally NO symbol for `inactive_platform_call()` (inside `#[cfg(not(windows))]`)
        // and NO symbol for `mystery_call()` (un-gated).
    ];
    refs.sort_by_key(|r| r.at);

    let ws = Workspace {
        packages: vec![Package {
            name: "app".into(),
            dir: "crates/app".into(),
            description: None,
            targets: vec![Target {
                name: "app".into(),
                kind: vec!["bin".into()],
                src_path: "crates/app/src/main.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    let read = |p: &str| (p == "crates/app/src/main.rs").then(|| src.to_string());
    let (atlas, report) = atlas_extract::extract_with_mir(
        &Input {
            index: &Index {
                documents: vec![Document {
                    path: "crates/app/src/main.rs".into(),
                    defs,
                    refs,
                    locals: Vec::new(),
                    local_occ: Vec::new(),
                    local_info: HashMap::new(),
                }],
                symbols,
            },
            workspace: &ws,
            read: &read,
            repo: Repo {
                name: "wrapper-demo".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        },
        &Default::default(),
        &[MirUnit {
            package: "app".into(),
            target_name: "app".into(),
            root_file: "crates/app/src/main.rs".into(),
            text: include_str!("../fixtures/derive-3.mir").into(),
        }],
    );

    let has_edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .any(|e| e.from == from && e.to == to)
    };

    // Positive delegating std wrappers recover exact inner manual impl edges.
    assert!(has_edge(
        "app::clone_option",
        "app::<Inner as Clone>::clone"
    ));
    assert!(has_edge(
        "app::default_box",
        "app::<Inner as Default>::default"
    ));

    // Negative non-delegating std wrappers (Arc::clone, Option/Vec::default) emit NO inner edge.
    assert!(!has_edge("app::clone_arc", "app::<Inner as Clone>::clone"));
    assert!(!has_edge(
        "app::default_empty",
        "app::<Inner as Default>::default"
    ));

    // Type-identity controls: workspace `shadow::Option` and `shadow::Box` are NOT treated as
    // standard library wrappers and emit no inner edge.
    assert!(!has_edge(
        "app::clone_shadow_option",
        "app::<Inner as Clone>::clone"
    ));
    assert!(!has_edge(
        "app::default_shadow_box",
        "app::<Inner as Default>::default"
    ));

    let dc = &report.derived_calls;
    assert_eq!(dc.total, 6);
    assert_eq!(dc.resolved, 6);
    assert_eq!(dc.partial, 0);
    assert_eq!(dc.unresolved, 0);
    assert_eq!(dc.linked, 2); // OptClone, BoxDefault
    assert!(dc.unresolved_reasons.is_empty());

    // Raw SCIP vs post-resolution breakdown separates derived resolution and inactive cfg.
    let br = &report.unresolved_call_breakdown;
    assert_eq!(report.unresolved_calls, 10); // raw: 6 no_definition + 4 no_symbol
    assert_eq!(br.raw_no_definition, 6);
    assert_eq!(br.raw_no_definition_derived, 6);
    assert_eq!(br.raw_no_definition_other, 0);
    assert_eq!(br.derived_resolved, 6);
    assert_eq!(br.derived_remaining, 0);
    assert_eq!(br.no_symbol, 4);
    assert_eq!(br.no_symbol_inactive_cfg, 1);
    assert_eq!(br.no_symbol_unknown_cfg, 1);
    assert_eq!(br.no_symbol_other, 2);
    assert_eq!(br.remaining_after_derived, 4);
}
