use super::input::{
    at, empty_commit, empty_repo, fn_def, line_def, make_doc, mod_def, sym, target,
};
use atlas_common::config::Config;
use atlas_extract::index::{Index, Info, Kind, Ref};
use atlas_extract::workspace::{Package, Workspace};
use atlas_extract::{ExcludedCrateReason, Input};
use std::collections::HashMap;

#[test]
fn d4_excluded_crates_report_reasons_and_keep_testkit_test_entries() {
    const PROD: &str = r#"pub fn run() {
}

pub fn used_by_kit() {
}
"#;
    const BIN: &str = r#"fn main() {
    prod::run();
}
"#;
    const KIT: &str = r#"pub fn helper() {
    prod::used_by_kit();
}

#[cfg(test)]
mod tests {
    #[test]
    fn kit_hits_prod() {
        crate::helper();
    }

    #[test]
    fn kit_empty() {
        let _ = 1 + 1;
    }
}
"#;
    const XTASK: &str = r#"fn main() {
}
"#;
    const ONLY_TESTS: &str = r#"#[cfg(test)]
mod tests {
    #[test]
    fn standalone() {
        let _ = 1;
    }
}
"#;
    const TYPES_ONLY: &str = r#"pub const VERSION: u32 = 1;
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
    add("prod", "run().", Kind::Function);
    add("prod", "used_by_kit().", Kind::Function);
    add("bin-app", "main().", Kind::Function);
    add("dev-kit", "helper().", Kind::Function);
    add("dev-kit", "tests/", Kind::Module);
    add("dev-kit", "tests/kit_hits_prod().", Kind::Function);
    add("dev-kit", "tests/kit_empty().", Kind::Function);
    add("xtask", "main().", Kind::Function);
    add("only-tests", "tests/", Kind::Module);
    add("only-tests", "tests/standalone().", Kind::Function);
    add("types-only", "VERSION.", Kind::Other);

    let mut prod_defs = vec![
        fn_def(PROD, "prod", "", "run", None),
        fn_def(PROD, "prod", "", "used_by_kit", None),
    ];
    prod_defs.sort_by_key(|d| (d.range.start, d.at));

    let bin_defs = vec![fn_def(BIN, "bin-app", "", "main", None)];
    let bin_refs = vec![Ref {
        symbol: sym("prod", "run()."),
        at: at(BIN, "prod::run(", 0, 6),
    }];

    let mut kit_defs = vec![
        fn_def(KIT, "dev-kit", "", "helper", None),
        mod_def(KIT, "dev-kit", "tests"),
        fn_def(KIT, "dev-kit", "tests/", "kit_hits_prod", Some("#[test]")),
        fn_def(KIT, "dev-kit", "tests/", "kit_empty", Some("#[test]")),
    ];
    kit_defs.sort_by_key(|d| (d.range.start, d.at));
    let mut kit_refs = vec![
        Ref {
            symbol: sym("prod", "used_by_kit()."),
            at: at(KIT, "prod::used_by_kit(", 0, 6),
        },
        Ref {
            symbol: sym("dev-kit", "helper()."),
            at: at(KIT, "crate::helper(", 0, 7),
        },
    ];
    kit_refs.sort_by_key(|r| r.at);

    let xtask_defs = vec![fn_def(XTASK, "xtask", "", "main", None)];
    let mut only_tests_defs = vec![
        mod_def(ONLY_TESTS, "only-tests", "tests"),
        fn_def(
            ONLY_TESTS,
            "only-tests",
            "tests/",
            "standalone",
            Some("#[test]"),
        ),
    ];
    only_tests_defs.sort_by_key(|d| (d.range.start, d.at));
    let types_defs = vec![line_def(
        TYPES_ONLY,
        "types-only",
        "",
        "pub const VERSION",
        10,
        "VERSION",
    )];

    let mut documents = vec![
        make_doc("crates/bin-app/src/main.rs", bin_defs, bin_refs),
        make_doc("crates/dev-kit/src/lib.rs", kit_defs, kit_refs),
        make_doc("crates/only-tests/src/lib.rs", only_tests_defs, Vec::new()),
        make_doc("crates/prod/src/lib.rs", prod_defs, Vec::new()),
        make_doc("crates/types-only/src/lib.rs", types_defs, Vec::new()),
        make_doc("crates/xtask/src/main.rs", xtask_defs, Vec::new()),
    ];
    documents.sort_by(|a, b| a.path.cmp(&b.path));

    let ws = Workspace {
        packages: vec![
            Package {
                name: "bin-app".into(),
                dir: "crates/bin-app".into(),
                description: None,
                targets: vec![target(
                    "bin-app",
                    "bin",
                    "crates/bin-app/src/main.rs",
                    false,
                )],
                deps: Some(vec!["prod".into()]),
                dev_deps: Some(vec!["dev-kit".into()]),
                ..Default::default()
            },
            Package {
                name: "dev-kit".into(),
                dir: "crates/dev-kit".into(),
                description: None,
                targets: vec![target("dev_kit", "lib", "crates/dev-kit/src/lib.rs", false)],
                deps: Some(vec!["prod".into()]),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "not-indexed".into(),
                dir: "crates/not-indexed".into(),
                description: None,
                targets: vec![target(
                    "not_indexed",
                    "lib",
                    "crates/not-indexed/src/lib.rs",
                    false,
                )],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "only-tests".into(),
                dir: "crates/only-tests".into(),
                description: None,
                targets: vec![target(
                    "only_tests",
                    "lib",
                    "crates/only-tests/src/lib.rs",
                    false,
                )],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "prod".into(),
                dir: "crates/prod".into(),
                description: None,
                targets: vec![target("prod", "lib", "crates/prod/src/lib.rs", false)],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "types-only".into(),
                dir: "crates/types-only".into(),
                description: None,
                targets: vec![target(
                    "types_only",
                    "lib",
                    "crates/types-only/src/lib.rs",
                    false,
                )],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "xtask".into(),
                dir: "crates/xtask".into(),
                description: None,
                targets: vec![target("xtask", "bin", "crates/xtask/src/main.rs", false)],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
        ],
    };

    let config = Config::from_toml(r#"exclude = ["crates/xtask/"]"#).expect("config");
    let read = |p: &str| {
        Some(
            match p {
                "crates/bin-app/src/main.rs" => BIN,
                "crates/dev-kit/src/lib.rs" => KIT,
                "crates/only-tests/src/lib.rs" => ONLY_TESTS,
                "crates/prod/src/lib.rs" => PROD,
                "crates/types-only/src/lib.rs" => TYPES_ONLY,
                "crates/xtask/src/main.rs" => XTASK,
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
        config: &config,
    });

    assert_eq!(report.workspace_crates, 7);
    assert_eq!(report.graph_crates, 2);
    assert_eq!(
        report.workspace_crates,
        report.graph_crates + report.excluded_crates.len()
    );
    let reasons: Vec<(&str, ExcludedCrateReason, usize, usize, usize)> = report
        .excluded_crates
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.reason,
                c.tests,
                c.tests_with_entry,
                c.test_only_functions,
            )
        })
        .collect();
    assert_eq!(
        reasons,
        [
            ("dev-kit", ExcludedCrateReason::DevOnly, 2, 1, 1),
            (
                "not-indexed",
                ExcludedCrateReason::NoIndexDocuments,
                0,
                0,
                0
            ),
            ("only-tests", ExcludedCrateReason::TestOnly, 1, 0, 0),
            ("types-only", ExcludedCrateReason::NoGraphFunctions, 0, 0, 0),
            ("xtask", ExcludedCrateReason::ConfigExcluded, 0, 0, 0),
        ]
    );

    // dev-kit's own tests remain in atlas.tests and keep their product entry through Role::TestOnly helper
    let kit_tests: Vec<(&str, Vec<String>)> = atlas
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|t| t.krate.as_deref() == Some("dev-kit"))
        .map(|t| (t.name.as_str(), t.entry.clone().unwrap_or_default()))
        .collect();
    assert_eq!(
        kit_tests,
        [
            (
                "tests::kit_hits_prod",
                vec!["prod::used_by_kit".to_string()]
            ),
            ("tests::kit_empty", Vec::new()),
        ]
    );
}
