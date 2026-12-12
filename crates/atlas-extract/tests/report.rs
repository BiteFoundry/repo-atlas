//! End-to-end tests for 15-4 report fields and dev-only / outside-workspace crate handling
//! (N1, N3~N5, reached/reachedRatio). The SCIP index is written here by hand.
use atlas_common::config::Config;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_extract::{ExcludedCrateReason, Input, ReachScope};
use atlas_model::schema::{BaseCommit, Repo};
use std::collections::HashMap;

const CORE: &str = r#"pub const LIMIT: usize = 42;
pub static FLAG: bool = true;

#[derive(Debug, Clone, Default)]
pub struct Cfg {
    pub x: usize,
}

pub struct Manual;

pub fn work(c: &Cfg) -> Cfg {
    let _ = Cfg::default();
    let _ = Manual::custom();
    c.clone()
}

pub fn unused_core() {
}

#[cfg(test)]
mod tests {
    const LOCAL_CONST: usize = 1;

    #[test]
    fn tests_work() {
        let _ = crate::work(&crate::Cfg::default());
    }

    #[test]
    fn tests_const_only() {
        assert_eq!(crate::LIMIT, 42);
    }

    #[test]
    fn tests_static_only() {
        assert!(crate::FLAG);
    }

    #[test]
    fn tests_local_only() {
        assert_eq!(LOCAL_CONST, 1);
    }
}
"#;

const APP: &str = r#"fn main() {
    let c = core_lib::Cfg::default();
    let _ = core_lib::work(&c);
    fetch_external();
    fetch_unknown("https://ignored-at-caller");
    fetch_unmatched("http://127.0.0.1:8080");
}

fn fetch_external() {
    let _ = reqwest::blocking::get("https://api.github.com/repos/a/b");
}

fn fetch_unknown(u: &str) {
    let _ = reqwest::blocking::get(u);
}

fn fetch_unmatched(base: &str) {
    let url = format!("{base}/v1/missing");
    let _ = reqwest::blocking::get(url);
}

#[cfg(test)]
mod tests {
    #[test]
    fn via_testkit() {
        testkit::run_with_core();
    }
}
"#;

const TESTKIT: &str = r#"pub fn run_with_core() {
    test_base::prep();
    let _ = core_lib::work(&core_lib::Cfg::default());
}
"#;

const TEST_BASE: &str = r#"pub fn prep() {
}
"#;

const EXT_LIB: &str = r#"pub fn exported_helper() {
    internal_helper();
}

fn internal_helper() {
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

fn type_def(src: &str, pkg: &str, name: &str, start_needle: &str, end_needle: &str) -> Def {
    let start = at(src, start_needle, 0, 0);
    let name_pos = at(src, &format!("struct {name}"), 0, 7);
    let end_i = src.find(end_needle).expect(end_needle) + end_needle.len();
    let end_line = src[..end_i].matches('\n').count() as u32;
    let end_col = (end_i - src[..end_i].rfind('\n').map_or(0, |j| j + 1)) as u32;
    Def {
        symbol: sym(pkg, &format!("{name}#")),
        at: name_pos,
        range: Range {
            start: Pos {
                line: start.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: end_col,
            },
        },
    }
}

fn line_def(src: &str, pkg: &str, prefix: &str, needle: &str, skip: u32, name: &str) -> Def {
    let p = at(src, needle, 0, skip);
    let line_text = src.lines().nth(p.line as usize).expect("line");
    Def {
        symbol: sym(pkg, &format!("{prefix}{name}.")),
        at: p,
        range: Range {
            start: Pos {
                line: p.line,
                col: 0,
            },
            end: Pos {
                line: p.line,
                col: line_text.len() as u32,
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

fn make_input(with_dev_deps: bool) -> (Index, Workspace) {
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

    // core-lib symbols
    add_sym(
        sym("core-lib", "LIMIT."),
        Kind::Other,
        Some("pub const LIMIT: usize = 42"),
    );
    add_sym(
        sym("core-lib", "FLAG."),
        Kind::Other,
        Some("pub static FLAG: bool = true"),
    );
    add_sym(sym("core-lib", "Cfg#"), Kind::Type, None);
    add_sym(sym("core-lib", "Manual#"), Kind::Type, None);
    add_sym(sym("core-lib", "tests/"), Kind::Module, None);
    add_sym(
        sym("core-lib", "tests/LOCAL_CONST."),
        Kind::Other,
        Some("const LOCAL_CONST: usize = 1"),
    );
    for f in [
        "work",
        "unused_core",
        "tests/tests_work",
        "tests/tests_const_only",
        "tests/tests_static_only",
        "tests/tests_local_only",
    ] {
        add_sym(sym("core-lib", &format!("{f}().")), Kind::Function, None);
    }
    // app symbols
    add_sym(sym("app", "tests/"), Kind::Module, None);
    for f in [
        "main",
        "fetch_external",
        "fetch_unknown",
        "fetch_unmatched",
        "tests/via_testkit",
    ] {
        add_sym(sym("app", &format!("{f}().")), Kind::Function, None);
    }
    add_sym(sym("testkit", "run_with_core()."), Kind::Function, None);
    add_sym(sym("test-base", "prep()."), Kind::Function, None);
    add_sym(sym("ext-lib", "exported_helper()."), Kind::Function, None);
    add_sym(sym("ext-lib", "internal_helper()."), Kind::Function, None);

    let reqwest_get: Sym = "rust-analyzer cargo reqwest 0.12.0 blocking/get().".into();
    add_sym(reqwest_get.clone(), Kind::Function, None);

    let cfg_default = sym("core-lib", "impl#[Cfg][Default]default().");
    let cfg_clone = sym("core-lib", "impl#[Cfg][Clone]clone().");
    let manual_custom = sym("core-lib", "impl#[Manual]custom().");
    add_sym(cfg_default.clone(), Kind::StaticMethod, None);
    add_sym(cfg_clone.clone(), Kind::Method, None);
    add_sym(manual_custom.clone(), Kind::StaticMethod, None);

    let mut core_defs = vec![
        line_def(CORE, "core-lib", "", "pub const LIMIT", 10, "LIMIT"),
        line_def(CORE, "core-lib", "", "pub static FLAG", 11, "FLAG"),
        type_def(
            CORE,
            "core-lib",
            "Cfg",
            "#[derive(Debug, Clone, Default)]",
            "    pub x: usize,\n}",
        ),
        type_def(
            CORE,
            "core-lib",
            "Manual",
            "pub struct Manual;",
            "pub struct Manual;",
        ),
        fn_def(CORE, "core-lib", "", "work", None),
        fn_def(CORE, "core-lib", "", "unused_core", None),
        mod_def(CORE, "core-lib", "tests"),
        line_def(
            CORE,
            "core-lib",
            "tests/",
            "const LOCAL_CONST",
            6,
            "LOCAL_CONST",
        ),
        fn_def(CORE, "core-lib", "tests/", "tests_work", Some("#[test]")),
        fn_def(
            CORE,
            "core-lib",
            "tests/",
            "tests_const_only",
            Some("#[test]"),
        ),
        fn_def(
            CORE,
            "core-lib",
            "tests/",
            "tests_static_only",
            Some("#[test]"),
        ),
        fn_def(
            CORE,
            "core-lib",
            "tests/",
            "tests_local_only",
            Some("#[test]"),
        ),
    ];
    core_defs.sort_by_key(|d| (d.range.start, d.at));
    let mut core_refs = vec![
        Ref {
            symbol: cfg_default.clone(),
            at: at(CORE, "default()", 0, 0),
        },
        Ref {
            symbol: manual_custom,
            at: at(CORE, "custom()", 0, 0),
        },
        Ref {
            symbol: cfg_clone,
            at: at(CORE, "clone()", 0, 0),
        },
        Ref {
            symbol: sym("core-lib", "work()."),
            at: at(CORE, "crate::work(", 0, 7),
        },
        Ref {
            symbol: cfg_default.clone(),
            at: at(CORE, "default()", 1, 0),
        },
        Ref {
            symbol: sym("core-lib", "LIMIT."),
            at: at(CORE, "crate::LIMIT", 0, 7),
        },
        Ref {
            symbol: sym("core-lib", "FLAG."),
            at: at(CORE, "crate::FLAG", 0, 7),
        },
        Ref {
            symbol: sym("core-lib", "tests/LOCAL_CONST."),
            at: at(CORE, "LOCAL_CONST, 1", 0, 0),
        },
    ];
    core_refs.sort_by_key(|r| r.at);

    let mut app_defs = vec![
        fn_def(APP, "app", "", "main", None),
        fn_def(APP, "app", "", "fetch_external", None),
        fn_def(APP, "app", "", "fetch_unknown", None),
        fn_def(APP, "app", "", "fetch_unmatched", None),
        mod_def(APP, "app", "tests"),
        fn_def(APP, "app", "tests/", "via_testkit", Some("#[test]")),
    ];
    app_defs.sort_by_key(|d| (d.range.start, d.at));
    let mut app_refs = vec![
        Ref {
            symbol: cfg_default.clone(),
            at: at(APP, "default()", 0, 0),
        },
        Ref {
            symbol: sym("core-lib", "work()."),
            at: at(APP, "core_lib::work(", 0, 10),
        },
        Ref {
            symbol: sym("app", "fetch_external()."),
            at: at(APP, "fetch_external();", 0, 0),
        },
        Ref {
            symbol: sym("app", "fetch_unknown()."),
            at: at(APP, "fetch_unknown(", 0, 0),
        },
        Ref {
            symbol: sym("app", "fetch_unmatched()."),
            at: at(APP, "fetch_unmatched(", 0, 0),
        },
        Ref {
            symbol: reqwest_get.clone(),
            at: at(APP, "get(\"https://", 0, 0),
        },
        Ref {
            symbol: reqwest_get.clone(),
            at: at(APP, "get(u)", 0, 0),
        },
        Ref {
            symbol: reqwest_get,
            at: at(APP, "get(url)", 0, 0),
        },
        Ref {
            symbol: sym("testkit", "run_with_core()."),
            at: at(APP, "testkit::run_with_core(", 0, 9),
        },
    ];
    app_refs.sort_by_key(|r| r.at);

    let testkit_defs = vec![fn_def(TESTKIT, "testkit", "", "run_with_core", None)];
    let mut testkit_refs = vec![
        Ref {
            symbol: sym("test-base", "prep()."),
            at: at(TESTKIT, "test_base::prep(", 0, 11),
        },
        Ref {
            symbol: sym("core-lib", "work()."),
            at: at(TESTKIT, "core_lib::work(", 0, 10),
        },
        Ref {
            symbol: cfg_default,
            at: at(TESTKIT, "default()", 0, 0),
        },
    ];
    testkit_refs.sort_by_key(|r| r.at);

    let test_base_defs = vec![fn_def(TEST_BASE, "test-base", "", "prep", None)];
    let mut ext_defs = vec![
        fn_def(EXT_LIB, "ext-lib", "", "exported_helper", None),
        fn_def(EXT_LIB, "ext-lib", "", "internal_helper", None),
    ];
    ext_defs.sort_by_key(|d| (d.range.start, d.at));
    let ext_refs = vec![Ref {
        symbol: sym("ext-lib", "internal_helper()."),
        at: at(EXT_LIB, "internal_helper();", 0, 0),
    }];

    let doc = |path: &str, defs: Vec<Def>, refs: Vec<Ref>| Document {
        path: path.into(),
        defs,
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    };
    let mut documents = vec![
        doc("crates/app/src/main.rs", app_defs, app_refs),
        doc("crates/core-lib/src/lib.rs", core_defs, core_refs),
        doc("crates/ext-lib/src/lib.rs", ext_defs, ext_refs),
        doc("crates/test-base/src/lib.rs", test_base_defs, Vec::new()),
        doc("crates/testkit/src/lib.rs", testkit_defs, testkit_refs),
    ];
    documents.sort_by(|a, b| a.path.cmp(&b.path));

    let target = |name: &str, kind: &str, src: &str| Target {
        name: name.into(),
        kind: vec![kind.into()],
        src_path: src.into(),
        optional_feature: false,
        ..Default::default()
    };
    let dd = |v: &[&str]| with_dev_deps.then(|| v.iter().map(|s| s.to_string()).collect());
    let ws = Workspace {
        packages: vec![
            Package {
                name: "app".into(),
                dir: "crates/app".into(),
                description: None,
                targets: vec![target("app", "bin", "crates/app/src/main.rs")],
                deps: Some(vec!["core-lib".into()]),
                dev_deps: dd(&["testkit"]),
                ..Default::default()
            },
            Package {
                name: "core-lib".into(),
                dir: "crates/core-lib".into(),
                description: None,
                targets: vec![target("core_lib", "lib", "crates/core-lib/src/lib.rs")],
                deps: Some(Vec::new()),
                dev_deps: dd(&[]),
                ..Default::default()
            },
            Package {
                name: "ext-lib".into(),
                dir: "crates/ext-lib".into(),
                description: None,
                targets: vec![target("ext_lib", "lib", "crates/ext-lib/src/lib.rs")],
                deps: Some(Vec::new()),
                dev_deps: dd(&[]),
                ..Default::default()
            },
            Package {
                name: "test-base".into(),
                dir: "crates/test-base".into(),
                description: None,
                targets: vec![target("test_base", "lib", "crates/test-base/src/lib.rs")],
                deps: Some(Vec::new()),
                dev_deps: dd(&[]),
                ..Default::default()
            },
            Package {
                name: "testkit".into(),
                dir: "crates/testkit".into(),
                description: None,
                targets: vec![target("testkit", "lib", "crates/testkit/src/lib.rs")],
                deps: Some(vec!["core-lib".into(), "test-base".into()]),
                dev_deps: dd(&[]),
                ..Default::default()
            },
        ],
    };
    (Index { documents, symbols }, ws)
}

fn run(with_dev_deps: bool) -> (atlas_model::Atlas, atlas_extract::BuildReport) {
    let (index, ws) = make_input(with_dev_deps);
    let read = |p: &str| {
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
    atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "demo".into(),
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
fn report_splits_dev_crates_requests_const_tests_derived_calls_and_reach() {
    let (atlas, report) = run(true);

    // N1 + D4: testkit and test-base become Role::TestOnly and leave the graph; tests calling
    // through testkit still reach core_lib::work as their entry function, and report.excludedCrates
    // explains why both crates are absent from the public graph.
    let crates: Vec<&str> = atlas.crates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(crates, ["app", "core-lib", "ext-lib"]);
    assert_eq!(report.workspace_crates, 5);
    assert_eq!(report.graph_crates, 3);
    assert_eq!(
        report.workspace_crates,
        report.graph_crates + report.excluded_crates.len()
    );
    let excluded: Vec<(&str, ExcludedCrateReason, usize, usize, usize)> = report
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
        excluded,
        [
            ("test-base", ExcludedCrateReason::DevOnly, 0, 0, 1),
            ("testkit", ExcludedCrateReason::DevOnly, 0, 0, 1),
        ]
    );
    let fn_ids: Vec<&str> = atlas.base.functions.iter().map(|f| f.id.as_str()).collect();
    assert!(
        fn_ids
            .iter()
            .all(|id| !id.starts_with("testkit::") && !id.starts_with("test_base::"))
    );
    let via = atlas
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|t| t.name == "tests::via_testkit")
        .expect("via_testkit");
    assert_eq!(
        via.entry.as_deref(),
        Some(&["core_lib::work".to_string()][..])
    );

    // N1: ext-lib stays in the graph, and its 2 unreached functions are counted in outsideWorkspace.
    // Graph has 8 functions: app(4) + core-lib(2) + ext-lib(2).
    // Reached from bin:app: app(4) + core_lib::work(1) = 5. Unreached: unused_core(1) + ext-lib(2) = 3.
    assert_eq!(report.functions, 8);
    assert_eq!(report.reached, 5);
    assert_eq!(report.reached_ratio, 0.625);
    assert_eq!(report.unreached.total, 3);
    assert_eq!(report.unreached.nowhere, 3);
    assert_eq!(report.unreached.outside_workspace, 2);
    assert_eq!(report.unreached.outside_workspace_crates, ["ext-lib"]);
    assert_eq!(
        report.unreached.nowhere_breakdown.scope,
        ReachScope::Complete
    );
    assert_eq!(report.unreached.nowhere_breakdown.test_only, Some(0));
    assert_eq!(report.unreached.nowhere_breakdown.example_only, Some(0));
    assert_eq!(report.unreached.nowhere_breakdown.test_and_example, Some(0));
    assert_eq!(report.unreached.nowhere_breakdown.unreached, Some(3));

    // N3: HTTP client requests split into externalRequests, unknownUrlRequests, unmatchedRequests.
    assert_eq!(
        report.adapters.external_requests,
        ["GET https://api.github.com/repos/a/b (crates/app/src/main.rs:10)"]
    );
    assert_eq!(
        report.adapters.unknown_url_requests,
        ["GET (crates/app/src/main.rs:14)"]
    );
    assert_eq!(
        report.adapters.unmatched_requests,
        ["GET /v1/missing (crates/app/src/main.rs:19)"]
    );

    // N4: 3 tests have empty entry (tests_const_only, tests_static_only, tests_local_only);
    // only the 2 referencing production workspace const/static count in testsConstOnly.
    assert_eq!(report.tests, 5);
    assert_eq!(report.tests_without_entry, 3);
    assert_eq!(report.tests_const_only, 2);

    // N5: 4 noDefinition calls in graph functions:
    // - app::main: Cfg::default() (derived)
    // - core_lib::work: Cfg::default() (derived), Cfg::clone() (derived), Manual::custom() (not derived)
    // unresolvedCalls and unresolvedCallRatio stay unchanged.
    assert_eq!(report.call_sites.no_definition, 4);
    assert_eq!(report.call_sites.no_definition_derived, 3);
    assert_eq!(report.unresolved_calls, 4);
    assert_eq!(report.derived_calls.total, 3);
    // This build uses an external SCIP index. The source diagnosis stays visible
    // alongside the absence of the generated MIR bodies.
    assert_eq!(report.derived_calls.resolved, 0);
    assert_eq!(report.derived_calls.partial, 0);
    assert_eq!(report.derived_calls.unresolved, 3);
    assert_eq!(report.derived_calls.linked, 0);
    assert_eq!(
        report.derived_calls.unresolved_reasons["missing_mir_body"],
        3
    );
    assert_eq!(report.derived_calls.unresolved_sites.len(), 3);
}

#[test]
fn old_workspace_without_dev_deps_keeps_previous_behavior() {
    let (atlas, report) = run(false);
    let crates: Vec<&str> = atlas.crates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        crates,
        ["app", "core-lib", "ext-lib", "test-base", "testkit"]
    );
    assert_eq!(report.unreached.outside_workspace, 0);
    assert!(report.unreached.outside_workspace_crates.is_empty());
    assert_eq!(report.workspace_crates, 5);
    assert_eq!(report.graph_crates, 5);
    assert!(report.excluded_crates.is_empty());
}

fn empty_repo() -> Repo {
    Repo {
        name: "demo".into(),
        badge: None,
        example: None,
        version: None,
        lang: None,
    }
}

fn empty_commit() -> BaseCommit {
    BaseCommit {
        sha: "0000000".into(),
        title: None,
        pr: None,
        merged_at: None,
    }
}

fn target(name: &str, kind: &str, src: &str, optional_feature: bool) -> Target {
    Target {
        name: name.into(),
        kind: vec![kind.into()],
        src_path: src.into(),
        optional_feature,
        ..Default::default()
    }
}

fn make_doc(path: &str, defs: Vec<Def>, refs: Vec<Ref>) -> Document {
    Document {
        path: path.into(),
        defs,
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    }
}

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
