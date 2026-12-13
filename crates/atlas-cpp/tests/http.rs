//! fixtures/cpp-http against its hand-written answer (expected.json, C2-4): every function, edge
//! and command it lists, the routes and gRPC methods as commands, the inline handlers and command
//! id collisions in the report. The answer names functions by their signature; they are matched
//! to the data's by file and line. Built through a CMake configure, since the targets and the
//! test program (CTest) come from it. Without libclang or cmake the test says so and passes.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-http")
}

fn skip() -> bool {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 C/C++ 고정 사례를 건너뜀: {e}");
        return true;
    }
    if std::process::Command::new("cmake")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("SKIP: cmake가 없어 cpp-http 사례를 건너뜀");
        return true;
    }
    false
}

fn build(build_dir: &std::path::Path) -> atlas_cpp::Built {
    // the fixture's atlas.toml (exclude shim/) and a build folder of the test's own
    let toml = std::fs::read_to_string(fixture().join("atlas.toml")).expect("atlas.toml");
    let dir = serde_json::to_string(&build_dir.display().to_string()).expect("string");
    let config = Config::from_toml(&format!("{toml}\n[cpp]\nbuild_dir = {dir}\n")).expect("config");
    atlas_cpp::build(&atlas_cpp::Options {
        dir: fixture(),
        compile_commands: None,
        jobs: 2,
        worker: None,
        repo: Repo {
            name: "cpp-http".into(),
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
        config: &config,
    })
    .expect("build")
}

fn expected() -> Value {
    let text = std::fs::read_to_string(fixture().join("expected.json")).expect("expected.json");
    serde_json::from_str(&text).expect("expected.json JSON")
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

#[test]
#[cfg_attr(windows, ignore = "fixture uses Itanium <cxxabi.h>")]
fn routes_grpc_methods_and_requests_as_the_answer_has_them() {
    if skip() {
        return;
    }
    let tmp = std::env::temp_dir().join(format!("atlas-cpp-test-{}-http", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let b = build(&tmp.join("build"));
    let exp = expected();
    let base = &b.atlas.base;
    assert_eq!(b.report.targets_from, "cmake");
    assert_eq!(b.report.failed_units.len(), 0);
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    let data = serde_json::to_value(&b.atlas).expect("data");
    let v = atlas_model::validate(&data);
    assert!(v.ok(), "{:?}", v.errors);

    // the test program's code (C2-2, the answer's testCode) is not in the graph, like Rust's
    // Role::Test and Role::TestOnly: not its functions, their edges or its main's command
    let test_code: BTreeSet<String> = exp["testCode"]
        .as_array()
        .expect("testCode")
        .iter()
        .map(|t| s(t, "key"))
        .collect();
    assert_eq!(
        data["tests"][0]["name"], "route_test",
        "the CTest test program is a test"
    );

    // functions: the answer's key for each data id, by file and line
    let mut key_at: HashMap<(String, u64), (String, String)> = HashMap::new();
    for f in exp["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .filter(|f| !test_code.contains(&s(f, "key")))
    {
        let at = (s(f, "file"), f["line"].as_u64().expect("line"));
        let old = key_at.insert(at.clone(), (s(f, "key"), s(f, "target")));
        assert!(old.is_none(), "two answer functions at {at:?}");
    }
    let mut key_of: HashMap<&str, String> = HashMap::new();
    let mut found = BTreeSet::new();
    for f in &base.functions {
        let at = (f.file.clone(), u64::from(f.line));
        let (key, target) = key_at
            .get(&at)
            .unwrap_or_else(|| panic!("not in the answer: {} {at:?}", f.id));
        // a header's function has no one target in the answer
        if !target.is_empty() {
            assert_eq!(&f.krate, target, "{key}");
        }
        key_of.insert(f.id.as_str(), key.clone());
        found.insert(key.clone());
    }
    let want: BTreeSet<String> = key_at.values().map(|(k, _)| k.clone()).collect();
    assert_eq!(found, want);
    let key = |id: &str| key_of.get(id).cloned().unwrap_or_else(|| id.to_string());

    // edges, with net edges inferred and named after the route
    let got: BTreeSet<(String, String, String, String)> = base
        .edges
        .iter()
        .map(|e| {
            let via = e.via.clone().unwrap_or_default();
            (key(&e.from), key(&e.to), e.kind.as_str().to_string(), via)
        })
        .collect();
    let want: BTreeSet<(String, String, String, String)> = exp["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .filter(|e| !test_code.contains(&s(e, "from")) && !test_code.contains(&s(e, "to")))
        .map(|e| (s(e, "from"), s(e, "to"), s(e, "kind"), s(e, "via")))
        .collect();
    assert_eq!(got, want);
    assert_eq!(got.len(), base.edges.len(), "an edge twice");
    for e in base.edges.iter().filter(|e| e.kind.as_str() == "net") {
        assert!(e.conf.is_some(), "net edges are inferred");
    }

    // commands: mains by root; routes and gRPC methods by verb, path, root and registration
    let commands = exp["commands"].as_array().expect("commands");
    let mains: BTreeSet<String> = commands
        .iter()
        .filter(|c| s(c, "stage") == "C1" && !test_code.contains(&s(c, "root")))
        .map(|c| s(c, "root"))
        .collect();
    let got_mains: BTreeSet<String> = base
        .commands
        .iter()
        .filter(|c| c.id.starts_with("bin:"))
        .map(|c| key(&c.root))
        .collect();
    assert_eq!(got_mains, mains);
    let routes: BTreeSet<(String, String, String, String, String)> = commands
        .iter()
        .filter(|c| s(c, "stage") == "C2" && c.get("inline").is_none())
        .map(|c| {
            (
                s(c, "group"),
                s(c, "verb"),
                s(c, "path"),
                s(c, "root"),
                s(c, "reg"),
            )
        })
        .collect();
    let got_routes: BTreeSet<(String, String, String, String, String)> = base
        .commands
        .iter()
        .filter(|c| !c.id.starts_with("bin:"))
        .map(|c| {
            (
                c.group.clone(),
                c.verb.clone(),
                c.label.clone(),
                key(&c.root),
                c.reg.clone().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(got_routes, routes);
    let ids: BTreeSet<&str> = base.commands.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids.len(), base.commands.len(), "ids are kept apart");
    for id in [
        "GET /orders (shop_crow)",
        "POST /orders (shop_drogon)",
        "gRPC Billing.Charge",
        "FALLBACK *",
        "FALLBACK * #2",
        "gRPC Ledger.Total",
    ] {
        assert!(ids.contains(id), "{id}");
    }

    // the report: inline handlers, collisions, nothing unmatched
    let a = &b.report.adapters;
    let inline: BTreeSet<String> = commands
        .iter()
        .filter_map(|c| c.get("inline").and_then(Value::as_str).map(String::from))
        .collect();
    assert_eq!(
        a.inline_handlers.iter().cloned().collect::<BTreeSet<_>>(),
        inline
    );
    assert_eq!(a.routes, 38);
    assert_eq!(a.rpcs, 7);
    assert!(
        a.unmatched_requests.is_empty(),
        "{:?}",
        a.unmatched_requests
    );
    assert_eq!(
        a.command_collisions,
        [
            "DELETE /admin/orders src/beast2_main.cpp:81 src/crow_main.cpp:38",
            "FALLBACK * src/fallback_main.cpp:27 src/fallback_main.cpp:28",
            "GET /orders src/beast2_main.cpp:49 src/beast_main.cpp:53 src/crow_main.cpp:35 src/drogon_main.cpp:19",
            "GET /stock src/beast2_main.cpp:48 src/fallback_main.cpp:26",
            "POST /orders src/beast_main.cpp:49 src/crow_main.cpp:36 src/drogon_main.cpp:20",
        ]
    );
    assert_eq!(b.report.edges.get("net"), Some(&3));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn literal_paths_and_route_patterns() {
    assert_eq!(
        atlas_cpp::http::literal_text(r#"R"(/api/orders/(\d+))""#).as_deref(),
        Some(r"/api/orders/(\d+)")
    );
    assert!(atlas_cpp::http::route_matches(
        "/orders/<int>",
        "/orders/12"
    ));
    assert!(atlas_cpp::http::route_matches(
        "/api/stock/:sku",
        "/api/stock/a-1"
    ));
    assert!(!atlas_cpp::http::route_matches(
        "/api/stock/:sku",
        "/api/stock"
    ));
}
