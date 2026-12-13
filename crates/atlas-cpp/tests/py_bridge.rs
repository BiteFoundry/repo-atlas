//! Exercise Python bridge facts through the full build and disk cache.
use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::fs;

const PYTHON_H: &str = r#"
#pragma once
struct PyObject;
using PyCFunction = PyObject* (*)(PyObject*, PyObject*);
struct PyMethodDef { const char* ml_name; PyCFunction ml_meth; int ml_flags; const char* ml_doc; };
typedef struct PyModuleDef PyModuleDef;
typedef struct _typeobject PyTypeObject;
struct PyModuleDef {
    struct { int marker; } m_base;
    const char* m_name;
    const char* m_doc;
    int m_size;
    PyMethodDef* m_methods;
};
struct _typeobject { int head; const char* tp_name; int flags; PyMethodDef* tp_methods; };
#define PyModuleDef_HEAD_INIT {0}
extern "C" {
PyObject* PyImport_ImportModule(const char*);
PyObject* PyObject_GetAttrString(PyObject*, const char*);
PyObject* PyObject_CallObject(PyObject*, PyObject*);
PyObject* PyObject_CallNoArgs(PyObject*);
PyObject* PyObject_Call(PyObject*, PyObject*, PyObject*);
}
"#;

const PYBIND11_H: &str = r#"
#pragma once
namespace pybind11 {
template<class... Args> struct constructor {};
template<class... Args> constructor<Args...> init();
struct object { object operator()() const; };
template<class T> struct object_api { object attr(const char*) const; };
struct module_ : object_api<module_> {
    static module_ import(const char*);
    template<class F> module_& def(const char*, F&&) { return *this; }
};
template<class T> struct class_ {
    class_(module_&, const char*);
    template<class F> class_& def(const char*, F&&);
    template<class... Args> class_& def(const constructor<Args...>&);
};
}
#define PYBIND11_MODULE(name, var) static void pybind11_init_##name(pybind11::module_& var)
#define PYBIND11_EMBEDDED_MODULE(name, var) PYBIND11_MODULE(name, var)
"#;

const BINDINGS: &str = r#"
#include "Python.h"
#include "pybind11.h"
namespace py = pybind11;

static PyObject* native_fn(PyObject*, PyObject*) { return nullptr; }
static PyObject* native_method(PyObject*, PyObject*) { return nullptr; }

static PyMethodDef native_methods[] = {{"read", (PyCFunction)native_fn, 0, nullptr}, {}};
static PyMethodDef widget_methods[] = {{"read", &native_method, 0, nullptr}, {}};
static PyTypeObject widget_type = {.tp_name = "pkg.native.Widget", .tp_methods = widget_methods};
void setup_native() {
    static PyTypeObject other_type = {0, "Other", 0, widget_methods};
    static PyModuleDef native = {PyModuleDef_HEAD_INIT, "pkg.native", nullptr, -1, native_methods};
}

int double_it(int n) { return n * 2; }
int triple_it(int n) { return n * 3; }
struct Widget {
    Widget() {}
    Widget(int) {}
    Widget(double) {}
    int run() { return 2; }
    int stop() { return 3; }
};
PYBIND11_MODULE(bindings, m) {
    m.def("double", &double_it);
    m.def("calculate", [](int n) { return double_it(n) + triple_it(n) + double_it(n); });
    py::class_<Widget>(m, "Widget")
        .def("run", &Widget::run)
        .def("stop", &Widget::stop)
        .def(py::init<int>());
    auto widget = py::class_<Widget>(m, "DefaultWidget");
    widget.def(py::init<>());
    auto unrelated = py::module_::import("elsewhere");
    unrelated.def("external_module", &double_it);
    py::class_<Widget>(unrelated, "ExternalWidget").def("run", &Widget::run);
}
PYBIND11_EMBEDDED_MODULE(builtin, m) {
    m.def("triple", triple_it);
}
extern "C" {
int c_compute(int n) { return double_it(n); }
static int private_compute(int n) { return n; }
}
extern "C" int c_declared(int);
int c_declared(int n) { return n; }
int main() { return 0; }

void callbacks() {
    auto mod = PyImport_ImportModule("app.tasks");
    auto task = PyObject_GetAttrString(mod, "start");
    PyObject_CallObject(task, nullptr);
    PyObject_CallNoArgs(task);
    PyObject_Call(task, nullptr, nullptr);
    PyObject_GetAttrString(mod, "unused");
    py::module_::import("app.hooks").attr("on_ready")();
    py::module_::import("app.hooks").attr("unused");
}
"#;

fn loc(text: &str) -> String {
    let line = BINDINGS
        .lines()
        .position(|line| line.contains(text))
        .unwrap()
        + 1;
    format!("bindings.cpp:{line}")
}

#[test]
fn resolves_python_bridges_and_reuses_cached_facts() {
    atlas_cpp::libclang_available().expect("libclang for Python bridge fixture");
    let dir = std::env::temp_dir().join(format!("atlas-cpp-py-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let dir = fs::canonicalize(dir)
        .map(atlas_cpp::paths::simplify)
        .unwrap();
    fs::write(dir.join("Python.h"), PYTHON_H).unwrap();
    fs::write(dir.join("pybind11.h"), PYBIND11_H).unwrap();
    fs::write(dir.join("bindings.cpp"), BINDINGS).unwrap();
    fs::write(dir.join("plain.c"), "int c_plain(void) { return 0; }").unwrap();
    let db = dir.join("compile_commands.json");
    let units = json!([
        { "directory": dir, "file": "bindings.cpp",
          "arguments": ["clang++", "-std=c++20", "-c", "bindings.cpp"] },
        { "directory": dir, "file": "plain.c", "arguments": ["clang", "--target=aarch64-apple-darwin", "-c", "plain.c"] }
    ]);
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
    assert_eq!(cold.report.cache.as_ref().unwrap().parsed, 2);
    assert!(!cold.py.is_empty());
    assert!(cold.tcl.is_empty());
    let function = |id: &str| {
        cold.atlas
            .base
            .functions
            .iter()
            .find(|f| f.id == id)
            .unwrap()
    };
    let binding = |module: &str, class: Option<&str>, name: &str| {
        cold.py
            .bindings
            .iter()
            .find(|b| b.module == module && b.class_name.as_deref() == class && b.py_name == name)
            .unwrap_or_else(|| panic!("missing {module} {class:?} {name}: {:#?}", cold.py.bindings))
    };
    for (class, target, entry) in [
        (None, "native_fn", "static PyMethodDef native_methods"),
        (
            Some("Widget"),
            "native_method",
            "static PyMethodDef widget_methods",
        ),
        (
            Some("Other"),
            "native_method",
            "static PyMethodDef widget_methods",
        ),
    ] {
        let b = binding("pkg.native", class, "read");
        assert_eq!(b.via, "cpython");
        assert_eq!(b.reg, loc(entry));
        assert_eq!(b.target_ids.len(), 1);
        assert_eq!(function(&b.target_ids[0]).name, target);
    }
    for (module, class, name, targets) in [
        ("bindings", None, "double", vec!["double_it"]),
        (
            "bindings",
            None,
            "calculate",
            vec!["double_it", "triple_it"],
        ),
        ("bindings", Some("Widget"), "run", vec!["Widget::run"]),
        ("bindings", Some("Widget"), "stop", vec!["Widget::stop"]),
        ("builtin", None, "triple", vec!["triple_it"]),
    ] {
        let b = binding(module, class, name);
        assert_eq!(b.via, "pybind11");
        let member = if class.is_some() {
            format!(".def(\"{name}\", &Widget::{name})")
        } else {
            format!("m.def(\"{name}\",")
        };
        assert_eq!(b.reg, loc(&member));
        let mut names: Vec<_> = b
            .target_ids
            .iter()
            .map(|id| function(id).name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, targets);
    }
    for (class, signature, registration) in [
        ("Widget", "(int)", ".def(py::init<int>())"),
        ("DefaultWidget", "()", ".def(py::init<>())"),
    ] {
        let ctor = binding("bindings", Some(class), "__init__");
        assert_eq!(ctor.reg, loc(registration));
        assert_eq!(ctor.target_ids.len(), 1);
        let f = function(&ctor.target_ids[0]);
        assert_eq!(f.name, format!("Widget::Widget{signature}"));
        assert!(f.id.contains(signature), "{}", f.id);
    }
    assert_eq!(cold.py.bindings.len(), 10);
    let exports: Vec<_> = cold
        .py
        .c_exports
        .iter()
        .map(|e| {
            assert_eq!(function(&e.target_id).name, e.symbol);
            e.symbol.as_str()
        })
        .collect();
    assert_eq!(exports, ["c_compute", "c_declared", "c_plain"]);
    let embeds: Vec<_> = cold
        .py
        .embeds
        .iter()
        .map(|e| {
            assert_eq!(function(&e.caller_id).name, "callbacks");
            (e.module.as_str(), e.attr.as_str(), e.loc.clone())
        })
        .collect();
    assert_eq!(
        embeds,
        [
            (
                "app.hooks",
                "on_ready",
                loc("import(\"app.hooks\").attr(\"on_ready\")")
            ),
            ("app.tasks", "start", loc("PyObject_CallObject(task")),
            ("app.tasks", "start", loc("PyObject_CallNoArgs(task")),
            ("app.tasks", "start", loc("PyObject_Call(task")),
        ]
    );

    let warm = build_with(&options, &extra).unwrap();
    let stats = warm.report.cache.as_ref().unwrap();
    assert_eq!(stats.hits, cold.report.cache.as_ref().unwrap().parsed);
    assert_eq!(stats.parsed, 0);
    assert_eq!(warm.py, cold.py);
    fs::remove_dir_all(dir).unwrap();
}
