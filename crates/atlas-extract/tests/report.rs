//! End-to-end tests for 15-4 report fields and dev-only / outside-workspace crate handling
//! (N1, N3~N5, reached/reachedRatio). The SCIP index is written here by hand.
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_extract::{Input, config::Config};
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
            },
            Package {
                name: "core-lib".into(),
                dir: "crates/core-lib".into(),
                description: None,
                targets: vec![target("core_lib", "lib", "crates/core-lib/src/lib.rs")],
                deps: Some(Vec::new()),
                dev_deps: dd(&[]),
            },
            Package {
                name: "ext-lib".into(),
                dir: "crates/ext-lib".into(),
                description: None,
                targets: vec![target("ext_lib", "lib", "crates/ext-lib/src/lib.rs")],
                deps: Some(Vec::new()),
                dev_deps: dd(&[]),
            },
            Package {
                name: "test-base".into(),
                dir: "crates/test-base".into(),
                description: None,
                targets: vec![target("test_base", "lib", "crates/test-base/src/lib.rs")],
                deps: Some(Vec::new()),
                dev_deps: dd(&[]),
            },
            Package {
                name: "testkit".into(),
                dir: "crates/testkit".into(),
                description: None,
                targets: vec![target("testkit", "lib", "crates/testkit/src/lib.rs")],
                deps: Some(vec!["core-lib".into(), "test-base".into()]),
                dev_deps: dd(&[]),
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

    // N1: testkit and test-base become Role::TestOnly and leave the graph; tests calling through
    // testkit still reach core_lib::work as their entry function.
    let crates: Vec<&str> = atlas.crates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(crates, ["app", "core-lib", "ext-lib"]);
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
    assert_eq!(report.derived_calls.resolved, 3);
    assert_eq!(report.derived_calls.partial, 0);
    assert_eq!(report.derived_calls.unresolved, 0);
    assert_eq!(report.derived_calls.linked, 0);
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
}
