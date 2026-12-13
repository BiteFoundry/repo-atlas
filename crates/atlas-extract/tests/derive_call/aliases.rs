use super::fixture::{at, fn_def, sym, type_def};
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Repo};
use std::collections::HashMap;

#[test]
fn derived_calls_disambiguate_modules_and_follow_compiler_resolved_aliases() {
    let src = r#"mod a {
    pub struct Dup;

    impl Default for Dup {
        fn default() -> Self {
            Dup
        }
    }
}

mod b {
    pub struct Dup;

    impl Default for Dup {
        fn default() -> Self {
            Dup
        }
    }
}

pub type DupAlias = a::Dup;

#[derive(Default)]
pub struct MacroGenerated;

#[derive(Default)]
pub struct UseA {
    pub d: a::Dup,
}

#[derive(Default)]
pub struct UseAlias {
    pub d: DupAlias,
}

#[derive(Default)]
pub struct UseMissing {
    pub m: MacroGenerated,
}

fn main() {
    let _ = UseA::default();
    let _ = UseAlias::default();
    let _ = UseMissing::default();
}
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
    let core_default: Sym = "rust-analyzer cargo core 1.0.0 default/Default#".into();
    add_sym(core_default.clone(), Kind::Trait);
    for s in [
        "a/Dup#",
        "b/Dup#",
        "DupAlias#",
        "MacroGenerated#",
        "UseA#",
        "UseAlias#",
        "UseMissing#",
    ] {
        add_sym(sym("app", s), Kind::Type);
    }
    add_sym(
        sym("app", "a/impl#[Dup][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(
        sym("app", "b/impl#[Dup][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(sym("app", "main()."), Kind::Function);
    for ty in ["UseA", "UseAlias", "UseMissing"] {
        add_sym(
            sym("app", &format!("impl#[{ty}][Default]default().")),
            Kind::StaticMethod,
        );
    }

    let dup_a_at = at(src, "pub struct Dup;", 0, 11);
    let dup_b_at = at(src, "pub struct Dup;", 1, 11);
    let alias_at = at(src, "pub type DupAlias", 0, 9);
    let fn_a_start = at(src, "fn default() -> Self {", 0, 0);
    let fn_b_start = at(src, "fn default() -> Self {", 1, 0);

    let mut defs = vec![
        Def {
            symbol: sym("app", "a/Dup#"),
            at: dup_a_at,
            range: Range {
                start: Pos {
                    line: dup_a_at.line,
                    col: 0,
                },
                end: Pos {
                    line: dup_a_at.line,
                    col: 19,
                },
            },
        },
        Def {
            symbol: sym("app", "a/impl#[Dup][Default]default()."),
            at: Pos {
                line: fn_a_start.line,
                col: fn_a_start.col + 3,
            },
            range: Range {
                start: Pos {
                    line: fn_a_start.line,
                    col: 0,
                },
                end: Pos {
                    line: fn_a_start.line + 2,
                    col: 9,
                },
            },
        },
        Def {
            symbol: sym("app", "b/Dup#"),
            at: dup_b_at,
            range: Range {
                start: Pos {
                    line: dup_b_at.line,
                    col: 0,
                },
                end: Pos {
                    line: dup_b_at.line,
                    col: 19,
                },
            },
        },
        Def {
            symbol: sym("app", "b/impl#[Dup][Default]default()."),
            at: Pos {
                line: fn_b_start.line,
                col: fn_b_start.col + 3,
            },
            range: Range {
                start: Pos {
                    line: fn_b_start.line,
                    col: 0,
                },
                end: Pos {
                    line: fn_b_start.line + 2,
                    col: 9,
                },
            },
        },
        Def {
            symbol: sym("app", "DupAlias#"),
            at: alias_at,
            range: Range {
                start: Pos {
                    line: alias_at.line,
                    col: 0,
                },
                end: Pos {
                    line: alias_at.line,
                    col: 27,
                },
            },
        },
        type_def(
            src,
            "app",
            "MacroGenerated",
            "pub struct MacroGenerated;",
            "pub struct MacroGenerated;",
        ),
        type_def(
            src,
            "app",
            "UseA",
            "#[derive(Default)]\npub struct UseA",
            "    pub d: a::Dup,\n}",
        ),
        type_def(
            src,
            "app",
            "UseAlias",
            "#[derive(Default)]\npub struct UseAlias",
            "    pub d: DupAlias,\n}",
        ),
        type_def(
            src,
            "app",
            "UseMissing",
            "#[derive(Default)]\npub struct UseMissing",
            "    pub m: MacroGenerated,\n}",
        ),
        fn_def(src, "app", "main().", "fn main() {", 3),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let mut refs = vec![
        Ref {
            symbol: core_default.clone(),
            at: at(src, "impl Default for Dup", 0, 5),
        },
        Ref {
            symbol: sym("app", "a/Dup#"),
            at: at(src, "impl Default for Dup", 0, 17),
        },
        Ref {
            symbol: core_default,
            at: at(src, "impl Default for Dup", 1, 5),
        },
        Ref {
            symbol: sym("app", "b/Dup#"),
            at: at(src, "impl Default for Dup", 1, 17),
        },
        Ref {
            symbol: sym("app", "a/Dup#"),
            at: at(src, "pub d: a::Dup,", 0, 10),
        },
        Ref {
            symbol: sym("app", "DupAlias#"),
            at: at(src, "pub d: DupAlias,", 0, 7),
        },
        Ref {
            symbol: sym("app", "MacroGenerated#"),
            at: at(src, "pub m: MacroGenerated,", 0, 7),
        },
        Ref {
            symbol: sym("app", "impl#[UseA][Default]default()."),
            at: at(src, "UseA::default()", 0, 6),
        },
        Ref {
            symbol: sym("app", "impl#[UseAlias][Default]default()."),
            at: at(src, "UseAlias::default()", 0, 10),
        },
        Ref {
            symbol: sym("app", "impl#[UseMissing][Default]default()."),
            at: at(src, "UseMissing::default()", 0, 12),
        },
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
                name: "derive-mod-demo".into(),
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
            text: include_str!("../fixtures/derive-2.mir").into(),
        }],
    );

    assert!(
        atlas
            .base
            .edges
            .iter()
            .any(|e| e.from == "app::main" && e.to == "app::a::<Dup as Default>::default")
    );
    assert!(
        !atlas
            .base
            .edges
            .iter()
            .any(|e| e.to == "app::b::<Dup as Default>::default")
    );
    assert_eq!(report.derived_calls.total, 3);
    assert_eq!(report.derived_calls.resolved, 3);
    assert_eq!(report.derived_calls.partial, 0);
    assert_eq!(report.derived_calls.unresolved, 0);
    assert!(report.derived_calls.unresolved_reasons.is_empty());
}
