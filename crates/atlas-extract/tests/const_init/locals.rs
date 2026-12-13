use super::fixture::{at, fn_def, item_def, sym};
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use std::collections::{HashMap, HashSet};

#[test]
fn function_local_consts_statics_aliases_and_nested_fns_respect_lexical_scope() {
    let src = r#"const GLOBAL_USED: fn() = global_used_cb;
const GLOBAL_UNUSED: fn() = global_unused_cb;
const TABLE: fn() = global_table_cb;

fn global_used_cb() {
}

fn global_unused_cb() {
}

fn global_table_cb() {
}

fn local_used_cb() {
}

fn local_unused_cb() {
}

fn local_static_used_cb() {
}

fn local_static_unused_cb() {
}

fn nested_used_leaf() {
}

fn nested_unused_leaf() {
}

fn outer_block_cb() {
}

fn inner_unused_cb() {
}

fn local_table_cb() {
}

fn subblock_unused_cb() {
}

fn other_local_unused_cb() {
}

fn anon_unused_cb() {
}

fn use_global_table() {
    {
        const TABLE: fn() = subblock_unused_cb;
    }
    let _ = TABLE;
}

fn use_local_table() {
    const TABLE: fn() = local_table_cb;
    let _ = TABLE;
}

fn unused_other_local_table() {
    const TABLE: fn() = other_local_unused_cb;
}

fn main() {
    const LOCAL_USED: [fn(); 1] = [local_used_cb];
    const LOCAL_UNUSED: [fn(); 1] = [local_unused_cb];
    const LOCAL_ALIAS_USED: fn() = GLOBAL_USED;
    const LOCAL_ALIAS_UNUSED: fn() = GLOBAL_UNUSED;
    static STATIC_USED: fn() = local_static_used_cb;
    static STATIC_UNUSED: fn() = local_static_unused_cb;
    const WITH_FN_USED: fn() = {
        fn helper_used() {
            nested_used_leaf();
        }
        helper_used
    };
    const WITH_FN_UNUSED: fn() = {
        fn helper_unused() {
            nested_unused_leaf();
        }
        helper_unused
    };
    const OUTER_BLOCK_CONST: fn() = {
        const INNER_UNUSED: fn() = inner_unused_cb;
        outer_block_cb
    };
    const _: fn() = anon_unused_cb;

    let _ = LOCAL_USED;
    let _ = LOCAL_ALIAS_USED;
    let _ = STATIC_USED;
    let _ = WITH_FN_USED;
    let _ = OUTER_BLOCK_CONST;
    use_global_table();
    use_local_table();
    unused_other_local_table();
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

    for f in [
        "global_used_cb",
        "global_unused_cb",
        "global_table_cb",
        "local_used_cb",
        "local_unused_cb",
        "local_static_used_cb",
        "local_static_unused_cb",
        "nested_used_leaf",
        "nested_unused_leaf",
        "outer_block_cb",
        "inner_unused_cb",
        "local_table_cb",
        "subblock_unused_cb",
        "other_local_unused_cb",
        "anon_unused_cb",
        "use_global_table",
        "use_local_table",
        "unused_other_local_table",
        "helper_used",
        "helper_unused",
        "main",
    ] {
        add_sym(sym("local-demo", &format!("{f}().")), Kind::Function);
    }

    for (name, kind) in [
        ("GLOBAL_USED.", Kind::Constant),
        ("GLOBAL_UNUSED.", Kind::Constant),
        ("TABLE.", Kind::Constant),
        ("LOCAL_USED.", Kind::Constant),
        ("LOCAL_UNUSED.", Kind::Constant),
        ("LOCAL_ALIAS_USED.", Kind::Constant),
        ("LOCAL_ALIAS_UNUSED.", Kind::Constant),
        ("STATIC_USED.", Kind::Static),
        ("STATIC_UNUSED.", Kind::Static),
        ("WITH_FN_USED.", Kind::Constant),
        ("WITH_FN_UNUSED.", Kind::Constant),
        ("OUTER_BLOCK_CONST.", Kind::Constant),
        ("INNER_UNUSED.", Kind::Constant),
    ] {
        add_sym(sym("local-demo", name), kind);
    }

    let nested_fn_def = |name: &str| {
        let needle = format!("        fn {name}() {{");
        let start = at(src, &needle, 0, 0);
        let from = src.find(&needle).expect(name);
        let close = from + src[from..].find("        }\n").expect("end") + 9;
        let end_line = src[..close].matches('\n').count() as u32;
        let end_col = (close - src[..close].rfind('\n').map_or(0, |j| j + 1)) as u32;
        Def {
            symbol: sym("local-demo", &format!("{name}().")),
            at: Pos {
                line: start.line,
                col: 11,
            },
            range: Range {
                start: Pos {
                    line: start.line,
                    col: 8,
                },
                end: Pos {
                    line: end_line,
                    col: end_col,
                },
            },
        }
    };

    let main_def = {
        let start = at(src, "fn main() {", 0, 0);
        let end_line = (src.lines().count() - 1) as u32;
        Def {
            symbol: sym("local-demo", "main()."),
            at: Pos {
                line: start.line,
                col: 3,
            },
            range: Range {
                start: Pos {
                    line: start.line,
                    col: 0,
                },
                end: Pos {
                    line: end_line,
                    col: 1,
                },
            },
        }
    };
    let use_global_def = {
        let start = at(src, "fn use_global_table() {", 0, 0);
        let from = src.find("fn use_global_table() {").expect("use_global");
        let close = from + src[from..].find("\n}\n").expect("end") + 2;
        let end_line = src[..close].matches('\n').count() as u32;
        Def {
            symbol: sym("local-demo", "use_global_table()."),
            at: Pos {
                line: start.line,
                col: 3,
            },
            range: Range {
                start: Pos {
                    line: start.line,
                    col: 0,
                },
                end: Pos {
                    line: end_line,
                    col: 1,
                },
            },
        }
    };

    let mut defs = vec![
        item_def(
            src,
            "local-demo",
            "",
            "GLOBAL_USED",
            "const GLOBAL_USED",
            6,
            ";",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "GLOBAL_UNUSED",
            "const GLOBAL_UNUSED",
            6,
            ";",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "TABLE",
            "const TABLE: fn() = global_table_cb;",
            6,
            ";",
        ),
        fn_def(src, "local-demo", "", "global_used_cb", None),
        fn_def(src, "local-demo", "", "global_unused_cb", None),
        fn_def(src, "local-demo", "", "global_table_cb", None),
        fn_def(src, "local-demo", "", "local_used_cb", None),
        fn_def(src, "local-demo", "", "local_unused_cb", None),
        fn_def(src, "local-demo", "", "local_static_used_cb", None),
        fn_def(src, "local-demo", "", "local_static_unused_cb", None),
        fn_def(src, "local-demo", "", "nested_used_leaf", None),
        fn_def(src, "local-demo", "", "nested_unused_leaf", None),
        fn_def(src, "local-demo", "", "outer_block_cb", None),
        fn_def(src, "local-demo", "", "inner_unused_cb", None),
        fn_def(src, "local-demo", "", "local_table_cb", None),
        fn_def(src, "local-demo", "", "subblock_unused_cb", None),
        fn_def(src, "local-demo", "", "other_local_unused_cb", None),
        fn_def(src, "local-demo", "", "anon_unused_cb", None),
        use_global_def,
        item_def(
            src,
            "local-demo",
            "",
            "TABLE",
            "const TABLE: fn() = subblock_unused_cb;",
            6,
            ";",
        ),
        fn_def(src, "local-demo", "", "use_local_table", None),
        item_def(
            src,
            "local-demo",
            "",
            "TABLE",
            "const TABLE: fn() = local_table_cb;",
            6,
            ";",
        ),
        fn_def(src, "local-demo", "", "unused_other_local_table", None),
        item_def(
            src,
            "local-demo",
            "",
            "TABLE",
            "const TABLE: fn() = other_local_unused_cb;",
            6,
            ";",
        ),
        main_def,
        item_def(
            src,
            "local-demo",
            "",
            "LOCAL_USED",
            "const LOCAL_USED",
            6,
            "];",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "LOCAL_UNUSED",
            "const LOCAL_UNUSED",
            6,
            "];",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "LOCAL_ALIAS_USED",
            "const LOCAL_ALIAS_USED",
            6,
            ";",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "LOCAL_ALIAS_UNUSED",
            "const LOCAL_ALIAS_UNUSED",
            6,
            ";",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "STATIC_USED",
            "static STATIC_USED",
            7,
            ";",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "STATIC_UNUSED",
            "static STATIC_UNUSED",
            7,
            ";",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "WITH_FN_USED",
            "const WITH_FN_USED",
            6,
            "    };",
        ),
        nested_fn_def("helper_used"),
        item_def(
            src,
            "local-demo",
            "",
            "WITH_FN_UNUSED",
            "const WITH_FN_UNUSED",
            6,
            "    };",
        ),
        nested_fn_def("helper_unused"),
        item_def(
            src,
            "local-demo",
            "",
            "OUTER_BLOCK_CONST",
            "const OUTER_BLOCK_CONST",
            6,
            "    };",
        ),
        item_def(
            src,
            "local-demo",
            "",
            "INNER_UNUSED",
            "const INNER_UNUSED",
            6,
            ";",
        ),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let mut refs = vec![
        // Global consts
        Ref {
            symbol: sym("local-demo", "global_used_cb()."),
            at: at(src, "= global_used_cb;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "global_unused_cb()."),
            at: at(src, "= global_unused_cb;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "global_table_cb()."),
            at: at(src, "= global_table_cb;", 0, 2),
        },
        // Shadowing TABLE in functions (all share SCIP symbol `TABLE.` as rust-analyzer emits)
        Ref {
            symbol: sym("local-demo", "subblock_unused_cb()."),
            at: at(src, "= subblock_unused_cb;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "TABLE."),
            at: at(src, "let _ = TABLE;", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "local_table_cb()."),
            at: at(src, "= local_table_cb;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "TABLE."),
            at: at(src, "let _ = TABLE;", 1, 8),
        },
        Ref {
            symbol: sym("local-demo", "other_local_unused_cb()."),
            at: at(src, "= other_local_unused_cb;", 0, 2),
        },
        // Local const/static initializers inside main
        Ref {
            symbol: sym("local-demo", "local_used_cb()."),
            at: at(src, "[local_used_cb]", 0, 1),
        },
        Ref {
            symbol: sym("local-demo", "local_unused_cb()."),
            at: at(src, "[local_unused_cb]", 0, 1),
        },
        Ref {
            symbol: sym("local-demo", "GLOBAL_USED."),
            at: at(src, "= GLOBAL_USED;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "GLOBAL_UNUSED."),
            at: at(src, "= GLOBAL_UNUSED;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "local_static_used_cb()."),
            at: at(src, "= local_static_used_cb;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "local_static_unused_cb()."),
            at: at(src, "= local_static_unused_cb;", 0, 2),
        },
        // Nested fns inside local consts
        Ref {
            symbol: sym("local-demo", "nested_used_leaf()."),
            at: at(src, "nested_used_leaf();", 0, 0),
        },
        Ref {
            symbol: sym("local-demo", "helper_used()."),
            at: at(src, "        helper_used\n", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "nested_unused_leaf()."),
            at: at(src, "nested_unused_leaf();", 0, 0),
        },
        Ref {
            symbol: sym("local-demo", "helper_unused()."),
            at: at(src, "        helper_unused\n", 0, 8),
        },
        // Nested const inside local const + unnamed const _
        Ref {
            symbol: sym("local-demo", "inner_unused_cb()."),
            at: at(src, "= inner_unused_cb;", 0, 2),
        },
        Ref {
            symbol: sym("local-demo", "outer_block_cb()."),
            at: at(src, "        outer_block_cb\n", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "anon_unused_cb()."),
            at: at(src, "= anon_unused_cb;", 0, 2),
        },
        // Actual reads and calls in main
        Ref {
            symbol: sym("local-demo", "LOCAL_USED."),
            at: at(src, "let _ = LOCAL_USED;", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "LOCAL_ALIAS_USED."),
            at: at(src, "let _ = LOCAL_ALIAS_USED;", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "STATIC_USED."),
            at: at(src, "let _ = STATIC_USED;", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "WITH_FN_USED."),
            at: at(src, "let _ = WITH_FN_USED;", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "OUTER_BLOCK_CONST."),
            at: at(src, "let _ = OUTER_BLOCK_CONST;", 0, 8),
        },
        Ref {
            symbol: sym("local-demo", "use_global_table()."),
            at: at(src, "use_global_table();", 0, 0),
        },
        Ref {
            symbol: sym("local-demo", "use_local_table()."),
            at: at(src, "use_local_table();", 0, 0),
        },
        Ref {
            symbol: sym("local-demo", "unused_other_local_table()."),
            at: at(src, "unused_other_local_table();", 0, 0),
        },
    ];
    refs.sort_by_key(|r| r.at);

    let ws = Workspace {
        packages: vec![Package {
            name: "local-demo".into(),
            dir: "crates/local-demo".into(),
            description: None,
            targets: vec![Target {
                name: "local-demo".into(),
                kind: vec!["bin".into()],
                src_path: "crates/local-demo/src/main.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    let read = |p: &str| (p == "crates/local-demo/src/main.rs").then(|| src.to_string());
    let (atlas, report) = atlas_extract::extract(&Input {
        index: &Index {
            documents: vec![Document {
                path: "crates/local-demo/src/main.rs".into(),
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
            name: "local-demo".into(),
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
    });

    let val = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(val.ok(), "{:?}", val.errors);

    let find_edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
    };

    // Used local consts, aliases, statics, nested fn in used const, and shadowed TABLE
    for (from, to, via) in [
        (
            "local_demo::main",
            "local_demo::local_used_cb",
            "const LOCAL_USED",
        ),
        (
            "local_demo::main",
            "local_demo::global_used_cb",
            "const LOCAL_ALIAS_USED → const GLOBAL_USED",
        ),
        (
            "local_demo::main",
            "local_demo::local_static_used_cb",
            "static STATIC_USED",
        ),
        (
            "local_demo::main",
            "local_demo::helper_used",
            "const WITH_FN_USED",
        ),
        (
            "local_demo::main",
            "local_demo::outer_block_cb",
            "const OUTER_BLOCK_CONST",
        ),
        (
            "local_demo::use_global_table",
            "local_demo::global_table_cb",
            "const TABLE",
        ),
        (
            "local_demo::use_local_table",
            "local_demo::local_table_cb",
            "const TABLE",
        ),
    ] {
        let e = find_edge(from, to).unwrap_or_else(|| panic!("missing edge {from} -> {to}"));
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, Some(Confidence::Inferred));
        assert_eq!(e.via.as_deref(), Some(via));
    }

    // Nested fn bodies still own their own direct calls
    for (from, to) in [
        ("local_demo::helper_used", "local_demo::nested_used_leaf"),
        (
            "local_demo::helper_unused",
            "local_demo::nested_unused_leaf",
        ),
    ] {
        let e =
            find_edge(from, to).unwrap_or_else(|| panic!("missing nested fn edge {from} -> {to}"));
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, None);
        assert_eq!(e.via, None);
    }

    // Unused local tables, aliases, statics, nested unused const, anon const _, and unused shadow
    // must NOT be attributed to their containing function.
    for (from, to) in [
        ("local_demo::main", "local_demo::local_unused_cb"),
        ("local_demo::main", "local_demo::global_unused_cb"),
        ("local_demo::main", "local_demo::local_static_unused_cb"),
        ("local_demo::main", "local_demo::helper_unused"),
        ("local_demo::main", "local_demo::inner_unused_cb"),
        ("local_demo::main", "local_demo::anon_unused_cb"),
        (
            "local_demo::use_global_table",
            "local_demo::subblock_unused_cb",
        ),
        ("local_demo::use_local_table", "local_demo::global_table_cb"),
        (
            "local_demo::unused_other_local_table",
            "local_demo::other_local_unused_cb",
        ),
    ] {
        assert!(
            find_edge(from, to).is_none(),
            "unexpected edge {from} -> {to}"
        );
    }

    let history = atlas_model::History::new(&atlas);
    let view = atlas_engine::View::new(history.snapshot(0));
    let unreached: HashSet<&str> = view.unreached().nowhere.into_iter().collect();

    for must_reach in [
        "local_demo::local_used_cb",
        "local_demo::global_used_cb",
        "local_demo::local_static_used_cb",
        "local_demo::helper_used",
        "local_demo::nested_used_leaf",
        "local_demo::outer_block_cb",
        "local_demo::global_table_cb",
        "local_demo::local_table_cb",
    ] {
        assert!(
            !unreached.contains(must_reach),
            "{must_reach} should be reached from bin:local-demo"
        );
    }

    for must_stay_unreached in [
        "local_demo::local_unused_cb",
        "local_demo::global_unused_cb",
        "local_demo::local_static_unused_cb",
        "local_demo::helper_unused",
        "local_demo::nested_unused_leaf",
        "local_demo::inner_unused_cb",
        "local_demo::subblock_unused_cb",
        "local_demo::other_local_unused_cb",
        "local_demo::anon_unused_cb",
    ] {
        assert!(
            unreached.contains(must_stay_unreached),
            "{must_stay_unreached} must stay unreached from bin:local-demo"
        );
    }

    let inferred_count = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.conf == Some(Confidence::Inferred))
        .count();
    assert_eq!(report.inferred_edges, inferred_count);
}
