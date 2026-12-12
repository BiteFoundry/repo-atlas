//! Regression tests for D1: functions reading `const` and `static` items reach the functions
//! referenced in their initializers (including transitive const chains), while unused tables and
//! same-named constants in other modules do not create spurious production edges.
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use std::collections::{HashMap, HashSet};

const UI_COMMON: &str = r#"fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn decode_wide_null(wide: &[u16]) -> String {
    String::from_utf16_lossy(wide)
}

pub fn copy_text_to_clipboard(text: &str) -> bool {
    let _ = to_wide_null(text);
    true
}

pub fn read_text_from_clipboard() -> Option<String> {
    Some(decode_wide_null(&[]))
}

pub fn unused_copy(_text: &str) -> bool {
    unused_helper();
    false
}

pub fn unused_read() -> Option<String> {
    None
}

fn unused_helper() {
}
"#;

const RUNNER: &str = r#"use ui_common::{copy_text_to_clipboard, read_text_from_clipboard, unused_copy, unused_read};

struct ClipboardFns {
    copy: fn(&str) -> bool,
    read: fn() -> Option<String>,
}

const SYSTEM_CLIPBOARD: ClipboardFns = ClipboardFns {
    copy: copy_text_to_clipboard,
    read: read_text_from_clipboard,
};

const UNUSED_CLIPBOARD: ClipboardFns = ClipboardFns {
    copy: unused_copy,
    read: unused_read,
};

const INNER_CB: fn() = chained_leaf;
const OUTER_CB: fn() = INNER_CB;

const CYC_A: fn() = {
    let _ = CYC_B;
    cyc_leaf
};
const CYC_B: fn() = CYC_A;

struct Hooks {
    on_event: fn(),
}

static STATIC_HOOKS: Hooks = Hooks {
    on_event: static_handler,
};

static UNUSED_STATIC: Hooks = Hooks {
    on_event: unused_static_handler,
};

mod alpha {
    pub const TABLE: fn() = cb_alpha;

    pub fn cb_alpha() {
    }
}

mod beta {
    pub const TABLE: fn() = cb_beta;

    pub fn cb_beta() {
    }
}

fn chained_leaf() {
}

fn cyc_leaf() {
}

fn static_handler() {
}

fn unused_static_handler() {
}

fn inline_value_cb() {
}

fn test_only_target() {
}

fn use_fn(f: fn()) {
    f();
}

fn apply_action() {
    let _ = SYSTEM_CLIPBOARD;
}

fn run_inline() {
    use_fn(inline_value_cb);
}

fn main() {
    apply_action();
    let _ = OUTER_CB;
    let _ = CYC_A;
    let _ = STATIC_HOOKS.on_event;
    let _ = alpha::TABLE;
    run_inline();
}

#[cfg(test)]
mod tests {
    const TEST_TABLE: fn() = crate::test_only_target;

    #[test]
    fn uses_test_const() {
        let _ = TEST_TABLE;
    }
}
"#;

fn at(src: &str, needle: &str, n: usize, skip: u32) -> Pos {
    let i = src.match_indices(needle).nth(n).expect(needle).0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> Sym {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}").into()
}

fn fn_def(src: &str, pkg: &str, prefix: &str, name: &str, with_attr: Option<&str>) -> Def {
    let needle = format!("fn {name}(");
    let fn_pos = at(src, &needle, 0, 0);
    let from = src.match_indices(&needle).next().expect(name).0;
    let close = from + src[from..].find("}\n").expect("end");
    let end_line = src[..close].matches('\n').count() as u32;
    let end_col = (close - src[..close].rfind('\n').map_or(0, |j| j + 1)) as u32 + 1;
    let start_line = match with_attr {
        Some(attr) => {
            let before = &src[..from];
            let a = before.rfind(attr).expect(attr);
            src[..a].matches('\n').count() as u32
        }
        None => fn_pos.line,
    };
    Def {
        symbol: sym(pkg, &format!("{prefix}{name}().")),
        at: Pos {
            line: fn_pos.line,
            col: fn_pos.col + 3,
        },
        range: Range {
            start: Pos {
                line: start_line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: end_col,
            },
        },
    }
}

fn item_def(
    src: &str,
    pkg: &str,
    prefix: &str,
    name: &str,
    needle: &str,
    skip: u32,
    end_needle: &str,
) -> Def {
    let p = at(src, needle, 0, skip);
    let from = src.find(needle).expect(needle);
    let end_i = from + src[from..].find(end_needle).expect(end_needle) + end_needle.len();
    let end_line = src[..end_i].matches('\n').count() as u32;
    let end_col = (end_i - src[..end_i].rfind('\n').map_or(0, |j| j + 1)) as u32;
    Def {
        symbol: sym(pkg, &format!("{prefix}{name}.")),
        at: p,
        range: Range {
            start: Pos {
                line: p.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: end_col,
            },
        },
    }
}

fn mod_def(src: &str, pkg: &str, name: &str) -> Def {
    let start = at(src, "#[cfg(test)]", 0, 0);
    let mod_pos = at(src, &format!("mod {name}"), 0, 4);
    let end_line = (src.lines().count() - 1) as u32;
    Def {
        symbol: sym(pkg, &format!("{name}/")),
        at: mod_pos,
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
}

fn build() -> (atlas_model::Atlas, atlas_extract::BuildReport) {
    let mut symbols = HashMap::new();
    let mut add_sym = |s: Sym, kind: Kind, sig: Option<&str>| {
        symbols.insert(
            s,
            Info {
                kind,
                doc: None,
                sig: sig.map(String::from),
            },
        );
    };

    for f in [
        "to_wide_null",
        "decode_wide_null",
        "copy_text_to_clipboard",
        "read_text_from_clipboard",
        "unused_copy",
        "unused_read",
        "unused_helper",
    ] {
        add_sym(sym("ui-common", &format!("{f}().")), Kind::Function, None);
    }

    for f in [
        "alpha/cb_alpha",
        "beta/cb_beta",
        "chained_leaf",
        "cyc_leaf",
        "static_handler",
        "unused_static_handler",
        "inline_value_cb",
        "test_only_target",
        "use_fn",
        "apply_action",
        "run_inline",
        "main",
        "tests/uses_test_const",
    ] {
        add_sym(sym("runner", &format!("{f}().")), Kind::Function, None);
    }
    add_sym(sym("runner", "tests/"), Kind::Module, None);

    for (name, kind, sig) in [
        (
            "SYSTEM_CLIPBOARD.",
            Kind::Constant,
            "const SYSTEM_CLIPBOARD: ClipboardFns",
        ),
        (
            "UNUSED_CLIPBOARD.",
            Kind::Constant,
            "const UNUSED_CLIPBOARD: ClipboardFns",
        ),
        ("INNER_CB.", Kind::Constant, "const INNER_CB: fn()"),
        ("OUTER_CB.", Kind::Constant, "const OUTER_CB: fn()"),
        ("CYC_A.", Kind::Constant, "const CYC_A: fn()"),
        ("CYC_B.", Kind::Constant, "const CYC_B: fn()"),
        ("STATIC_HOOKS.", Kind::Static, "static STATIC_HOOKS: Hooks"),
        (
            "UNUSED_STATIC.",
            Kind::Static,
            "static UNUSED_STATIC: Hooks",
        ),
        ("alpha/TABLE.", Kind::Constant, "pub const TABLE: fn()"),
        ("beta/TABLE.", Kind::Constant, "pub const TABLE: fn()"),
        (
            "tests/TEST_TABLE.",
            Kind::Constant,
            "const TEST_TABLE: fn()",
        ),
    ] {
        add_sym(sym("runner", name), kind, Some(sig));
    }

    let mut ui_defs = vec![
        fn_def(UI_COMMON, "ui-common", "", "to_wide_null", None),
        fn_def(UI_COMMON, "ui-common", "", "decode_wide_null", None),
        fn_def(UI_COMMON, "ui-common", "", "copy_text_to_clipboard", None),
        fn_def(UI_COMMON, "ui-common", "", "read_text_from_clipboard", None),
        fn_def(UI_COMMON, "ui-common", "", "unused_copy", None),
        fn_def(UI_COMMON, "ui-common", "", "unused_read", None),
        fn_def(UI_COMMON, "ui-common", "", "unused_helper", None),
    ];
    ui_defs.sort_by_key(|d| (d.range.start, d.at));
    let mut ui_refs = vec![
        Ref {
            symbol: sym("ui-common", "to_wide_null()."),
            at: at(UI_COMMON, "to_wide_null(text)", 0, 0),
        },
        Ref {
            symbol: sym("ui-common", "decode_wide_null()."),
            at: at(UI_COMMON, "decode_wide_null(&[])", 0, 0),
        },
        Ref {
            symbol: sym("ui-common", "unused_helper()."),
            at: at(UI_COMMON, "unused_helper();", 0, 0),
        },
    ];
    ui_refs.sort_by_key(|r| r.at);

    let mut runner_defs = vec![
        item_def(
            RUNNER,
            "runner",
            "",
            "SYSTEM_CLIPBOARD",
            "const SYSTEM_CLIPBOARD",
            6,
            "};",
        ),
        item_def(
            RUNNER,
            "runner",
            "",
            "UNUSED_CLIPBOARD",
            "const UNUSED_CLIPBOARD",
            6,
            "};",
        ),
        item_def(RUNNER, "runner", "", "INNER_CB", "const INNER_CB", 6, ";"),
        item_def(RUNNER, "runner", "", "OUTER_CB", "const OUTER_CB", 6, ";"),
        item_def(RUNNER, "runner", "", "CYC_A", "const CYC_A", 6, "};"),
        item_def(RUNNER, "runner", "", "CYC_B", "const CYC_B", 6, ";"),
        item_def(
            RUNNER,
            "runner",
            "",
            "STATIC_HOOKS",
            "static STATIC_HOOKS",
            7,
            "};",
        ),
        item_def(
            RUNNER,
            "runner",
            "",
            "UNUSED_STATIC",
            "static UNUSED_STATIC",
            7,
            "};",
        ),
        item_def(
            RUNNER,
            "runner",
            "alpha/",
            "TABLE",
            "pub const TABLE: fn() = cb_alpha;",
            10,
            ";",
        ),
        fn_def(RUNNER, "runner", "alpha/", "cb_alpha", None),
        item_def(
            RUNNER,
            "runner",
            "beta/",
            "TABLE",
            "pub const TABLE: fn() = cb_beta;",
            10,
            ";",
        ),
        fn_def(RUNNER, "runner", "beta/", "cb_beta", None),
        fn_def(RUNNER, "runner", "", "chained_leaf", None),
        fn_def(RUNNER, "runner", "", "cyc_leaf", None),
        fn_def(RUNNER, "runner", "", "static_handler", None),
        fn_def(RUNNER, "runner", "", "unused_static_handler", None),
        fn_def(RUNNER, "runner", "", "inline_value_cb", None),
        fn_def(RUNNER, "runner", "", "test_only_target", None),
        fn_def(RUNNER, "runner", "", "use_fn", None),
        fn_def(RUNNER, "runner", "", "apply_action", None),
        fn_def(RUNNER, "runner", "", "run_inline", None),
        fn_def(RUNNER, "runner", "", "main", None),
        mod_def(RUNNER, "runner", "tests"),
        item_def(
            RUNNER,
            "runner",
            "tests/",
            "TEST_TABLE",
            "const TEST_TABLE",
            6,
            ";",
        ),
        fn_def(
            RUNNER,
            "runner",
            "tests/",
            "uses_test_const",
            Some("#[test]"),
        ),
    ];
    runner_defs.sort_by_key(|d| (d.range.start, d.at));

    let mut runner_refs = vec![
        // Inside SYSTEM_CLIPBOARD
        Ref {
            symbol: sym("ui-common", "copy_text_to_clipboard()."),
            at: at(RUNNER, "copy: copy_text_to_clipboard,", 0, 6),
        },
        Ref {
            symbol: sym("ui-common", "read_text_from_clipboard()."),
            at: at(RUNNER, "read: read_text_from_clipboard,", 0, 6),
        },
        // Inside UNUSED_CLIPBOARD
        Ref {
            symbol: sym("ui-common", "unused_copy()."),
            at: at(RUNNER, "copy: unused_copy,", 0, 6),
        },
        Ref {
            symbol: sym("ui-common", "unused_read()."),
            at: at(RUNNER, "read: unused_read,", 0, 6),
        },
        // Chained consts
        Ref {
            symbol: sym("runner", "chained_leaf()."),
            at: at(RUNNER, "= chained_leaf;", 0, 2),
        },
        Ref {
            symbol: sym("runner", "INNER_CB."),
            at: at(RUNNER, "= INNER_CB;", 0, 2),
        },
        // Cyclic consts
        Ref {
            symbol: sym("runner", "CYC_B."),
            at: at(RUNNER, "let _ = CYC_B;", 0, 8),
        },
        Ref {
            symbol: sym("runner", "cyc_leaf()."),
            at: at(RUNNER, "    cyc_leaf\n};", 0, 4),
        },
        Ref {
            symbol: sym("runner", "CYC_A."),
            at: at(RUNNER, "= CYC_A;", 0, 2),
        },
        // Statics
        Ref {
            symbol: sym("runner", "static_handler()."),
            at: at(RUNNER, "on_event: static_handler,", 0, 10),
        },
        Ref {
            symbol: sym("runner", "unused_static_handler()."),
            at: at(RUNNER, "on_event: unused_static_handler,", 0, 10),
        },
        // Same-named module consts
        Ref {
            symbol: sym("runner", "alpha/cb_alpha()."),
            at: at(RUNNER, "= cb_alpha;", 0, 2),
        },
        Ref {
            symbol: sym("runner", "beta/cb_beta()."),
            at: at(RUNNER, "= cb_beta;", 0, 2),
        },
        // Functions
        Ref {
            symbol: sym("runner", "SYSTEM_CLIPBOARD."),
            at: at(RUNNER, "let _ = SYSTEM_CLIPBOARD;", 0, 8),
        },
        Ref {
            symbol: sym("runner", "use_fn()."),
            at: at(RUNNER, "use_fn(inline_value_cb);", 0, 0),
        },
        Ref {
            symbol: sym("runner", "inline_value_cb()."),
            at: at(RUNNER, "use_fn(inline_value_cb);", 0, 7),
        },
        Ref {
            symbol: sym("runner", "apply_action()."),
            at: at(RUNNER, "apply_action();", 0, 0),
        },
        Ref {
            symbol: sym("runner", "OUTER_CB."),
            at: at(RUNNER, "let _ = OUTER_CB;", 0, 8),
        },
        Ref {
            symbol: sym("runner", "CYC_A."),
            at: at(RUNNER, "let _ = CYC_A;", 0, 8),
        },
        Ref {
            symbol: sym("runner", "STATIC_HOOKS."),
            at: at(RUNNER, "let _ = STATIC_HOOKS.on_event;", 0, 8),
        },
        Ref {
            symbol: sym("runner", "alpha/TABLE."),
            at: at(RUNNER, "let _ = alpha::TABLE;", 0, 15),
        },
        Ref {
            symbol: sym("runner", "run_inline()."),
            at: at(RUNNER, "run_inline();", 0, 0),
        },
        // Test const
        Ref {
            symbol: sym("runner", "test_only_target()."),
            at: at(RUNNER, "crate::test_only_target;", 0, 7),
        },
        Ref {
            symbol: sym("runner", "tests/TEST_TABLE."),
            at: at(RUNNER, "let _ = TEST_TABLE;", 0, 8),
        },
    ];
    runner_refs.sort_by_key(|r| r.at);

    let doc = |path: &str, defs: Vec<Def>, refs: Vec<Ref>| Document {
        path: path.into(),
        defs,
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    };
    let mut documents = vec![
        doc("crates/runner/src/main.rs", runner_defs, runner_refs),
        doc("crates/ui-common/src/lib.rs", ui_defs, ui_refs),
    ];
    documents.sort_by(|a, b| a.path.cmp(&b.path));

    let ws = Workspace {
        packages: vec![
            Package {
                name: "runner".into(),
                dir: "crates/runner".into(),
                description: None,
                targets: vec![Target {
                    name: "runner".into(),
                    kind: vec!["bin".into()],
                    src_path: "crates/runner/src/main.rs".into(),
                    optional_feature: false,
                    ..Default::default()
                }],
                deps: Some(vec!["ui-common".into()]),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "ui-common".into(),
                dir: "crates/ui-common".into(),
                description: None,
                targets: vec![Target {
                    name: "ui_common".into(),
                    kind: vec!["lib".into()],
                    src_path: "crates/ui-common/src/lib.rs".into(),
                    optional_feature: false,
                    ..Default::default()
                }],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
        ],
    };

    let read = |p: &str| {
        Some(
            match p {
                "crates/runner/src/main.rs" => RUNNER,
                "crates/ui-common/src/lib.rs" => UI_COMMON,
                _ => return None,
            }
            .to_string(),
        )
    };

    atlas_extract::extract(&Input {
        index: &Index { documents, symbols },
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "const-demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    })
}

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
