//! D-3 entries and bridges through the full build and the parse cache, without POSIX headers:
//! export macros on classes, `argv[i]` loops with bounded `strncmp` and `extern` CLI tables,
//! `constexpr` HTTP paths, pybind11 helpers and casts, `extern PyMethodDef` tables, Tcl 9
//! `Tcl_CreateObjCommand2` (direct and through the stubs table) and SWIG helper calls.
use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;

const CSTR_H: &str = r#"#pragma once
#ifdef __cplusplus
extern "C" {
#endif
int strcmp(const char*, const char*);
int strncmp(const char*, const char*, __SIZE_TYPE__);
#ifdef __cplusplus
}
#endif
"#;

const TOOL_MAIN: &str = r#"#include "../cstr.h"
struct cmd { const char* name; int (*fn)(int, char**); };
extern const struct cmd commands[];
int cmd_build(int argc, char** argv);
int cmd_init(int argc, char** argv);
int cmd_clean(int argc, char** argv);
int run_file(const char* path);
int skip_negated(const char* word);

int main(int argc, char** argv) {
    for (int i = 1; i < argc; i++) {
        if (strncmp(argv[i], "--file=", 7) == 0)
            return run_file(argv[i] + 7);
        if (strncmp(argv[i], "no-", 3) == 0)
            return skip_negated(argv[i] + 3);
        if (strncmp(argv[i], "build", sizeof("build")) == 0)
            return cmd_build(argc - i, argv + i);
        if (strncmp(argv[i], "init", 4) == 0 && argv[i][4] == '\0')
            return cmd_init(argc - i, argv + i);
        if (strcmp(argv[i], "clean") == 0)
            return cmd_clean(argc - i, argv + i);
        for (const struct cmd* c = commands; c->name; ++c)
            if (strcmp(argv[i], c->name) == 0)
                return c->fn(argc - i, argv + i);
    }
    return 0;
}
"#;

const TOOL_CMDS: &str = r#"struct cmd { const char* name; int (*fn)(int, char**); };
int cmd_add(int argc, char** argv) { return argc; }
int cmd_rm(int argc, char** argv) { return argc + 1; }
int cmd_build(int argc, char** argv) { return argc + 2; }
int cmd_init(int argc, char** argv) { return argc + 3; }
int cmd_clean(int argc, char** argv) { return argc + 4; }
int run_file(const char* path) { return path[0]; }
int skip_negated(const char* word) { return word[0]; }
const struct cmd commands[] = {{"add", cmd_add}, {"rm", cmd_rm}, {0, 0}};
"#;

const OTHER_MAIN: &str = r#"#include "../cstr.h"
struct cmd { const char* name; int (*fn)(int, char**); };
extern const struct cmd commands[];
int main(int argc, char** argv) {
    for (int i = 1; i < argc; i++)
        for (const struct cmd* c = commands; c->name; ++c)
            if (strcmp(argv[i], c->name) == 0)
                return c->fn(argc - i, argv + i);
    return 0;
}
"#;

const OTHER_CMDS: &str = r#"struct cmd { const char* name; int (*fn)(int, char**); };
int cmd_zap(int argc, char** argv) { return argc; }
const struct cmd commands[] = {{"zap", cmd_zap}, {0, 0}};
"#;

const API_HPP: &str = r#"#pragma once
#define ALIGN_AS(n) alignas(n)
#define TK_API
#define EXPORT_API
class ALIGN_AS(64) Aligned { public: int a(); };
struct Outer { struct Inner; };
struct Outer::Inner { int b(); };
class TK_API TkThing { public: int c(); };
class EXPORT_API ExpThing { public: int d(); };
class __attribute__((visibility("default"))) VisThing { public: int e(); };
class __declspec(dllexport) DllThing { public: int f(); };
class Plain { public: int g(); };
"#;

const API_CPP: &str = r#"#include "include/api.hpp"
int Aligned::a() { return 1; }
int Outer::Inner::b() { return 2; }
int TkThing::c() { return 3; }
int ExpThing::d() { return 4; }
int VisThing::e() { return 5; }
int DllThing::f() { return 6; }
int Plain::g() { return 7; }
"#;

const SERVER: &str = r#"namespace httplib {
struct Request {};
struct Response {};
struct Server {
    template <class H> Server& Get(const char* pattern, H handler) { return *this; }
    template <class H> Server& Post(const char* pattern, H handler) { return *this; }
};
}
int list_orders() { return 1; }
int validate_order() { return 2; }
int store_order() { return 3; }
constexpr const char* kOrders = "/v1/orders";
void serve(httplib::Server& svr) {
    svr.Get(kOrders, [](const httplib::Request&, httplib::Response&) { list_orders(); });
    svr.Post("/v1/orders", [](const httplib::Request&, httplib::Response&) {
        validate_order();
        store_order();
    });
}
"#;

const PYTHON_H: &str = r#"#pragma once
struct PyObject;
using PyCFunction = PyObject* (*)(PyObject*, PyObject*);
struct PyMethodDef { const char* ml_name; PyCFunction ml_meth; int ml_flags; const char* ml_doc; };
typedef struct PyModuleDef PyModuleDef;
struct PyModuleDef {
    struct { int marker; } m_base;
    const char* m_name;
    const char* m_doc;
    int m_size;
    PyMethodDef* m_methods;
};
#define PyModuleDef_HEAD_INIT {0}
"#;

const PYBIND11_H: &str = r#"#pragma once
namespace pybind11 {
struct module_ {
    template<class F> module_& def(const char*, F&&) { return *this; }
};
template<class T> struct class_ {
    class_(module_&, const char*);
    template<class F> class_& def(const char*, F&&);
    template<class F> class_& def_static(const char*, F&&);
};
template<class... Args> struct overload_cast_impl {
    template<class R> constexpr auto operator()(R (*pf)(Args...)) const noexcept -> decltype(pf) { return pf; }
};
template<class... Args> constexpr overload_cast_impl<Args...> overload_cast = {};
}
#define PYBIND11_MODULE(name, var) static void pybind11_init_##name(pybind11::module_& var)
"#;

const PYMOD: &str = r#"#include "py/pybind11.h"
namespace py = pybind11;
void bind_sub(py::module_& m);
int area(int s) { return s * s; }
double area(double s) { return s * s; }
int scale(int v) { return v * 2; }
double scale(double v) { return v * 2; }
struct Shape { static Shape make() { return {}; } int size() { return 1; } };
PYBIND11_MODULE(ext, m) {
    m.def("area", py::overload_cast<int>(&area));
    m.def("scale", static_cast<double (*)(double)>(&scale));
    py::class_<Shape>(m, "Shape").def_static("make", &Shape::make).def("size", &Shape::size);
    bind_sub(m);
}
"#;

const PYSUB: &str = r#"#include "py/pybind11.h"
namespace py = pybind11;
int sub_fn() { return 1; }
int deep_fn() { return 2; }
int unused_fn() { return 3; }
void bind_deep(py::module_& m) { m.def("deep", &deep_fn); }
void bind_sub(py::module_& m) {
    m.def("sub", &sub_fn);
    bind_deep(m);
}
void bind_unused(py::module_& m) { m.def("unused", &unused_fn); }
"#;

const CMETHODS: &str = r#"#include "py/Python.h"
static PyObject* ping(PyObject*, PyObject*) { return nullptr; }
PyMethodDef ext_methods[] = {{"ping", (PyCFunction)ping, 0, nullptr}, {nullptr, nullptr, 0, nullptr}};
"#;

const CMODULE: &str = r#"#include "py/Python.h"
extern PyMethodDef ext_methods[];
static PyModuleDef cext = {PyModuleDef_HEAD_INIT, "cext", nullptr, -1, ext_methods};
"#;

const TCL_H: &str = r#"#pragma once
struct Tcl_Interp;
struct Tcl_Obj;
using ClientData = void*;
using Tcl_Command = void*;
using Tcl_Size = long long;
using Tcl_ObjCmdProc2 = int(ClientData, Tcl_Interp*, Tcl_Size, Tcl_Obj* const*);
using Tcl_CmdDeleteProc = void(ClientData);
constexpr int TCL_OK = 0;
struct TclStubs {
    Tcl_Command (*tcl_CreateObjCommand2)(Tcl_Interp*, const char*, Tcl_ObjCmdProc2*, ClientData,
                                         Tcl_CmdDeleteProc*);
};
extern const TclStubs* tclStubsPtr;
#ifdef USE_TCL_STUBS
#define Tcl_CreateObjCommand2 (tclStubsPtr->tcl_CreateObjCommand2)
#else
extern "C" Tcl_Command Tcl_CreateObjCommand2(Tcl_Interp*, const char*, Tcl_ObjCmdProc2*,
                                             ClientData, Tcl_CmdDeleteProc*);
#endif
extern "C" void Tcl_SetObjResult(Tcl_Interp*, Tcl_Obj*);
"#;

const TCL_CMDS: &str = r#"#include "tcl/tcl.h"
int widget_size(int n) { return n; }
int widget_area(int n) { return n * n; }
static int SWIG_AsVal_int(Tcl_Obj*, int* v) { *v = 1; return 0; }
static Tcl_Obj* SWIG_From_int(int) { return nullptr; }
int _wrap_widget_size(ClientData, Tcl_Interp* interp, Tcl_Size, Tcl_Obj* const* objv) {
    int a;
    SWIG_AsVal_int(objv[1], &a);
    Tcl_SetObjResult(interp, SWIG_From_int(widget_size(a)));
    return TCL_OK;
}
int _wrap_widget_pair(ClientData, Tcl_Interp*, Tcl_Size, Tcl_Obj* const* objv) {
    int a;
    SWIG_AsVal_int(objv[1], &a);
    return widget_size(a) + widget_area(a);
}
int Direct2(ClientData, Tcl_Interp*, Tcl_Size, Tcl_Obj* const*) { return TCL_OK; }
int Widget_Init(Tcl_Interp* interp) {
    Tcl_CreateObjCommand2(interp, "direct2", Direct2, nullptr, nullptr);
    Tcl_CreateObjCommand2(interp, "widget_size", _wrap_widget_size, nullptr, nullptr);
    Tcl_CreateObjCommand2(interp, "widget_pair", _wrap_widget_pair, nullptr, nullptr);
    return TCL_OK;
}
"#;

const TCL_STUBS: &str = r#"#define USE_TCL_STUBS
#include "tcl/tcl.h"
int Stubbed(ClientData, Tcl_Interp*, Tcl_Size, Tcl_Obj* const*) { return TCL_OK; }
int Stubbed_Init(Tcl_Interp* interp) {
    Tcl_CreateObjCommand2(interp, "stubbed", Stubbed, nullptr, nullptr);
    return TCL_OK;
}
"#;

#[test]
fn entries_and_bridges_resolve_and_reuse_cached_facts() {
    atlas_cpp::libclang_available().expect("libclang for the D-3 fixture");
    let dir = std::env::temp_dir().join(format!("atlas-cpp-d3-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for sub in ["tool", "other", "include", "py", "tcl"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let dir = fs::canonicalize(dir)
        .map(atlas_cpp::paths::simplify)
        .unwrap();
    let files = [
        ("cstr.h", CSTR_H),
        ("tool/main.c", TOOL_MAIN),
        ("tool/cmds.c", TOOL_CMDS),
        ("other/main.c", OTHER_MAIN),
        ("other/cmds.c", OTHER_CMDS),
        ("include/api.hpp", API_HPP),
        ("api.cpp", API_CPP),
        ("server.cpp", SERVER),
        ("py/Python.h", PYTHON_H),
        ("py/pybind11.h", PYBIND11_H),
        ("pymod.cpp", PYMOD),
        ("pysub.cpp", PYSUB),
        ("cmethods.cpp", CMETHODS),
        ("cmodule.cpp", CMODULE),
        ("tcl/tcl.h", TCL_H),
        ("tclcmds.cpp", TCL_CMDS),
        ("tclstubs.cpp", TCL_STUBS),
    ];
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
    let sources: Vec<&str> = files
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !name.ends_with(".h") && !name.ends_with(".hpp"))
        .collect();
    let units: Vec<_> = sources
        .iter()
        .map(|&file| {
            let args = if file.ends_with(".c") {
                vec!["clang", "-c", file]
            } else if file == "api.cpp" {
                // dllexport needs a Windows target wherever the test runs
                vec![
                    "clang++",
                    "--target=x86_64-pc-windows-msvc",
                    "-std=c++17",
                    "-c",
                    file,
                ]
            } else {
                vec!["clang++", "-std=c++20", "-c", file]
            };
            json!({ "directory": dir, "file": file, "arguments": args })
        })
        .collect();
    let db = dir.join("compile_commands.json");
    fs::write(&db, serde_json::to_vec(&units).unwrap()).unwrap();
    let options = Options {
        dir: dir.clone(),
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "fixture".into(),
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
    };
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let extra = Extra {
        cache: Some(&cache),
        ..Extra::default()
    };

    let cold = build_with(&options, &extra).unwrap();
    assert_eq!(cold.report.units_with_errors, 0, "{:?}", cold.report.errors);
    assert_eq!(cold.report.cache.as_ref().unwrap().parsed, sources.len());
    let base = &cold.atlas.base;
    let name_of = |id: &str| {
        base.functions
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| panic!("no function {id}"))
    };
    let commands = |group: &str| -> BTreeSet<(String, String)> {
        base.commands
            .iter()
            .filter(|c| c.group == group)
            .map(|c| (c.id.clone(), name_of(&c.root)))
            .collect()
    };
    let pairs = |list: &[(&str, &str)]| -> BTreeSet<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    };

    // export macros: positive markers only; `ALIGN_AS(64)` and `Outer::Inner` are not
    // exports, and an unmarked class in include/ stays out of the API
    assert_eq!(
        commands("FFI"),
        pairs(&[
            ("C++ DllThing::f", "DllThing::f"),
            ("C++ ExpThing::d", "ExpThing::d"),
            ("C++ TkThing::c", "TkThing::c"),
            ("C++ VisThing::e", "VisThing::e"),
        ])
    );

    // argv[i] loops, bounded strncmp and extern tables of the program's own target
    assert_eq!(
        commands("CLI"),
        pairs(&[
            ("other zap", "cmd_zap"),
            ("tool add", "cmd_add"),
            ("tool build", "cmd_build"),
            ("tool clean", "cmd_clean"),
            ("tool init", "cmd_init"),
            ("tool rm", "cmd_rm"),
        ])
    );

    // a constexpr path; a lambda calling two functions stays inline
    assert_eq!(
        commands("HTTP API"),
        pairs(&[("GET /v1/orders", "list_orders")])
    );
    let post_line = SERVER.lines().position(|l| l.contains("svr.Post")).unwrap() + 1;
    assert!(
        cold.report
            .adapters
            .inline_handlers
            .contains(&format!("POST /v1/orders server.cpp:{post_line}")),
        "{:?}",
        cold.report.adapters.inline_handlers
    );

    // pybind11 casts, def_static, helpers called from the module, extern PyMethodDef
    let bindings: BTreeSet<_> = cold
        .py
        .bindings
        .iter()
        .map(|b| {
            let targets: Vec<String> = b.target_ids.iter().map(|id| name_of(id)).collect();
            let class = b.class_name.clone().unwrap_or_default();
            format!("{} {class}.{} {targets:?} {}", b.module, b.py_name, b.via)
        })
        .collect();
    assert_eq!(
        bindings,
        BTreeSet::from(
            [
                "cext .ping [\"ping\"] cpython",
                "ext .area [\"area(int)\"] pybind11",
                "ext .deep [\"deep_fn\"] pybind11",
                "ext .scale [\"scale(double)\"] pybind11",
                "ext .sub [\"sub_fn\"] pybind11",
                "ext Shape.make [\"Shape::make\"] pybind11",
                "ext Shape.size [\"Shape::size\"] pybind11",
            ]
            .map(String::from)
        )
    );
    let ping_line = CMETHODS
        .lines()
        .position(|l| l.contains("\"ping\""))
        .unwrap()
        + 1;
    let ping = cold
        .py
        .bindings
        .iter()
        .find(|b| b.py_name == "ping")
        .unwrap();
    assert_eq!(ping.reg, format!("cmethods.cpp:{ping_line}"));

    // Tcl 9 registrations, direct and through the stubs table; SWIG helpers are not targets
    let tcl: BTreeSet<_> = cold
        .tcl
        .commands
        .iter()
        .map(|c| {
            let swig = c.swig_target_id.as_deref().map(name_of);
            format!("{} {} {swig:?}", c.tcl_name, name_of(&c.handler_id))
        })
        .collect();
    assert_eq!(
        tcl,
        BTreeSet::from(
            [
                "direct2 Direct2 None",
                "stubbed Stubbed None",
                "widget_pair _wrap_widget_pair None",
                "widget_size _wrap_widget_size Some(\"widget_size\")",
            ]
            .map(String::from)
        )
    );

    let warm = build_with(&options, &extra).unwrap();
    let stats = warm.report.cache.as_ref().unwrap();
    assert_eq!(stats.hits, sources.len());
    assert_eq!(stats.parsed, 0);
    assert_eq!(warm.py, cold.py);
    assert_eq!(warm.tcl, cold.tcl);
    assert_eq!(warm.atlas.base.commands, cold.atlas.base.commands);
    assert_eq!(
        warm.report.adapters.inline_handlers,
        cold.report.adapters.inline_handlers
    );
    fs::remove_dir_all(dir).unwrap();
}
