use super::input::{at, empty_commit, empty_repo, fn_def, make_doc, sym, target};
use atlas_common::config::Config;
use atlas_extract::index::{Index, Info, Kind, Ref};
use atlas_extract::workspace::{Package, Workspace};
use atlas_extract::{Input, ReachScope};
use std::collections::HashMap;

#[test]
fn d3_custom_example_nested_modules_and_shared_helpers_follow_rust_layout() {
    const LIB: &str = r#"#[path = "../shared/helper.rs"]
pub mod lib_helper;

pub fn prod_entry() {
}

pub fn nested_ex_only() {
}

pub fn deep_ex_only() {
}

pub fn via_shared_only() {
}

pub fn unused_fn() {
}
"#;
    const SHARED_HELPER: &str = r#"pub fn assist() {
    crate::via_shared_only();
}
"#;
    const BIN: &str = r#"fn main() {
    pkg::prod_entry();
}
"#;
    const CUSTOM_EX: &str = r#"mod inner {
    pub mod child;
}
mod sub;
#[path = "../shared/helper.rs"]
mod ex_helper;

fn main() {
    inner::child::run_child();
    sub::inner2::leaf::run_leaf();
    ex_helper::assist();
}
"#;
    const INNER_CHILD: &str = r#"pub fn run_child() {
    pkg::nested_ex_only();
}
"#;
    const SUB: &str = r#"pub mod inner2 {
    #[path = "../../../../../shared/leaf.rs"]
    pub mod leaf;
}
"#;
    const SUB_INNER2_LEAF: &str = r#"pub fn run_leaf() {
    pkg::deep_ex_only();
}
"#;
    // Decoy file at the wrong level (demos/child.rs instead of demos/inner/child.rs) to verify
    // `mod inner { pub mod child; }` resolves strictly under `demos/inner/`.
    const WRONG_LEVEL_DECOY: &str = r#"pub fn run_child() {
    pkg::unused_fn();
}
"#;

    let build_case = |include_inner_child: bool| {
        let mut symbols = HashMap::new();
        let mut add = |pkg: &str, desc: &str| {
            symbols.insert(
                sym(pkg, desc),
                Info {
                    kind: Kind::Function,
                    doc: None,
                    sig: None,
                },
            );
        };
        for f in [
            "prod_entry",
            "nested_ex_only",
            "deep_ex_only",
            "via_shared_only",
            "unused_fn",
            "lib_helper/assist",
            "ex_helper/assist",
            "main",
            "inner/child/run_child",
            "sub/inner2/leaf/run_leaf",
            "child/run_child",
        ] {
            add("pkg", &format!("{f}()."));
        }
        add("app", "main().");

        let mut lib_defs = vec![
            fn_def(LIB, "pkg", "", "prod_entry", None),
            fn_def(LIB, "pkg", "", "nested_ex_only", None),
            fn_def(LIB, "pkg", "", "deep_ex_only", None),
            fn_def(LIB, "pkg", "", "via_shared_only", None),
            fn_def(LIB, "pkg", "", "unused_fn", None),
        ];
        lib_defs.sort_by_key(|d| (d.range.start, d.at));

        let shared_defs = vec![fn_def(SHARED_HELPER, "pkg", "lib_helper/", "assist", None)];
        let shared_refs = vec![Ref {
            symbol: sym("pkg", "via_shared_only()."),
            at: at(SHARED_HELPER, "crate::via_shared_only(", 0, 7),
        }];

        let bin_defs = vec![fn_def(BIN, "app", "", "main", None)];
        let bin_refs = vec![Ref {
            symbol: sym("pkg", "prod_entry()."),
            at: at(BIN, "pkg::prod_entry(", 0, 5),
        }];

        let custom_defs = vec![fn_def(CUSTOM_EX, "pkg", "", "main", None)];
        let mut custom_refs = vec![
            Ref {
                symbol: sym("pkg", "inner/child/run_child()."),
                at: at(CUSTOM_EX, "inner::child::run_child(", 0, 14),
            },
            Ref {
                symbol: sym("pkg", "sub/inner2/leaf/run_leaf()."),
                at: at(CUSTOM_EX, "sub::inner2::leaf::run_leaf(", 0, 19),
            },
            Ref {
                symbol: sym("pkg", "ex_helper/assist()."),
                at: at(CUSTOM_EX, "ex_helper::assist(", 0, 11),
            },
        ];
        custom_refs.sort_by_key(|r| r.at);

        let inner_child_defs = vec![fn_def(
            INNER_CHILD,
            "pkg",
            "inner/child/",
            "run_child",
            None,
        )];
        let inner_child_refs = vec![Ref {
            symbol: sym("pkg", "nested_ex_only()."),
            at: at(INNER_CHILD, "pkg::nested_ex_only(", 0, 5),
        }];

        let leaf_defs = vec![fn_def(
            SUB_INNER2_LEAF,
            "pkg",
            "sub/inner2/leaf/",
            "run_leaf",
            None,
        )];
        let leaf_refs = vec![Ref {
            symbol: sym("pkg", "deep_ex_only()."),
            at: at(SUB_INNER2_LEAF, "pkg::deep_ex_only(", 0, 5),
        }];

        let decoy_defs = vec![fn_def(
            WRONG_LEVEL_DECOY,
            "pkg",
            "child/",
            "run_child",
            None,
        )];
        let decoy_refs = vec![Ref {
            symbol: sym("pkg", "unused_fn()."),
            at: at(WRONG_LEVEL_DECOY, "pkg::unused_fn(", 0, 5),
        }];

        let mut documents = vec![
            make_doc("crates/app/src/main.rs", bin_defs, bin_refs),
            make_doc("crates/pkg/demos/child.rs", decoy_defs, decoy_refs),
            make_doc("crates/pkg/demos/custom.rs", custom_defs, custom_refs),
            make_doc("crates/pkg/demos/sub.rs", Vec::new(), Vec::new()),
            make_doc("shared/leaf.rs", leaf_defs, leaf_refs),
            make_doc("crates/pkg/shared/helper.rs", shared_defs, shared_refs),
            make_doc("crates/pkg/src/lib.rs", lib_defs, Vec::new()),
        ];
        if include_inner_child {
            documents.push(make_doc(
                "crates/pkg/demos/inner/child.rs",
                inner_child_defs,
                inner_child_refs,
            ));
        }
        documents.sort_by(|a, b| a.path.cmp(&b.path));

        let ws = Workspace {
            packages: vec![
                Package {
                    name: "app".into(),
                    dir: "crates/app".into(),
                    description: None,
                    targets: vec![target("app", "bin", "crates/app/src/main.rs", false)],
                    deps: Some(vec!["pkg".into()]),
                    dev_deps: Some(Vec::new()),
                    ..Default::default()
                },
                Package {
                    name: "pkg".into(),
                    dir: "crates/pkg".into(),
                    description: None,
                    targets: vec![
                        target("pkg", "lib", "crates/pkg/src/lib.rs", false),
                        target("custom", "example", "crates/pkg/demos/custom.rs", false),
                    ],
                    deps: Some(Vec::new()),
                    dev_deps: Some(Vec::new()),
                    ..Default::default()
                },
            ],
        };

        let read_paths = std::cell::RefCell::new(std::collections::HashSet::new());
        let read = |p: &str| {
            assert!(read_paths.borrow_mut().insert(p.to_owned()), "reread {p}");
            Some(
                match p {
                    "crates/app/src/main.rs" => BIN,
                    "crates/pkg/src/lib.rs" => LIB,
                    "crates/pkg/shared/helper.rs" => SHARED_HELPER,
                    "crates/pkg/demos/custom.rs" => CUSTOM_EX,
                    "crates/pkg/demos/inner/child.rs" => INNER_CHILD,
                    "crates/pkg/demos/sub.rs" => SUB,
                    "shared/leaf.rs" => SUB_INNER2_LEAF,
                    "crates/pkg/demos/child.rs" => WRONG_LEVEL_DECOY,
                    _ => return None,
                }
                .to_string(),
            )
        };
        let index = Index { documents, symbols };
        atlas_extract::extract(&Input {
            index: &index,
            workspace: &ws,
            read: &read,
            repo: empty_repo(),
            commit: empty_commit(),
            config: &Config::default(),
        })
    };

    // 1. Complete case: nested inline/out-of-line modules stay out of the public graph and trace
    //    into exampleOnly; the helper shared with lib.rs stays in the public graph and still
    //    traces through the #[path] module alias `ex_helper` -> `lib_helper::assist`.
    let (atlas, report) = build_case(true);
    let fn_files: Vec<&str> = atlas
        .base
        .functions
        .iter()
        .map(|f| f.file.as_str())
        .collect();
    assert!(
        fn_files.contains(&"crates/pkg/shared/helper.rs"),
        "shared normal helper must stay in the public graph: {fn_files:?}"
    );
    for ex_file in [
        "crates/pkg/demos/custom.rs",
        "crates/pkg/demos/inner/child.rs",
        "crates/pkg/demos/sub.rs",
        "shared/leaf.rs",
    ] {
        assert!(
            !fn_files.contains(&ex_file),
            "example-only module {ex_file} leaked into the public graph"
        );
    }
    let nb = &report.unreached.nowhere_breakdown;
    assert_eq!(nb.scope, ReachScope::Complete);
    assert_eq!(nb.example_targets, 1);
    assert_eq!(nb.test_only, Some(0));
    assert_eq!(nb.example_only, Some(4));
    assert_eq!(nb.test_and_example, Some(0));
    assert_eq!(
        nb.example_only_functions.as_deref(),
        Some(
            &[
                "pkg::deep_ex_only".to_string(),
                "pkg::lib_helper::assist".to_string(),
                "pkg::nested_ex_only".to_string(),
                "pkg::via_shared_only".to_string(),
            ][..]
        )
    );
    assert!(
        nb.unreached_functions
            .as_deref()
            .unwrap()
            .contains(&"pkg::unused_fn".to_string())
    );

    // 2. Missing nested submodule (`demos/inner/child.rs` absent from SCIP even though decoy
    //    `demos/child.rs` exists): must NOT falsely match decoy or claim Complete scope.
    let (_, report_missing) = build_case(false);
    let nb_missing = &report_missing.unreached.nowhere_breakdown;
    assert_eq!(nb_missing.scope, ReachScope::Unknown);
    assert_eq!(nb_missing.example_roots, None);
    assert_eq!(nb_missing.example_only, None);
    assert_eq!(nb_missing.example_only_functions, None);
    assert_eq!(nb_missing.unreached_functions, None);
    assert!(
        nb_missing
            .missing_roots
            .iter()
            .any(|m| m.contains("crates/pkg/demos/inner/child.rs")),
        "{:?}",
        nb_missing.missing_roots
    );
}
