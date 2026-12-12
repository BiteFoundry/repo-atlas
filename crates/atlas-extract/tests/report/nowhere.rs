use super::input::{
    APP, CORE, EXT_LIB, TEST_BASE, TESTKIT, at, empty_commit, empty_repo, fn_def, make_doc,
    make_input, mod_def, sym, target,
};
use atlas_common::config::Config;
use atlas_extract::index::{Index, Info, Kind, Ref};
use atlas_extract::workspace::{Package, Workspace};
use atlas_extract::{Input, ReachScope};
use std::collections::HashMap;

#[test]
fn d3_nowhere_breakdown_partitions_tests_standard_and_custom_examples_without_double_counting() {
    const LIB: &str = r#"pub fn prod_entry() {
}

pub fn test_only_entry() {
    test_only_leaf();
}

fn test_only_leaf() {
}

pub fn std_ex_entry() {
    std_ex_leaf();
}

fn std_ex_leaf() {
}

pub fn custom_ex_entry() {
    custom_ex_leaf();
}

fn custom_ex_leaf() {
}

pub fn both_entry() {
    both_leaf();
}

fn both_leaf() {
}

pub fn truly_unreached() {
}

#[cfg(test)]
mod tests {
    #[test]
    fn exercises_test_and_both() {
        crate::test_only_entry();
        crate::both_entry();
    }
}
"#;
    const BIN: &str = r#"fn main() {
    demo_lib::prod_entry();
}
"#;
    const STD_EX: &str = r#"mod common;

fn local_helper() {
    demo_lib::std_ex_entry();
}

fn unused_example_helper() {
    demo_lib::truly_unreached();
}

fn main() {
    local_helper();
    common::call_both();
}
"#;
    const STD_COMMON: &str = r#"pub fn call_both() {
    demo_lib::both_entry();
}
"#;
    const CUSTOM_EX: &str = r#"mod util;

fn main() {
    util::drive_custom();
}
"#;
    const CUSTOM_UTIL: &str = r#"pub fn drive_custom() {
    demo_lib::custom_ex_entry();
}
"#;

    let mut symbols = HashMap::new();
    let mut add = |pkg: &str, desc: &str, kind: Kind| {
        symbols.insert(
            sym(pkg, desc),
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
    };
    for f in [
        "prod_entry",
        "test_only_entry",
        "test_only_leaf",
        "std_ex_entry",
        "std_ex_leaf",
        "custom_ex_entry",
        "custom_ex_leaf",
        "both_entry",
        "both_leaf",
        "truly_unreached",
        "tests/exercises_test_and_both",
        "local_helper",
        "unused_example_helper",
        "main",
        "common/call_both",
        "util/drive_custom",
    ] {
        add("demo-lib", &format!("{f}()."), Kind::Function);
    }
    add("demo-lib", "tests/", Kind::Module);
    add("demo-bin", "main().", Kind::Function);

    let mut lib_defs = vec![
        fn_def(LIB, "demo-lib", "", "prod_entry", None),
        fn_def(LIB, "demo-lib", "", "test_only_entry", None),
        fn_def(LIB, "demo-lib", "", "test_only_leaf", None),
        fn_def(LIB, "demo-lib", "", "std_ex_entry", None),
        fn_def(LIB, "demo-lib", "", "std_ex_leaf", None),
        fn_def(LIB, "demo-lib", "", "custom_ex_entry", None),
        fn_def(LIB, "demo-lib", "", "custom_ex_leaf", None),
        fn_def(LIB, "demo-lib", "", "both_entry", None),
        fn_def(LIB, "demo-lib", "", "both_leaf", None),
        fn_def(LIB, "demo-lib", "", "truly_unreached", None),
        mod_def(LIB, "demo-lib", "tests"),
        fn_def(
            LIB,
            "demo-lib",
            "tests/",
            "exercises_test_and_both",
            Some("#[test]"),
        ),
    ];
    lib_defs.sort_by_key(|d| (d.range.start, d.at));
    let mut lib_refs = vec![
        Ref {
            symbol: sym("demo-lib", "test_only_leaf()."),
            at: at(LIB, "test_only_leaf();", 0, 0),
        },
        Ref {
            symbol: sym("demo-lib", "std_ex_leaf()."),
            at: at(LIB, "std_ex_leaf();", 0, 0),
        },
        Ref {
            symbol: sym("demo-lib", "custom_ex_leaf()."),
            at: at(LIB, "custom_ex_leaf();", 0, 0),
        },
        Ref {
            symbol: sym("demo-lib", "both_leaf()."),
            at: at(LIB, "both_leaf();", 0, 0),
        },
        Ref {
            symbol: sym("demo-lib", "test_only_entry()."),
            at: at(LIB, "crate::test_only_entry(", 0, 7),
        },
        Ref {
            symbol: sym("demo-lib", "both_entry()."),
            at: at(LIB, "crate::both_entry(", 0, 7),
        },
    ];
    lib_refs.sort_by_key(|r| r.at);

    let bin_defs = vec![fn_def(BIN, "demo-bin", "", "main", None)];
    let bin_refs = vec![Ref {
        symbol: sym("demo-lib", "prod_entry()."),
        at: at(BIN, "demo_lib::prod_entry(", 0, 10),
    }];

    let mut std_ex_defs = vec![
        fn_def(STD_EX, "demo-lib", "", "local_helper", None),
        fn_def(STD_EX, "demo-lib", "", "unused_example_helper", None),
        fn_def(STD_EX, "demo-lib", "", "main", None),
    ];
    std_ex_defs.sort_by_key(|d| (d.range.start, d.at));
    let mut std_ex_refs = vec![
        Ref {
            symbol: sym("demo-lib", "std_ex_entry()."),
            at: at(STD_EX, "demo_lib::std_ex_entry(", 0, 10),
        },
        Ref {
            symbol: sym("demo-lib", "truly_unreached()."),
            at: at(STD_EX, "demo_lib::truly_unreached(", 0, 10),
        },
        Ref {
            symbol: sym("demo-lib", "local_helper()."),
            at: at(STD_EX, "local_helper();", 0, 0),
        },
        Ref {
            symbol: sym("demo-lib", "common/call_both()."),
            at: at(STD_EX, "common::call_both(", 0, 8),
        },
    ];
    std_ex_refs.sort_by_key(|r| r.at);

    let std_common_defs = vec![fn_def(STD_COMMON, "demo-lib", "common/", "call_both", None)];
    let std_common_refs = vec![Ref {
        symbol: sym("demo-lib", "both_entry()."),
        at: at(STD_COMMON, "demo_lib::both_entry(", 0, 10),
    }];

    let custom_ex_defs = vec![fn_def(CUSTOM_EX, "demo-lib", "", "main", None)];
    let custom_ex_refs = vec![Ref {
        symbol: sym("demo-lib", "util/drive_custom()."),
        at: at(CUSTOM_EX, "util::drive_custom(", 0, 6),
    }];

    let custom_util_defs = vec![fn_def(
        CUSTOM_UTIL,
        "demo-lib",
        "util/",
        "drive_custom",
        None,
    )];
    let custom_util_refs = vec![Ref {
        symbol: sym("demo-lib", "custom_ex_entry()."),
        at: at(CUSTOM_UTIL, "demo_lib::custom_ex_entry(", 0, 10),
    }];

    let mut documents = vec![
        make_doc("crates/demo-bin/src/main.rs", bin_defs, bin_refs),
        make_doc(
            "crates/demo-lib/demos/custom.rs",
            custom_ex_defs,
            custom_ex_refs,
        ),
        make_doc(
            "crates/demo-lib/demos/util.rs",
            custom_util_defs,
            custom_util_refs,
        ),
        make_doc(
            "crates/demo-lib/examples/common/mod.rs",
            std_common_defs,
            std_common_refs,
        ),
        make_doc(
            "crates/demo-lib/examples/std_demo.rs",
            std_ex_defs,
            std_ex_refs,
        ),
        make_doc("crates/demo-lib/src/lib.rs", lib_defs, lib_refs),
    ];
    documents.sort_by(|a, b| a.path.cmp(&b.path));

    let ws = Workspace {
        packages: vec![
            Package {
                name: "demo-bin".into(),
                dir: "crates/demo-bin".into(),
                description: None,
                targets: vec![target(
                    "demo-bin",
                    "bin",
                    "crates/demo-bin/src/main.rs",
                    false,
                )],
                deps: Some(vec!["demo-lib".into()]),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "demo-lib".into(),
                dir: "crates/demo-lib".into(),
                description: None,
                targets: vec![
                    target("demo_lib", "lib", "crates/demo-lib/src/lib.rs", false),
                    target(
                        "std_demo",
                        "example",
                        "crates/demo-lib/examples/std_demo.rs",
                        false,
                    ),
                    target(
                        "custom_demo",
                        "example",
                        "crates/demo-lib/demos/custom.rs",
                        false,
                    ),
                ],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
        ],
    };

    let read = |p: &str| {
        Some(
            match p {
                "crates/demo-bin/src/main.rs" => BIN,
                "crates/demo-lib/src/lib.rs" => LIB,
                "crates/demo-lib/examples/std_demo.rs" => STD_EX,
                "crates/demo-lib/examples/common/mod.rs" => STD_COMMON,
                "crates/demo-lib/demos/custom.rs" => CUSTOM_EX,
                "crates/demo-lib/demos/util.rs" => CUSTOM_UTIL,
                _ => return None,
            }
            .to_string(),
        )
    };
    let index = Index { documents, symbols };
    let (atlas, report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: empty_repo(),
        commit: empty_commit(),
        config: &Config::default(),
    });

    // Neither standard nor custom-path examples (nor their helpers) leak into the public graph.
    assert!(
        atlas
            .base
            .functions
            .iter()
            .all(|f| !f.file.contains("/examples/") && !f.file.contains("/demos/")),
        "example files leaked into graph functions"
    );
    assert_eq!(atlas.base.commands.len(), 1);
    assert_eq!(atlas.base.commands[0].id, "bin:demo-bin");

    // Command reachability stays unchanged: 2 reached (bin::main, prod_entry), 9 nowhere.
    assert_eq!(report.functions, 11);
    assert_eq!(report.reached, 2);
    assert_eq!(report.unreached.nowhere, 9);

    let nb = &report.unreached.nowhere_breakdown;
    assert_eq!(nb.scope, ReachScope::Complete);
    assert_eq!(nb.example_targets, 2);
    assert_eq!(nb.test_roots, Some(2));
    assert_eq!(nb.example_roots, Some(3));
    assert_eq!(nb.test_only, Some(2));
    assert_eq!(nb.example_only, Some(4));
    assert_eq!(nb.test_and_example, Some(2));
    assert_eq!(nb.unreached, Some(1));
    assert_eq!(
        nb.test_only_functions.as_deref(),
        Some(
            &[
                "demo_lib::test_only_entry".to_string(),
                "demo_lib::test_only_leaf".to_string()
            ][..]
        )
    );
    assert_eq!(
        nb.example_only_functions.as_deref(),
        Some(
            &[
                "demo_lib::custom_ex_entry".to_string(),
                "demo_lib::custom_ex_leaf".to_string(),
                "demo_lib::std_ex_entry".to_string(),
                "demo_lib::std_ex_leaf".to_string(),
            ][..]
        )
    );
    assert_eq!(
        nb.test_and_example_functions.as_deref(),
        Some(
            &[
                "demo_lib::both_entry".to_string(),
                "demo_lib::both_leaf".to_string()
            ][..]
        )
    );
    assert_eq!(
        nb.unreached_functions.as_deref(),
        Some(&["demo_lib::truly_unreached".to_string()][..])
    );
    assert!(nb.missing_roots.is_empty());
    assert_eq!(
        nb.test_only.unwrap()
            + nb.example_only.unwrap()
            + nb.test_and_example.unwrap()
            + nb.unreached.unwrap(),
        report.unreached.nowhere
    );
    let json = serde_json::to_value(&report).expect("report json");
    let nb_json = &json["unreached"]["nowhereBreakdown"];
    assert_eq!(
        nb_json["testOnlyFunctions"],
        serde_json::json!(["demo_lib::test_only_entry", "demo_lib::test_only_leaf"])
    );
    assert_eq!(
        nb_json["exampleOnlyFunctions"],
        serde_json::json!([
            "demo_lib::custom_ex_entry",
            "demo_lib::custom_ex_leaf",
            "demo_lib::std_ex_entry",
            "demo_lib::std_ex_leaf"
        ])
    );
    assert_eq!(
        nb_json["testAndExampleFunctions"],
        serde_json::json!(["demo_lib::both_entry", "demo_lib::both_leaf"])
    );
    assert_eq!(
        nb_json["unreachedFunctions"],
        serde_json::json!(["demo_lib::truly_unreached"])
    );
}

#[test]
fn d3_nowhere_breakdown_marks_unknown_when_root_inputs_are_missing() {
    let (base_index, base_ws) = make_input(true);
    let read_all = |p: &str| {
        Some(
            match p {
                "crates/app/src/main.rs" => APP,
                "crates/core-lib/src/lib.rs" => CORE,
                "crates/ext-lib/src/lib.rs" => EXT_LIB,
                "crates/test-base/src/lib.rs" => TEST_BASE,
                "crates/testkit/src/lib.rs" => TESTKIT,
                _ => return None,
            }
            .to_string(),
        )
    };

    // 1. Active example target missing from SCIP index -> Unknown, four counts omitted.
    let mut ws_missing_ex = base_ws.clone();
    ws_missing_ex.packages[0].targets.push(target(
        "missing_demo",
        "example",
        "crates/app/examples/missing_demo.rs",
        false,
    ));
    let (_, r1) = atlas_extract::extract(&Input {
        index: &base_index,
        workspace: &ws_missing_ex,
        read: &read_all,
        repo: empty_repo(),
        commit: empty_commit(),
        config: &Config::default(),
    });
    let nb1 = &r1.unreached.nowhere_breakdown;
    assert_eq!(nb1.scope, ReachScope::Unknown);
    assert_eq!(nb1.example_targets, 1);
    assert_eq!(nb1.example_roots, None);
    assert_eq!(nb1.test_only, None);
    assert_eq!(nb1.example_only, None);
    assert_eq!(nb1.test_and_example, None);
    assert_eq!(nb1.unreached, None);
    assert!(
        nb1.missing_roots
            .iter()
            .any(|m| m.contains("crates/app/examples/missing_demo.rs"))
    );
    let json1 = serde_json::to_value(&r1).expect("report json");
    let nb1_json = &json1["unreached"]["nowhereBreakdown"];
    assert_eq!(nb1_json["scope"], "unknown");
    assert!(nb1_json.get("testOnly").is_none());
    assert!(nb1_json.get("exampleOnly").is_none());
    assert!(nb1_json.get("testAndExample").is_none());
    assert!(nb1_json.get("unreached").is_none());
    assert!(nb1_json.get("testOnlyFunctions").is_none());
    assert!(nb1_json.get("exampleOnlyFunctions").is_none());
    assert!(nb1_json.get("testAndExampleFunctions").is_none());
    assert!(nb1_json.get("unreachedFunctions").is_none());

    // 2. Active integration test target missing from SCIP index -> Unknown, four counts omitted.
    let mut ws_missing_test = base_ws.clone();
    ws_missing_test.packages[0].targets.push(target(
        "it_missing",
        "test",
        "crates/app/tests/it_missing.rs",
        false,
    ));
    let (_, r2) = atlas_extract::extract(&Input {
        index: &base_index,
        workspace: &ws_missing_test,
        read: &read_all,
        repo: empty_repo(),
        commit: empty_commit(),
        config: &Config::default(),
    });
    let nb2 = &r2.unreached.nowhere_breakdown;
    assert_eq!(nb2.scope, ReachScope::Unknown);
    assert_eq!(nb2.test_roots, None);
    assert_eq!(nb2.test_only, None);
    assert_eq!(nb2.example_only, None);
    assert_eq!(nb2.test_and_example, None);
    assert_eq!(nb2.unreached, None);
    assert!(
        nb2.missing_roots
            .iter()
            .any(|m| m.contains("crates/app/tests/it_missing.rs"))
    );

    // 3. Example target present in SCIP but unreadable -> Unknown.
    let (mut idx_unreadable, _) = make_input(true);
    idx_unreadable.documents.push(make_doc(
        "crates/app/examples/missing_demo.rs",
        Vec::new(),
        Vec::new(),
    ));
    idx_unreadable.documents.sort_by(|a, b| a.path.cmp(&b.path));
    let (_, r3) = atlas_extract::extract(&Input {
        index: &idx_unreadable,
        workspace: &ws_missing_ex,
        read: &read_all,
        repo: empty_repo(),
        commit: empty_commit(),
        config: &Config::default(),
    });
    assert_eq!(r3.unreached.nowhere_breakdown.scope, ReachScope::Unknown);
    assert_eq!(r3.unreached.nowhere_breakdown.unreached, None);

    // 4. Active example target excluded by atlas.toml -> Unknown.
    let ex_excl_cfg = Config::from_toml(r#"exclude = ["crates/app/examples/"]"#).expect("cfg");
    let (_, r_excl) = atlas_extract::extract(&Input {
        index: &idx_unreadable,
        workspace: &ws_missing_ex,
        read: &read_all,
        repo: empty_repo(),
        commit: empty_commit(),
        config: &ex_excl_cfg,
    });
    assert_eq!(
        r_excl.unreached.nowhere_breakdown.scope,
        ReachScope::Unknown
    );
    assert_eq!(r_excl.unreached.nowhere_breakdown.unreached, None);
    assert!(
        r_excl
            .unreached
            .nowhere_breakdown
            .missing_roots
            .iter()
            .any(|m| m.contains("exclude"))
    );

    // 5. Optional-feature example absent from SCIP -> stays Complete (inactive under default features).
    let mut ws_opt_ex = base_ws.clone();
    ws_opt_ex.packages[0].targets.push(target(
        "opt_demo",
        "example",
        "crates/app/examples/opt_demo.rs",
        true,
    ));
    let (_, r4) = atlas_extract::extract(&Input {
        index: &base_index,
        workspace: &ws_opt_ex,
        read: &read_all,
        repo: empty_repo(),
        commit: empty_commit(),
        config: &Config::default(),
    });
    assert_eq!(r4.unreached.nowhere_breakdown.scope, ReachScope::Complete);
    assert_eq!(r4.unreached.nowhere_breakdown.example_targets, 0);
    assert_eq!(r4.unreached.nowhere_breakdown.unreached, Some(3));
}
