//! C-1: test programs and the libraries only they link stay out of production's graph, while
//! tests still find their entries through them. Each fixture is a CMake build whose File API
//! reply and CTestTestfile.cmake are written by hand next to the compile commands, built with
//! the real libclang.
use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// A CMake target: name, type, sources, the targets it links, installed.
type Target<'a> = (&'a str, &'a str, &'a [&'a str], &'a [&'a str], bool);

/// Builds `files` as the CMake targets `targets`, ctest running the executables `ctests`.
fn cmake(
    name: &str,
    files: &[(&str, &str)],
    targets: &[Target],
    ctests: &[&str],
    toml: &str,
) -> Built {
    cmake_with(name, files, targets, ctests, toml, false)
}

fn cmake_with(
    name: &str,
    files: &[(&str, &str)],
    targets: &[Target],
    ctests: &[&str],
    toml: &str,
    isystem_root: bool,
) -> Built {
    let tmp = std::env::temp_dir().join(format!("atlas-c1-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let dir = atlas_cpp::paths::simplify(tmp.canonicalize().unwrap());
    let write = |p: &Path, s: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    };
    let include = format!("-I{}", dir.join("include").display());
    let mut commands = Vec::new();
    for &(path, contents) in files {
        let file = dir.join(path);
        write(&file, contents);
        if path.ends_with(".cpp") {
            let mut args = vec![
                "clang++".to_string(),
                "-std=c++20".to_string(),
                include.clone(),
            ];
            if isystem_root {
                args.push("-isystem".to_string());
                args.push(dir.display().to_string());
            }
            args.push("-c".to_string());
            args.push(file.display().to_string());
            commands.push(json!({"directory": dir, "file": file, "arguments": args}));
        }
    }
    let program = |t: &str| dir.join("bin").join(format!("{t}.exe"));
    let reply = dir.join(".cmake/api/v1/reply");
    let mut list = Vec::new();
    for &(t, kind, sources, links, installed) in targets {
        let mut target = json!({"name": t, "id": t, "type": kind,
            "dependencies": links.iter().map(|l| json!({"id": l, "backtrace": 0})).collect::<Vec<_>>(),
            "sources": sources.iter().map(|s| json!({"path": s})).collect::<Vec<_>>(),
            "backtraceGraph": {"commands": ["target_link_libraries"], "nodes": [{"command": 0}]}});
        if kind == "EXECUTABLE" {
            write(&program(t), "");
            target["artifacts"] = json!([{"path": program(t)}]);
        }
        if installed {
            target["install"] =
                json!({"prefix": {"path": "C:/install"}, "destinations": [{"path": "lib"}]});
        }
        write(&reply.join(format!("{t}.json")), &target.to_string());
        list.push(json!({"id": t, "jsonFile": format!("{t}.json")}));
    }
    let model =
        json!({"paths": {"source": dir, "build": dir}, "configurations": [{"targets": list}]});
    write(&reply.join("model.json"), &model.to_string());
    let index = json!({"reply": {"codemodel-v2": {"jsonFile": "model.json"}}});
    write(&reply.join("index-1.json"), &index.to_string());
    let ctest: String = (ctests.iter())
        .map(|t| {
            format!(
                "add_test({t} \"{}\")\n",
                program(t).display().to_string().replace('\\', "/")
            )
        })
        .collect();
    write(&dir.join("CTestTestfile.cmake"), &ctest);
    let db = dir.join("compile_commands.json");
    write(&db, &serde_json::to_string(&commands).unwrap());
    let config = Config::from_toml(toml).unwrap();
    let b = build(&Options {
        dir,
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: name.into(),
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
    .unwrap();
    let _ = fs::remove_dir_all(tmp);
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    assert!(
        b.report.failed_units.is_empty(),
        "{:?}",
        b.report.failed_units
    );
    assert_eq!(b.report.targets_from, "cmake");
    b
}

const PROD_HPP: &str = r#"#pragma once
struct Iface { virtual ~Iface() {} virtual int run(); };
struct RealImpl : Iface { int run() override; };
struct Solo { virtual int go(); };
struct Stats { int locked(); int spare(); };
using Handler = int (Stats::*)();
struct Named { Handler first, second; };
struct Other {};
int helper(int x);
int helper(Other o);
template <class T> int twice(T t) { return helper(t); }
int prod_api(int x);
int use_iface(Iface* i);
int call_solo(Solo* s);
int make_real();
int prod_dispatch(int (*cb)(int));
int prod_handler(int x);
int prod_other(int x);
int prod_cb(int x);
int prod_unresolved(int (*f)(int));
int named(Stats& obj, const Named& row);
int use_twice();
int use_relay();
void prod_register(int (*cb)(int));
int fire();
"#;

const MAP_HPP: &str = r#"#pragma once
#include <string>
#include <type_traits>
#include <utility>
struct MyKey {};
template<class K, class V> struct Map {
    using Entry = std::pair<K, V>;
    static int stamp() { return 0; }
    template<class U, std::enable_if_t<std::is_integral_v<U>, int> = 0>
    int hash_key(U) const { return 11; }
    template<class U, std::enable_if_t<!std::is_integral_v<U>, int> = 0>
    int hash_key(const U&) const { return 33; }
    int do_insert(const Entry& v) const { return hash_key(v.first); }
};
"#;

const ADAPTER_HPP: &str = "template<int (*F)(int)> int adapter(int n) { return F(n); }\n";
const RELAY_HPP: &str = "#pragma once\n#include \"adapter.hpp\"\ntemplate<int (*F)(int)> int relay(int n) { return adapter<F>(n); }\n";

const PROD_CPP: &str = r#"#include "prod.hpp"
#include "map.hpp"
#include "relay.hpp"
int Iface::run() { return 0; }
int RealImpl::run() { return 1; }
int Solo::go() { return 2; }
int use_iface(Iface* i) { return i->run(); }
int call_solo(Solo* s) { return s->go(); }
int make_real() { RealImpl r; Solo s; return use_iface(&r) + call_solo(&s); }
int helper(int x) { return x; }
int helper(Other) { return 0; }
int use_twice() { return twice(1); }
int prod_handler(int x) { return x; }
int prod_other(int x) { return x + 1; }
int prod_cb(int x) { return x + 2; }
int prod_dispatch(int (*cb)(int)) { return cb(1); }
int prod_unresolved(int (*f)(int)) { return f(3); }
int Stats::locked() { return 1; }
int Stats::spare() { return 5; }
Named prod_row{.second = &Stats::locked};
int named(Stats& obj, const Named& row) { return (obj.*row.second)(); }
int prod_api(int x) { return prod_dispatch(&prod_handler) + x; }
Map<MyKey, int> product;
int use_relay() { return relay<prod_handler>(1); }
static int (*g_cb)(int);
void prod_register(int (*cb)(int)) { g_cb = cb; }
int fire() { return g_cb(6); }
int setup() { prod_register(&prod_handler); return fire(); }
"#;

const APP_CPP: &str = r#"#include "prod.hpp"
int main() { Stats s; return prod_api(0) + make_real() + use_twice() + use_relay() + named(s, Named{}); }
"#;

const TESTUTIL_CPP: &str = r#"#include "prod.hpp"
#include "map.hpp"
#include "relay.hpp"
struct MockImpl : Iface { int run() override { return 9; } };
struct MockSolo : Solo { int go() override { return 8; } };
int t_mock() { MockImpl m; MockSolo s; return use_iface(&m) + call_solo(&s); }
Named test_row{.second = &Stats::spare};
int t_run(int (*f)(int)) { return f(4); }
int t_unresolved(int (*f)(int)) { return f(5); }
int t_helper() { prod_register(&prod_other); return prod_api(1) + prod_dispatch(&prod_other); }
int numeric = Map<int, int>::stamp();
int t_twice() { return twice(Other{}); }
int t_relay() { return relay<prod_other>(2); }
__attribute__((nodebug)) int t_nodebug() { return 0; }
"#;

const TESTOBJ_CPP: &str = "#include \"prod.hpp\"\nint t_obj() { return prod_cb(7); }\n";

const UNIT_TESTS_CPP: &str = r#"int t_helper(); int t_mock(); int t_twice(); int t_relay(); int t_obj();
int main() { return t_helper() + t_mock() + t_twice() + t_relay() + t_obj(); }
"#;

const CB_TESTS_CPP: &str =
    "#include \"prod.hpp\"\nint t_run(int (*f)(int));\nint main() { return t_run(&prod_cb); }\n";

const EXCLUDE: &str = "[cpp]\nexclude = [\"include/adapter.hpp\"]\n";

fn files(tests: bool, app: bool) -> Vec<(&'static str, &'static str)> {
    let mut f = vec![
        ("include/prod.hpp", PROD_HPP),
        ("include/map.hpp", MAP_HPP),
        ("include/adapter.hpp", ADAPTER_HPP),
        ("include/relay.hpp", RELAY_HPP),
        ("src/prod.cpp", PROD_CPP),
    ];
    if app {
        f.push(("app/main.cpp", APP_CPP));
    }
    if tests {
        f.extend([
            ("testutil/testutil.cpp", TESTUTIL_CPP),
            ("tests/testobj.cpp", TESTOBJ_CPP),
            ("tests/unit_tests.cpp", UNIT_TESTS_CPP),
            ("tests/cb_tests.cpp", CB_TESTS_CPP),
        ]);
    }
    f
}

/// prod_lib, installed or linked by prod_app; with `tests`, the test programs and testutil
/// (static) and testobj (object), which only they link.
fn project(name: &str, tests: bool, app: bool) -> Built {
    let mut targets: Vec<Target> =
        vec![("prod_lib", "STATIC_LIBRARY", &["src/prod.cpp"], &[], !app)];
    if app {
        targets.push((
            "prod_app",
            "EXECUTABLE",
            &["app/main.cpp"],
            &["prod_lib"],
            false,
        ));
    }
    if tests {
        targets.extend([
            (
                "testutil",
                "STATIC_LIBRARY",
                &["testutil/testutil.cpp"][..],
                &["prod_lib"][..],
                false,
            ),
            (
                "testobj",
                "OBJECT_LIBRARY",
                &["tests/testobj.cpp"],
                &["prod_lib"],
                false,
            ),
            (
                "unit_tests",
                "EXECUTABLE",
                &["tests/unit_tests.cpp"],
                &["testutil", "testobj", "prod_lib"],
                false,
            ),
            (
                "cb_tests",
                "EXECUTABLE",
                &["tests/cb_tests.cpp"],
                &["testutil", "prod_lib"],
                false,
            ),
        ]);
    }
    let ctests: &[&str] = if tests {
        &["unit_tests", "cb_tests"]
    } else {
        &[]
    };
    cmake(name, &files(tests, app), &targets, ctests, EXCLUDE)
}

fn function<'a>(b: &'a Built, name: &str) -> &'a str {
    let found: Vec<_> = (b.atlas.base.functions.iter())
        .filter(|f| f.name == name)
        .collect();
    assert_eq!(found.len(), 1, "{name}");
    &found[0].id
}

/// The functions `from` calls, with each edge's kind and `via`.
type Calls = BTreeSet<(String, String, Option<String>)>;

fn calls(b: &Built, from: &str) -> Calls {
    let from = function(b, from);
    (b.atlas.base.edges.iter())
        .filter(|e| e.from == from)
        .map(|e| (e.to.clone(), e.kind.as_str().into(), e.via.clone()))
        .collect()
}

fn entry(b: &Built, test: &str) -> BTreeSet<String> {
    let t = b.atlas.tests.iter().flatten().find(|t| t.name == test);
    t.and_then(|t| t.entry.clone())
        .into_iter()
        .flatten()
        .collect()
}

fn set<const N: usize>(items: [(&str, EdgeKind, Option<&str>); N]) -> Calls {
    (items.into_iter())
        .map(|(to, kind, via)| {
            (
                format!("prod_lib::{to}"),
                kind.as_str().into(),
                via.map(str::to_string),
            )
        })
        .collect()
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|n| format!("prod_lib::{n}")).collect()
}

#[test]
fn test_only_libraries_leave_production_and_tests_still_find_entries() {
    let tested = project("tested", true, true);
    let alone = project("alone", false, true);
    let installed = project("installed", true, false);
    for b in [&tested, &installed] {
        // testutil (static) and testobj (object) only tests link: code only tests use
        let files: BTreeSet<&str> = (b.atlas.base.functions.iter())
            .map(|f| f.file.as_str())
            .collect();
        assert!(files.iter().all(|f| !f.starts_with("test")), "{files:?}");
        assert!(files.contains("src/prod.cpp"), "{files:?}");
        // the test programs alone, not the libraries only they link
        let mut programs = b.report.tests_api.test_targets.clone();
        programs.sort();
        assert_eq!(programs, ["cb_tests", "unit_tests"]);
        // main -> t_helper (testutil) -> prod_api, prod_dispatch and the prod_other it hands
        // prod_dispatch; main -> t_obj (testobj) -> prod_cb
        let unit = entry(b, "unit_tests");
        let want = names(&["prod_api", "prod_dispatch", "prod_other", "prod_cb"]);
        assert!(unit.is_superset(&want), "{unit:?}");
        // a test whose only way into production is a callback testutil calls
        assert_eq!(entry(b, "cb_tests"), names(&["prod_cb"]));
    }
    let b = &tested;
    // MockImpl and MockSolo override nothing in production: Solo::go keeps its plain call
    assert_eq!(
        calls(b, "use_iface"),
        set([
            ("Iface::run", EdgeKind::Dyn, None),
            ("RealImpl::run", EdgeKind::Dyn, None)
        ])
    );
    assert_eq!(
        calls(b, "call_solo"),
        set([("Solo::go", EdgeKind::Call, None)])
    );
    // production's callbacks, member-pointer rows and unresolved sites only
    let cb = Some("cb 함수 포인터");
    assert_eq!(
        calls(b, "prod_api"),
        set([
            ("prod_dispatch", EdgeKind::Call, None),
            ("prod_handler", EdgeKind::Dyn, cb)
        ])
    );
    // testutil registers prod_other too: a test's value does not reach production's call
    let g_cb = Some("g_cb 함수 포인터");
    assert_eq!(
        calls(b, "fire"),
        set([("prod_handler", EdgeKind::Dyn, g_cb)])
    );
    let row = Some("Named.second 함수 포인터");
    assert_eq!(
        calls(b, "named"),
        set([("Stats::locked", EdgeKind::Dyn, row)])
    );
    assert_eq!(b.report.indirect.unresolved_at, ["src/prod.cpp:17 f"]);
    // production's instantiations and IR: Map<int, int> and twice(Other) are the tests', and
    // twice stays IR-covered though testutil's IR has a body without debug lines
    assert_eq!(
        calls(b, "Map::do_insert"),
        BTreeSet::from([(
            "include::Map::hash_key(const U &) const".to_string(),
            "call".to_string(),
            None
        )])
    );
    assert_eq!(
        calls(b, "twice"),
        set([("helper(int)", EdgeKind::Call, None)])
    );
    assert_eq!(
        calls(b, "relay"),
        set([("prod_handler", EdgeKind::Call, Some("mono"))])
    );
    // production's graph is the one built without the tests
    let shape = |b: &Built| {
        let f = b.atlas.base.functions.iter();
        f.map(|f| (f.id.clone(), f.file.clone(), f.line))
            .collect::<Vec<_>>()
    };
    assert_eq!(shape(&tested), shape(&alone));
    assert_eq!(tested.atlas.base.edges, alone.atlas.base.edges);
    assert_eq!(
        tested.report.indirect.unresolved_at,
        alone.report.indirect.unresolved_at
    );
}

#[test]
fn a_library_only_tests_link_is_the_product_without_another() {
    let b = cmake(
        "library-only",
        &[
            ("src/core.cpp", "int core_fn(int x) { return x * 2; }\n"),
            (
                "tests/t.cpp",
                "int core_fn(int x);\nint main() { return core_fn(1); }\n",
            ),
        ],
        &[
            ("core", "STATIC_LIBRARY", &["src/core.cpp"], &[], false),
            (
                "unit_tests",
                "EXECUTABLE",
                &["tests/t.cpp"],
                &["core"],
                false,
            ),
        ],
        &["unit_tests"],
        "",
    );
    let ids: Vec<&str> = b
        .atlas
        .base
        .functions
        .iter()
        .map(|f| f.id.as_str())
        .collect();
    assert_eq!(ids, ["core::core_fn"]);
    assert_eq!(b.report.tests_api.test_targets, ["unit_tests"]);
    assert_eq!(
        entry(&b, "unit_tests"),
        BTreeSet::from(["core::core_fn".to_string()])
    );
}

const SHARED_HPP: &str = r#"#pragma once
struct Guard { Guard(); ~Guard(); };
struct Alpha { void process(); };
void sink(int x);
template <class H> void handle(H& h) { h.process(); }
inline int shared_work(int x) { Guard g; sink(x); return x; }
inline void shared_handle() { Alpha a; handle(a); }
"#;

/// The shared header's functions and the edges from them, the production unit in `prod` and
/// the test unit in `test` (units go in path order).
fn shared(name: &str, prod: &str, test: &str) -> (Vec<String>, Vec<atlas_model::schema::Edge>) {
    let defs = "#include \"shared.hpp\"\nGuard::Guard() {}\nGuard::~Guard() {}\nvoid Alpha::process() {}\nvoid sink(int) {}\n";
    let b = cmake(
        name,
        &[
            ("include/shared.hpp", SHARED_HPP),
            ("src/defs.cpp", defs),
            (
                prod,
                "#include \"shared.hpp\"\nint prod_main() { shared_handle(); return shared_work(1); }\n",
            ),
            (
                test,
                "#include \"shared.hpp\"\nint main() { shared_handle(); return shared_work(2); }\n",
            ),
        ],
        &[
            (
                "prod_lib",
                "STATIC_LIBRARY",
                &[prod, "src/defs.cpp"],
                &[],
                true,
            ),
            ("unit_tests", "EXECUTABLE", &[test], &["prod_lib"], false),
        ],
        &["unit_tests"],
        "",
    );
    let header: Vec<String> = (b.atlas.base.functions.iter())
        .filter(|f| f.file == "include/shared.hpp")
        .map(|f| f.id.clone())
        .collect();
    let edges = (b.atlas.base.edges.iter())
        .filter(|e| header.contains(&e.from))
        .cloned()
        .collect();
    (header, edges)
}

#[test]
fn header_facts_do_not_depend_on_whether_a_test_unit_comes_first() {
    let prod_first = shared("prod-first", "a/prod.cpp", "b/test.cpp");
    let test_first = shared("test-first", "b/prod.cpp", "a/test.cpp");
    let found: BTreeSet<(&str, &str)> = (prod_first.1.iter())
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    for want in [
        ("include::shared_work", "prod_lib::sink"),
        ("include::shared_work", "prod_lib::Guard::~Guard"),
        ("include::handle", "prod_lib::Alpha::process"),
    ] {
        assert!(found.contains(&want), "{want:?} in {found:?}");
    }
    assert_eq!(prod_first, test_first);
}

#[test]
fn test_only_mocks_do_not_pollute_poly_origins_out_params_or_internal_virtuals() {
    let header = r#"#pragma once
struct Iter {
    virtual ~Iter() {}
    virtual int next() = 0;
};
struct ProdIter : Iter {
    int next() override;
};
struct Factory {
    virtual ~Factory() {}
    virtual void create(Iter** out) = 0;
};
struct ProdFactory : Factory {
    void create(Iter** out) override;
};
struct Worker {
    virtual ~Worker() {}
    virtual int run(Iter* it) = 0;
};
struct RealWorker : Worker {
    int run(Iter* it) override { return it->next(); }
};
int use_factory(Factory* f);
"#;
    let prod_src = r#"#include "internal.hpp"
int ProdIter::next() { return 1; }
void ProdFactory::create(Iter** out) { *out = new ProdIter(); }
int use_factory(Factory* f) {
    Iter* it = nullptr;
    f->create(&it);
    return it ? it->next() : 0;
}
int prod_entry() {
    ProdFactory f;
    RealWorker w;
    return use_factory(&f) + w.run(new ProdIter());
}
"#;
    let mock_src = r#"#include "internal.hpp"
struct MockIter : Iter {
    int next() override { return 99; }
};
struct MockFactory : Factory {
    void create(Iter** out) override { *out = new MockIter(); }
};
int run_mock() {
    MockFactory mf;
    RealWorker w;
    return use_factory(&mf) + w.run(new MockIter());
}
"#;
    let test_src = "int run_mock();\nint main() { return run_mock(); }\n";

    let run_order = |tag: &str, prod_path: &str, mock_path: &str, test_path: &str| {
        let tmp = std::env::temp_dir().join(format!("atlas-c1c2-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let dir = atlas_cpp::paths::simplify(tmp.canonicalize().unwrap());
        let write = |p: &Path, s: &str| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, s).unwrap();
        };
        let inc = format!("-I{}", dir.join("src").display());
        let mut commands = Vec::new();
        for &(path, body) in &[
            ("src/internal.hpp", header),
            (prod_path, prod_src),
            (mock_path, mock_src),
            (test_path, test_src),
        ] {
            let file = dir.join(path);
            write(&file, body);
            if path.ends_with(".cpp") {
                commands.push(json!({
                    "directory": dir,
                    "file": file,
                    "arguments": ["clang++", "-std=c++20", inc, "-c", file]
                }));
            }
        }
        let program = dir.join("bin/unit_tests.exe");
        write(&program, "");
        let reply = dir.join(".cmake/api/v1/reply");
        let targets: &[Target] = &[
            ("prod_lib", "STATIC_LIBRARY", &[prod_path], &[], true),
            (
                "testutil",
                "STATIC_LIBRARY",
                &[mock_path],
                &["prod_lib"],
                false,
            ),
            (
                "unit_tests",
                "EXECUTABLE",
                &[test_path],
                &["testutil", "prod_lib"],
                false,
            ),
        ];
        let mut list = Vec::new();
        for &(t, kind, sources, links, installed) in targets {
            let mut target = json!({
                "name": t, "id": t, "type": kind,
                "dependencies": links.iter().map(|l| json!({"id": l, "backtrace": 0})).collect::<Vec<_>>(),
                "sources": sources.iter().map(|s| json!({"path": s})).collect::<Vec<_>>(),
                "backtraceGraph": {"commands": ["target_link_libraries"], "nodes": [{"command": 0}]}
            });
            if kind == "EXECUTABLE" {
                target["artifacts"] = json!([{"path": program}]);
            }
            if installed {
                target["install"] =
                    json!({"prefix": {"path": "C:/install"}, "destinations": [{"path": "lib"}]});
            }
            write(&reply.join(format!("{t}.json")), &target.to_string());
            list.push(json!({"id": t, "jsonFile": format!("{t}.json")}));
        }
        write(
            &reply.join("model.json"),
            &json!({"paths": {"source": dir, "build": dir}, "configurations": [{"targets": list}]})
                .to_string(),
        );
        write(
            &reply.join("index-1.json"),
            &json!({"reply": {"codemodel-v2": {"jsonFile": "model.json"}}}).to_string(),
        );
        write(
            &dir.join("CTestTestfile.cmake"),
            &format!(
                "add_test(unit_tests \"{}\")\n",
                program.display().to_string().replace('\\', "/")
            ),
        );
        let db = dir.join("compile_commands.json");
        write(&db, &serde_json::to_string(&commands).unwrap());
        let cache = Cache::open(&dir.join("cache")).unwrap();
        let config = Config::default();
        let opts = Options {
            dir: dir.clone(),
            compile_commands: Some(db),
            jobs: 1,
            worker: None,
            repo: Repo {
                name: tag.into(),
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
        };
        let extra = Extra {
            cache: Some(&cache),
            ..Extra::default()
        };
        let cold = build_with(&opts, &extra).unwrap();
        let warm = build_with(&opts, &extra).unwrap();
        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(cold.report.units_with_errors, 0, "{:?}", cold.report.errors);
        assert_eq!(warm.report.units_with_errors, 0, "{:?}", warm.report.errors);
        let c = cold.report.cache.as_ref().unwrap();
        let w = warm.report.cache.as_ref().unwrap();
        assert_eq!((c.hits, c.parsed, c.stored), (0, 3, 3));
        assert_eq!((w.hits, w.parsed), (3, 0));
        assert_eq!(cold.atlas.base.edges, warm.atlas.base.edges);
        for b in [&cold, &warm] {
            let names: BTreeSet<&str> = b
                .atlas
                .base
                .functions
                .iter()
                .map(|f| f.name.as_str())
                .collect();
            assert!(!names.contains("MockIter::next"), "{names:?}");
            assert!(!names.contains("MockFactory::create"), "{names:?}");
            let dyn_from = |caller: &str| -> BTreeSet<&str> {
                let from = b
                    .atlas
                    .base
                    .functions
                    .iter()
                    .find(|f| f.name == caller)
                    .unwrap()
                    .id
                    .as_str();
                b.atlas
                    .base
                    .edges
                    .iter()
                    .filter(|e| e.from == from && e.kind == EdgeKind::Dyn)
                    .map(|e| {
                        b.atlas
                            .base
                            .functions
                            .iter()
                            .find(|f| f.id == e.to)
                            .unwrap()
                            .name
                            .as_str()
                    })
                    .collect()
            };
            assert_eq!(
                dyn_from("use_factory"),
                BTreeSet::from(["ProdFactory::create", "ProdIter::next"])
            );
            assert_eq!(
                dyn_from("RealWorker::run"),
                BTreeSet::from(["ProdIter::next"])
            );
        }
        let mut edges = cold.atlas.base.edges;
        edges.sort_by(|a, b| {
            (&a.from, &a.to, a.kind.as_str(), &a.via).cmp(&(
                &b.from,
                &b.to,
                b.kind.as_str(),
                &b.via,
            ))
        });
        edges
    };

    let prod_first = run_order(
        "prod-first",
        "src/a_prod.cpp",
        "src/b_mock.cpp",
        "src/c_test.cpp",
    );
    let test_first = run_order(
        "test-first",
        "src/z_prod.cpp",
        "src/a_mock.cpp",
        "src/b_test.cpp",
    );
    assert_eq!(prod_first, test_first);
}

const GTEST_H: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/cpp-tests/shim/gtest/include/gtest/gtest.h"
));

const ENV_HPP: &str = r#"#pragma once
struct Env { void StartThread(void (*f)(void*), void* arg); };
int db_put(int k);
int db_get(int k);
"#;

const ENV_CPP: &str = r#"#include "env.hpp"
#include <thread>
void Env::StartThread(void (*f)(void*), void* arg) { std::thread t(f, arg); t.detach(); }
int db_put(int k) { return k; }
int db_get(int k) { return k + 1; }
"#;

const DB_TEST_CPP: &str = r#"#include <gtest/gtest.h>
#include <thread>
#include "env.hpp"
class DBTest : public testing::Test { protected: Env env_; };
static void MTThreadBody(void* arg) { db_put(*static_cast<int*>(arg)); }
TEST_F(DBTest, MultiThreaded) { int k = 1; env_.StartThread(MTThreadBody, &k); }
static void Spawn(void (*f)(void*), void* arg) { std::thread t(f, arg); t.join(); }
static void ReadBody(void* arg) { db_get(*static_cast<int*>(arg)); }
TEST_F(DBTest, Wrapped) { int k = 2; Spawn(ReadBody, &k); }
int main() { return RUN_ALL_TESTS(); }
"#;

/// Production's thread starter Env::StartThread and db_put, db_get; with `tests`, a gtest
/// program whose callbacks run on threads.
fn threads(name: &str, tests: bool) -> Built {
    let mut files = vec![("include/env.hpp", ENV_HPP), ("src/env.cpp", ENV_CPP)];
    let mut targets: Vec<Target> =
        vec![("prod_lib", "STATIC_LIBRARY", &["src/env.cpp"], &[], true)];
    if tests {
        files.extend([
            ("include/gtest/gtest.h", GTEST_H),
            ("tests/db_test.cpp", DB_TEST_CPP),
        ]);
        targets.push((
            "db_test",
            "EXECUTABLE",
            &["tests/db_test.cpp"],
            &["prod_lib"],
            false,
        ));
    }
    let ctests: &[&str] = if tests { &["db_test"] } else { &[] };
    cmake(name, &files, &targets, ctests, "")
}

/// The names of the tests that reach the function named `target`.
fn tests_for(b: &Built, target: &str) -> BTreeSet<String> {
    let engine = atlas_engine::Engine::new(&b.atlas).unwrap();
    let found = atlas_engine::tests_for(&b.atlas, &engine.view(0), &[function(b, target)], None);
    found.tests.into_iter().map(|t| t.name).collect()
}

#[test]
fn a_test_callback_on_a_production_thread_is_reached_from_the_test() {
    let tested = threads("thread-tested", true);
    let alone = threads("thread-alone", false);
    // MultiThreaded hands MTThreadBody to Env::StartThread, whose thread runs it: db_put
    let put = tests_for(&tested, "db_put");
    assert!(put.contains("DBTest.MultiThreaded"), "{put:?}");
    assert!(!put.contains("DBTest.Wrapped"), "{put:?}");
    // production has no function of the tests and no edge to one: the graph without the tests
    let names: Vec<&str> = (tested.atlas.base.functions.iter())
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["Env::StartThread", "db_put", "db_get"]);
    assert_eq!(tested.atlas.base.functions, alone.atlas.base.functions);
    assert_eq!(tested.atlas.base.edges, alone.atlas.base.edges);
}

#[test]
fn a_test_callback_on_a_test_wrapper_thread_is_still_reached() {
    let b = threads("thread-wrapped", true);
    // Wrapped hands ReadBody to the tests' own Spawn: db_get, and not MultiThreaded's db_put
    let get = tests_for(&b, "db_get");
    assert!(get.contains("DBTest.Wrapped"), "{get:?}");
    assert!(!get.contains("DBTest.MultiThreaded"), "{get:?}");
}

#[test]
fn a_test_callback_through_isystem_wrapper_is_reached_from_the_test() {
    // Mirrors CMake test targets that pass `-isystem <repo-root>` (e.g., leveldb): a repo
    // header included transitively from `-isystem` (db/db_impl.hpp -> env.hpp) is marked as a
    // system header by libclang, yet EnvWrapper::StartThread is still repository code.
    let files = [
        (
            "include/env.hpp",
            r#"#pragma once
struct Env {
  virtual ~Env() = default;
  virtual void StartThread(void (*f)(void*), void* arg) = 0;
};
struct EnvWrapper : Env {
  explicit EnvWrapper(Env* t) : target_(t) {}
  void StartThread(void (*f)(void*), void* arg) override { target_->StartThread(f, arg); }
  Env* target_;
};
Env* default_env();
int db_put(int k);
"#,
        ),
        ("db/db_impl.hpp", "#pragma once\n#include \"env.hpp\"\n"),
        (
            "src/env_posix.cpp",
            r#"#include "env.hpp"
#include <thread>
namespace {
struct PosixEnv : Env {
  void StartThread(void (*f)(void*), void* arg) override { std::thread t(f, arg); t.detach(); }
};
}
Env* default_env() { static PosixEnv e; return &e; }
int db_put(int k) { return k; }
"#,
        ),
        ("include/gtest/gtest.h", GTEST_H),
        (
            "tests/db_test.cpp",
            r#"#include <gtest/gtest.h>
#include "db/db_impl.hpp"
#include "env.hpp"
struct SpecialEnv : EnvWrapper { using EnvWrapper::EnvWrapper; };
class DBTest : public testing::Test {
 protected:
  SpecialEnv env_{default_env()};
};
static void MTThreadBody(void* arg) { db_put(*static_cast<int*>(arg)); }
TEST_F(DBTest, MultiThreaded) { int k = 1; env_.StartThread(MTThreadBody, &k); }
int main() { return RUN_ALL_TESTS(); }
"#,
        ),
    ];
    let targets: [Target; 2] = [
        (
            "prod_lib",
            "STATIC_LIBRARY",
            &["src/env_posix.cpp"],
            &[],
            true,
        ),
        (
            "db_test",
            "EXECUTABLE",
            &["tests/db_test.cpp"],
            &["prod_lib"],
            false,
        ),
    ];
    let b = cmake_with("thread-isystem", &files, &targets, &["db_test"], "", true);
    let put = tests_for(&b, "db_put");
    assert!(put.contains("DBTest.MultiThreaded"), "{put:?}");
}
