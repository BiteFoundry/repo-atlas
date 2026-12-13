use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build_with, cache::Cache};
use atlas_engine::View;
use atlas_model::history::History;
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
use serde_json::json;
use std::path::{Path, PathBuf};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-cluster-d-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    atlas_cpp::paths::simplify(std::fs::canonicalize(&dir).expect("canonical temp dir"))
}

fn build_fixture(root: &Path, cc: &Path, jobs: usize, cache: Option<&Cache>, name: &str) -> Built {
    let built = build_with(
        &Options {
            dir: root.to_path_buf(),
            compile_commands: Some(cc.to_path_buf()),
            jobs,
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
            config: &Config::default(),
        },
        &Extra {
            cache,
            cmake_build: None,
            ..Extra::default()
        },
    )
    .expect("build fixture");
    assert_eq!(
        built.report.units_with_errors, 0,
        "errors: {:?}",
        built.report.errors
    );
    assert!(
        built.report.failed_units.is_empty(),
        "failed: {:?}",
        built.report.failed_units
    );
    built
}

type TargetSpec<'a> = (
    &'a str,
    &'a str,
    &'a [&'a str],
    &'a [&'a str],
    &'a [&'a str],
);

fn write_file_api(build: &Path, src_root: &Path, targets: &[TargetSpec<'_>]) {
    let reply = build.join(".cmake/api/v1/reply");
    std::fs::create_dir_all(&reply).expect("reply dir");
    let mut target_refs = Vec::new();
    for &(name, kind, sources, deps, defines) in targets {
        let id = format!("{name}::@6890427a1f51a3e7e1df");
        let file = format!("target-{name}.json");
        target_refs.push(json!({ "id": id, "jsonFile": file, "name": name }));
        let dep_objs: Vec<_> = deps
            .iter()
            .map(|d| json!({ "id": format!("{d}::@6890427a1f51a3e7e1df"), "backtrace": 0 }))
            .collect();
        let src_objs: Vec<_> = sources
            .iter()
            .map(|s| json!({ "path": s, "compileGroupIndex": 0 }))
            .collect();
        let def_objs: Vec<_> = defines.iter().map(|d| json!({ "define": d })).collect();
        let mut target_json = json!({
            "id": id,
            "name": name,
            "type": kind,
            "artifacts": [{ "path": format!("{name}.exe") }],
            "compileGroups": [{ "defines": def_objs }],
            "dependencies": dep_objs,
            "backtraceGraph": {
                "commands": ["target_link_libraries"],
                "nodes": [{ "command": 0 }]
            },
            "sources": src_objs,
        });
        if kind != "EXECUTABLE" {
            target_json["artifacts"] = json!([{ "path": format!("lib{name}.a") }]);
        }
        std::fs::write(reply.join(&file), target_json.to_string()).expect("write target json");
    }
    std::fs::write(
        reply.join("codemodel-v2.json"),
        json!({
            "paths": { "source": src_root, "build": build },
            "configurations": [{ "targets": target_refs }]
        })
        .to_string(),
    )
    .expect("write codemodel");
    std::fs::write(
        reply.join("index-2026.json"),
        json!({
            "reply": { "codemodel-v2": { "jsonFile": "codemodel-v2.json" } }
        })
        .to_string(),
    )
    .expect("write index");
}

/// Cross-track Test 1 (Stage 0 + D1 + D3):
/// Same `shared.cpp` compiled by `prod_a -DA`, `prod_b -DB`, and `unit_tests -DC`,
/// combining Mono-IR `std::sort` lambda recovery (`Frame::Closure`) and polymorphic
/// `unique_ptr<Base>` destructors across shared `core` library targets.
#[test]
fn stage0_d1_d3_three_variants_mono_ir_and_poly_dtor() {
    atlas_cpp::libclang_available().expect("libclang");
    let root = temp_dir("cross1");
    let build = root.join("build");
    std::fs::create_dir_all(&build).expect("build dir");

    std::fs::write(
        root.join("core.hpp"),
        r#"#pragma once
#include <memory>
struct Base { virtual ~Base(); };
struct ImplA : Base { ~ImplA() override; };
struct ImplB : Base { ~ImplB() override; };
int only_a(int x);
int only_b(int x);
void sink(std::unique_ptr<Base> p);
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("core.cpp"),
        r#"#include "core.hpp"
Base::~Base() {}
ImplA::~ImplA() {}
ImplB::~ImplB() {}
int only_a(int x) { return x + 1; }
int only_b(int x) { return x + 2; }
void sink(std::unique_ptr<Base> p) { (void)p; }
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("shared.cpp"),
        r#"#include "core.hpp"
#include <algorithm>
#include <array>

#ifdef C
namespace testing {
namespace internal {
struct TestFactoryBase {};
void MakeAndRegisterTestInfo(const char*, const char*, void*, void*, void*, void*, void*, void*, TestFactoryBase*) {}
}
struct Test { virtual void TestBody() = 0; };
}
struct Mock : Base { ~Mock() override {} };
int only_test(int x) { return x + 99; }
struct Suite_Case_Test : testing::Test {
    void TestBody() override {
        std::array<int, 2> arr{2, 1};
        std::sort(arr.begin(), arr.end(), [](int x, int y) { return only_test(x) < only_test(y); });
        sink(std::make_unique<Mock>());
    }
};
static int reg_test() {
    testing::internal::TestFactoryBase f;
    testing::internal::MakeAndRegisterTestInfo("Suite", "Case", nullptr, nullptr, nullptr, nullptr, nullptr, nullptr, &f);
    return 0;
}
#endif

int main() {
    std::array<int, 2> arr{3, 1};
#ifdef A
    std::sort(arr.begin(), arr.end(), [](int x, int y) { return only_a(x) < only_a(y); });
    sink(std::make_unique<ImplA>());
#elif defined(B)
    std::sort(arr.begin(), arr.end(), [](int x, int y) { return only_b(x) < only_b(y); });
    sink(std::make_unique<ImplB>());
#elif defined(C)
    reg_test();
#endif
    return arr[0];
}
"#,
    )
    .unwrap();

    write_file_api(
        &build,
        &root,
        &[
            ("core", "STATIC_LIBRARY", &["core.cpp"], &[], &[]),
            ("prod_a", "EXECUTABLE", &["shared.cpp"], &["core"], &["A"]),
            ("prod_b", "EXECUTABLE", &["shared.cpp"], &["core"], &["B"]),
            (
                "unit_tests",
                "EXECUTABLE",
                &["shared.cpp"],
                &["core"],
                &["C"],
            ),
        ],
    );
    // Mark unit_tests as a ctest test target too (via CTestTestfile.cmake).
    std::fs::write(
        build.join("CTestTestfile.cmake"),
        "add_test(unit_tests \"unit_tests.exe\")\n",
    )
    .unwrap();

    let core_path = root.join("core.cpp");
    let shared_path = root.join("shared.cpp");
    let entries = vec![
        json!({
            "directory": build,
            "file": core_path,
            "output": "CMakeFiles/core.dir/core.cpp.obj",
            "arguments": ["clang++", "-std=c++17", "-g", "-c", core_path]
        }),
        json!({
            "directory": build,
            "file": shared_path,
            "output": "CMakeFiles/prod_a.dir/shared.cpp.obj",
            "arguments": ["clang++", "-std=c++17", "-g", "-DA", "-c", shared_path]
        }),
        json!({
            "directory": build,
            "file": shared_path,
            "output": "CMakeFiles/prod_b.dir/shared.cpp.obj",
            "arguments": ["clang++", "-std=c++17", "-g", "-DB", "-c", shared_path]
        }),
        json!({
            "directory": build,
            "file": shared_path,
            "output": "CMakeFiles/unit_tests.dir/shared.cpp.obj",
            "arguments": ["clang++", "-std=c++17", "-g", "-DC", "-c", shared_path]
        }),
    ];
    let cc_fwd = build.join("compile_commands.json");
    std::fs::write(&cc_fwd, serde_json::to_vec(&entries).unwrap()).unwrap();
    let mut rev_entries = entries.clone();
    rev_entries.reverse();
    let cc_rev = build.join("compile_commands_rev.json");
    std::fs::write(&cc_rev, serde_json::to_vec(&rev_entries).unwrap()).unwrap();

    let cache_dir = root.join("cache16");
    let cache = Cache::open(&cache_dir).expect("cache open");
    let cold_j1 = build_fixture(&root, &cc_fwd, 1, Some(&cache), "cross1");
    assert_eq!(cold_j1.report.translation_units, 4);
    assert!(
        cold_j1.report.units_with_ir >= 2,
        "expected prod_a & prod_b std::sort variants to emit IR, got {}",
        cold_j1.report.units_with_ir
    );
    let cs = cold_j1.report.cache.as_ref().expect("cold cache stats");
    assert_eq!((cs.hits, cs.parsed, cs.stored), (0, 4, 4));

    let warm_j1 = build_fixture(&root, &cc_fwd, 1, Some(&cache), "cross1");
    let ws = warm_j1.report.cache.as_ref().expect("warm cache stats");
    assert_eq!((ws.hits, ws.parsed), (4, 0));
    let cold_j4 = build_fixture(&root, &cc_fwd, 4, None, "cross1");
    let rev_j1 = build_fixture(&root, &cc_rev, 1, None, "cross1");

    let json_cold = serde_json::to_string(&cold_j1.atlas).unwrap();
    assert_eq!(json_cold, serde_json::to_string(&warm_j1.atlas).unwrap());
    assert_eq!(json_cold, serde_json::to_string(&cold_j4.atlas).unwrap());
    assert_eq!(json_cold, serde_json::to_string(&rev_j1.atlas).unwrap());

    // Test isolation: unit_tests functions must NOT enter the production graph.
    let fn_ids: Vec<&str> = cold_j1
        .atlas
        .base
        .functions
        .iter()
        .map(|f| f.id.as_str())
        .collect();
    assert!(
        !fn_ids
            .iter()
            .any(|id| id.contains("only_test") || id.contains("Mock")),
        "test-only symbols leaked into graph: {fn_ids:?}"
    );
    let find_id = |needle: &str| {
        fn_ids
            .iter()
            .copied()
            .find(|id| id.ends_with(needle))
            .unwrap_or_else(|| panic!("missing function {needle} in {fn_ids:?}"))
    };

    let history = History::new(&cold_j1.atlas);
    let view = View::new(history.snapshot(0));
    let node = |suffix: &str| view.graph.node(find_id(suffix)).unwrap();

    let pa = view.shortest("bin:prod_a").expect("bin:prod_a");
    assert!(
        pa.has(node("::only_a")),
        "prod_a must reach only_a via Mono-IR"
    );
    assert!(
        pa.has(node("::ImplA::~ImplA")),
        "prod_a must reach ImplA::~ImplA"
    );
    assert!(!pa.has(node("::only_b")), "prod_a must NOT reach only_b");
    assert!(
        !pa.has(node("::ImplB::~ImplB")),
        "prod_a must NOT reach ImplB::~ImplB"
    );

    let pb = view.shortest("bin:prod_b").expect("bin:prod_b");
    assert!(
        pb.has(node("::only_b")),
        "prod_b must reach only_b via Mono-IR"
    );
    assert!(
        pb.has(node("::ImplB::~ImplB")),
        "prod_b must reach ImplB::~ImplB"
    );
    assert!(!pb.has(node("::only_a")), "prod_b must NOT reach only_a");
    assert!(
        !pb.has(node("::ImplA::~ImplA")),
        "prod_b must NOT reach ImplA::~ImplA"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// Cross-track Test 2 (D1 + D2):
/// CLI `argv[i]`/`strncmp` handler reachability (`View::shortest`) through polymorphic
/// `unique_ptr<Base>` dtor + `std::visit` lambda, alongside `Built.py.bindings` target IDs
/// (`bind_sub` + `def_static` + `overload_cast`).
#[test]
fn d1_d2_cli_poly_dtor_visit_lambda_and_py_bindings() {
    atlas_cpp::libclang_available().expect("libclang");
    let root = temp_dir("cross2");
    let build = root.join("build");
    std::fs::create_dir_all(&build).expect("build dir");

    std::fs::write(
        root.join("tool.cpp"),
        r#"#include <cstring>
#include <memory>
#include <variant>

struct Base { virtual ~Base() {} };
struct ImplA : Base { ~ImplA() override {} };
struct ImplB : Base { ~ImplB() override {} };

int visit_a(int x) { return x + 10; }
int visit_b(int x) { return x + 20; }
void sink(std::unique_ptr<Base> p) { (void)p; }

int handle_run() {
    sink(std::make_unique<ImplA>());
    std::variant<int, double> v = 1;
    return std::visit([](auto x) { return visit_a(static_cast<int>(x)); }, v);
}

int handle_alt() {
    sink(std::make_unique<ImplB>());
    std::variant<int, double> v = 2;
    return std::visit([](auto x) { return visit_b(static_cast<int>(x)); }, v);
}

int main(int argc, char** argv) {
    for (int i = 1; i < argc; ++i) {
        if (std::strncmp(argv[i], "--file=", 7) == 0) continue;
        if (std::strncmp(argv[i], "no-", 3) == 0) continue;
        if (std::strncmp(argv[i], "run", 4) == 0) return handle_run();
        if (std::strncmp(argv[i], "alt", 3) == 0 && argv[i][3] == '\0') return handle_alt();
    }
    return 0;
}
"#,
    )
    .unwrap();

    std::fs::write(
        root.join("pymod.cpp"),
        r#"namespace pybind11 {
struct module_ {
    template <typename F> module_& def(const char*, F) { return *this; }
};
template <typename T>
struct class_ {
    class_(module_&, const char*) {}
    template <typename F> class_& def(const char*, F) { return *this; }
    template <typename F> class_& def_static(const char*, F) { return *this; }
};
template <typename... Args>
struct overload_cast_impl {
    template <typename Return>
    constexpr auto operator()(Return (*pf)(Args...)) const noexcept -> decltype(pf) { return pf; }
};
template <typename... Args>
inline constexpr overload_cast_impl<Args...> overload_cast = {};
}
namespace py = pybind11;

int calc(int x) { return x * 2; }
double calc(double x) { return x * 2.0; }
struct Engine {
    static Engine make() { return Engine{}; }
    int ping() const { return 1; }
};

void bind_sub(py::module_& m) {
    m.def("calc_i", py::overload_cast<int>(&calc));
    py::class_<Engine>(m, "Engine")
        .def_static("make", &Engine::make)
        .def("ping", &Engine::ping);
}

void bind_unused(py::module_& m) {
    m.def("never_seen", &Engine::ping);
}

void pybind11_init_demo(py::module_& m) {
    bind_sub(m);
}
"#,
    )
    .unwrap();

    write_file_api(
        &build,
        &root,
        &[
            ("tool", "EXECUTABLE", &["tool.cpp"], &[], &[]),
            ("pymod", "SHARED_LIBRARY", &["pymod.cpp"], &[], &[]),
        ],
    );

    let tool_path = root.join("tool.cpp");
    let pymod_path = root.join("pymod.cpp");
    let cc = build.join("compile_commands.json");
    std::fs::write(
        &cc,
        serde_json::to_vec(&vec![
            json!({
                "directory": build,
                "file": tool_path,
                "output": "CMakeFiles/tool.dir/tool.cpp.obj",
                "arguments": ["clang++", "-std=c++17", "-g", "-c", tool_path]
            }),
            json!({
                "directory": build,
                "file": pymod_path,
                "output": "CMakeFiles/pymod.dir/pymod.cpp.obj",
                "arguments": ["clang++", "-std=c++17", "-c", pymod_path]
            }),
        ])
        .unwrap(),
    )
    .unwrap();

    let cache_dir = root.join("cache16");
    let cache = Cache::open(&cache_dir).expect("cache open");
    let cold = build_fixture(&root, &cc, 1, Some(&cache), "cross2");
    let cs = cold.report.cache.as_ref().expect("cold cache");
    assert_eq!((cs.hits, cs.parsed, cs.stored), (0, 2, 2));
    let warm = build_fixture(&root, &cc, 1, Some(&cache), "cross2");
    let ws = warm.report.cache.as_ref().expect("warm cache");
    assert_eq!((ws.hits, ws.parsed), (2, 0));
    assert_eq!(
        serde_json::to_string(&cold.atlas).unwrap(),
        serde_json::to_string(&warm.atlas).unwrap()
    );
    assert_eq!(cold.py.bindings, warm.py.bindings);

    let cmd_ids: Vec<&str> = cold
        .atlas
        .base
        .commands
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert!(
        cmd_ids.contains(&"tool run"),
        "missing tool run: {cmd_ids:?}"
    );
    assert!(
        cmd_ids.contains(&"tool alt"),
        "missing tool alt: {cmd_ids:?}"
    );
    assert!(
        !cmd_ids
            .iter()
            .any(|id| id.contains("--file=") || id.contains("no-")),
        "option prefix leaked into CLI commands: {cmd_ids:?}"
    );

    let fn_ids: Vec<&str> = cold
        .atlas
        .base
        .functions
        .iter()
        .map(|f| f.id.as_str())
        .collect();
    let find_id = |needle: &str| {
        fn_ids
            .iter()
            .copied()
            .find(|id| id.ends_with(needle))
            .unwrap_or_else(|| panic!("missing function {needle} in {fn_ids:?}"))
    };
    let history = History::new(&cold.atlas);
    let view = View::new(history.snapshot(0));
    let node = |suffix: &str| view.graph.node(find_id(suffix)).unwrap();

    let run_v = view.shortest("tool run").expect("tool run");
    assert!(run_v.has(node("::ImplA::~ImplA")));
    assert!(run_v.has(node("::visit_a")));
    assert!(!run_v.has(node("::ImplB::~ImplB")));
    assert!(!run_v.has(node("::visit_b")));

    let alt_v = view.shortest("tool alt").expect("tool alt");
    assert!(alt_v.has(node("::ImplB::~ImplB")));
    assert!(alt_v.has(node("::visit_b")));
    assert!(!alt_v.has(node("::ImplA::~ImplA")));
    assert!(!alt_v.has(node("::visit_a")));

    // Built.py.bindings target IDs
    let py_pairs: Vec<(&str, Option<&str>, &str, &[String])> = cold
        .py
        .bindings
        .iter()
        .map(|b| {
            (
                b.module.as_str(),
                b.class_name.as_deref(),
                b.py_name.as_str(),
                b.target_ids.as_slice(),
            )
        })
        .collect();
    assert!(
        py_pairs.iter().any(|&(m, cls, n, ids)| {
            m == "demo"
                && cls.is_none()
                && n == "calc_i"
                && ids.iter().any(|id| id.contains("calc(int)"))
        }),
        "missing overload_cast<int>(&calc): {py_pairs:?}"
    );
    assert!(
        py_pairs.iter().any(|&(m, cls, n, ids)| {
            m == "demo"
                && cls == Some("Engine")
                && n == "make"
                && ids.iter().any(|id| id.ends_with("Engine::make"))
        }),
        "missing def_static Engine::make: {py_pairs:?}"
    );
    assert!(
        py_pairs.iter().any(|&(m, cls, n, ids)| {
            m == "demo"
                && cls == Some("Engine")
                && n == "ping"
                && ids.iter().any(|id| id.ends_with("Engine::ping"))
        }),
        "missing chained Engine::ping: {py_pairs:?}"
    );
    assert!(
        !py_pairs.iter().any(|&(_, _, n, _)| n == "never_seen"),
        "uncalled bind_unused leaked into bindings: {py_pairs:?}"
    );
    for &(_, _, _, target_ids) in &py_pairs {
        assert!(
            !target_ids.is_empty(),
            "empty py binding targets: {py_pairs:?}"
        );
        for target_id in target_ids {
            assert!(
                fn_ids.contains(&target_id.as_str()),
                "py binding target {target_id} missing from atlas functions"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}

/// Cross-track Test 3 (D1 + D3):
/// `ClassTemplate` member combining C++20 `requires std::integral<U>` / `floating_point<U>`
/// pruning (D3) with `template_info` `f()` / `static P::make()` / `unique_ptr<P>->work()`
/// resolving two distinct caller bindings to distinct targets (D1).
#[test]
fn d1_d3_class_template_requires_and_template_info() {
    atlas_cpp::libclang_available().expect("libclang");
    let root = temp_dir("cross3");

    std::fs::write(
        root.join("pipeline.hpp"),
        r#"#pragma once
#include <concepts>
#include <memory>

struct Alpha {
    static int make() { return 1; }
    int work() const { return 10; }
};
struct Beta {
    static int make() { return 2; }
    int work() const { return 20; }
};
struct FnAlpha {
    int operator()() const { return 100; }
};
struct FnBeta {
    int operator()() const { return 200; }
};

template <typename T, typename P, typename Fn>
struct Pipeline {
    template <std::integral U>
    int pick(U) const { return 111; }

    template <typename U>
        requires std::floating_point<U>
    int pick(U) const { return 222; }

    int exec(T x, Fn f, std::unique_ptr<P>& ptr) const {
        return pick(x) + f() + P::make() + ptr->work();
    }
};
"#,
    )
    .unwrap();

    let defs_path = root.join("defs.cpp");
    let use_path = root.join("use.cpp");
    std::fs::write(&defs_path, "#include \"pipeline.hpp\"\n").unwrap();
    std::fs::write(
        &use_path,
        r#"#include "pipeline.hpp"

int run_alpha() {
    Pipeline<int, Alpha, FnAlpha> pipe;
    auto p = std::make_unique<Alpha>();
    return pipe.exec(1, FnAlpha{}, p);
}

int run_beta() {
    Pipeline<int, Beta, FnBeta> pipe;
    auto p = std::make_unique<Beta>();
    return pipe.exec(2, FnBeta{}, p);
}
"#,
    )
    .unwrap();

    let cc = root.join("compile_commands.json");
    std::fs::write(
        &cc,
        serde_json::to_vec(&vec![
            json!({
                "directory": root,
                "file": defs_path,
                "arguments": ["clang++", "-std=c++20", "-c", defs_path]
            }),
            json!({
                "directory": root,
                "file": use_path,
                "arguments": ["clang++", "-std=c++20", "-c", use_path]
            }),
        ])
        .unwrap(),
    )
    .unwrap();

    let cache_dir = root.join("cache16");
    let cache = Cache::open(&cache_dir).expect("cache open");
    let cold = build_fixture(&root, &cc, 1, Some(&cache), "cross3");
    let cs = cold.report.cache.as_ref().expect("cold cache");
    assert_eq!((cs.hits, cs.parsed, cs.stored), (0, 2, 2));
    let warm = build_fixture(&root, &cc, 1, Some(&cache), "cross3");
    let ws = warm.report.cache.as_ref().expect("warm cache");
    assert_eq!((ws.hits, ws.parsed), (2, 0));
    assert_eq!(
        serde_json::to_string(&cold.atlas).unwrap(),
        serde_json::to_string(&warm.atlas).unwrap()
    );

    let base = &cold.atlas.base;
    let exec_fn = base
        .functions
        .iter()
        .find(|f| f.name == "Pipeline::exec")
        .expect("Pipeline::exec");
    let pick_int = base
        .functions
        .iter()
        .find(|f| f.name.starts_with("Pipeline::pick") && f.code.contains("111"))
        .expect("integral pick");
    let pick_flt = base
        .functions
        .iter()
        .find(|f| f.name.starts_with("Pipeline::pick") && f.code.contains("222"))
        .expect("floating_point pick");

    // D3 C++20 requires pruning: integral overload kept, floating_point overload pruned!
    assert!(
        base.edges
            .iter()
            .any(|e| e.from == exec_fn.id && e.to == pick_int.id && e.kind == EdgeKind::Call),
        "Pipeline::exec must keep integral pick overload"
    );
    assert!(
        !base
            .edges
            .iter()
            .any(|e| e.from == exec_fn.id && e.to == pick_flt.id),
        "Pipeline::exec must prune impossible floating_point pick overload"
    );

    // D1 template_info per-caller context isolation via View::graph BFS (context-aware)!
    let fn_id = |suffix: &str| {
        base.functions
            .iter()
            .find(|f| f.id.ends_with(suffix))
            .unwrap_or_else(|| panic!("missing function {suffix}"))
            .id
            .as_str()
    };
    let history = History::new(&cold.atlas);
    let view = View::new(history.snapshot(0));
    let node = |suffix: &str| view.graph.node(fn_id(suffix)).unwrap();

    let alpha_reach = view.graph.bfs(node("::run_alpha"));
    assert!(alpha_reach.has(view.graph.node(&pick_int.id).unwrap()));
    assert!(!alpha_reach.has(view.graph.node(&pick_flt.id).unwrap()));
    assert!(alpha_reach.has(node("::FnAlpha::operator()")));
    assert!(alpha_reach.has(node("::Alpha::make")));
    assert!(alpha_reach.has(node("::Alpha::work")));
    assert!(!alpha_reach.has(node("::FnBeta::operator()")));
    assert!(!alpha_reach.has(node("::Beta::make")));
    assert!(!alpha_reach.has(node("::Beta::work")));

    let beta_reach = view.graph.bfs(node("::run_beta"));
    assert!(beta_reach.has(view.graph.node(&pick_int.id).unwrap()));
    assert!(!beta_reach.has(view.graph.node(&pick_flt.id).unwrap()));
    assert!(beta_reach.has(node("::FnBeta::operator()")));
    assert!(beta_reach.has(node("::Beta::make")));
    assert!(beta_reach.has(node("::Beta::work")));
    assert!(!beta_reach.has(node("::FnAlpha::operator()")));
    assert!(!beta_reach.has(node("::Alpha::make")));
    assert!(!beta_reach.has(node("::Alpha::work")));

    let _ = std::fs::remove_dir_all(&root);
}
