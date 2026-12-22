//! End-to-end mixed C/C++ + Python build & standalone Python CLI build tests.
use atlas_model::schema::{Atlas, EdgeKind};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_repo-atlas"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).expect("mkdir");
    }
    std::fs::write(path, body).expect("write");
}

fn build_cpp(dir: &Path, src: &str) -> (Atlas, String) {
    let root = std::fs::canonicalize(dir).expect("canon");
    let src = root.join(src);
    let inc = format!("-I{}", root.join("include").display());
    let cc = json!([{
        "directory": root.display().to_string(),
        "file": src.display().to_string(),
        "arguments": ["clang++", "-std=c++17", inc, "-c", src.display().to_string()]
    }]);
    let cc_path = root.join("compile_commands.json");
    std::fs::write(&cc_path, cc.to_string()).expect("write cc");

    let out = root.join("atlas-data.json");
    let output = Command::new(bin())
        .args([
            "build",
            root.to_str().unwrap(),
            "--compile-commands",
            cc_path.to_str().unwrap(),
            "--no-cache",
            "--overwrite",
            "--jobs",
            "1",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .expect("run repo-atlas");
    assert!(
        output.status.success(),
        "repo-atlas failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let text = std::fs::read_to_string(&out).expect("read out");
    (
        Atlas::from_json(&text).expect("parse atlas"),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[test]
fn standalone_python_build_validates() {
    let dir = temp_dir("py-standalone");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/py-core");
    let out = dir.join("py-atlas.json");
    let status = Command::new(bin())
        .args([
            "build",
            fixture.to_str().unwrap(),
            "--lang",
            "python",
            "--out",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("run repo-atlas");
    assert!(status.success(), "repo-atlas --lang python failed");
    let text = std::fs::read_to_string(&out).expect("read out");
    let atlas = Atlas::from_json(&text).expect("parse atlas");
    assert_eq!(atlas.repo.lang.as_deref(), Some("python"));
    assert!(!atlas.base.commands.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mixed_cpp_and_python_bridges_all_directions() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("cpp-py-bridge");
    write(
        &dir,
        "include/Python.h",
        r#"#pragma once
struct PyObject {};
typedef PyObject* (*PyCFunction)(PyObject*, PyObject*);
struct PyMethodDef {
    const char* ml_name;
    PyCFunction ml_meth;
    int ml_flags;
    const char* ml_doc;
};
struct PyModuleDef_Base { int unused; };
struct PyModuleDef {
    PyModuleDef_Base m_base;
    const char* m_name;
    const char* m_doc;
    long m_size;
    PyMethodDef* m_methods;
};
PyObject* PyModule_Create(PyModuleDef*);
PyObject* PyImport_ImportModule(const char*);
PyObject* PyObject_GetAttrString(PyObject*, const char*);
PyObject* PyObject_CallObject(PyObject*, PyObject*);
"#,
    );
    write(
        &dir,
        "include/pybind11.h",
        r#"#pragma once
namespace pybind11 {
template <typename... Args> struct init {};
struct object {
    object attr(const char*) const { return {}; }
    template <typename... Args> object operator()(Args&&...) const { return {}; }
};
struct module_ : object {
    static module_ import(const char*) { return {}; }
    template <typename Fn> module_& def(const char*, Fn&&) { return *this; }
};
template <typename T> struct class_ {
    class_(module_&, const char*) {}
    template <typename Fn> class_& def(const char*, Fn&&) { return *this; }
    template <typename... Args> class_& def(init<Args...>) { return *this; }
};
}
#define PYBIND11_MODULE(name, variable) void pybind11_init_##name(pybind11::module_& variable)
"#,
    );
    write(
        &dir,
        "src/native.cpp",
        r#"#include "Python.h"
#include "pybind11.h"

namespace py = pybind11;

extern "C" int c_compute(int x) { return x + 1; }

static PyObject* py_fast_hash(PyObject*, PyObject*) {
    PyObject* mod = PyImport_ImportModule("app.hooks");
    PyObject* cb = PyObject_GetAttrString(mod, "on_done");
    return PyObject_CallObject(cb, nullptr);
}

static PyMethodDef kMethods[] = {
    {"fast_hash", py_fast_hash, 1, "hash"},
    {nullptr, nullptr, 0, nullptr},
};

static PyModuleDef kMod = {{0}, "cmod", "doc", -1, kMethods};

PyObject* PyInit_cmod() { return PyModule_Create(&kMod); }

struct Solver {
    Solver() {}
    int solve() {
        py::module_::import("app.hooks").attr("on_progress")();
        return 42;
    }
};

PYBIND11_MODULE(pbmod, m) {
    py::class_<Solver>(m, "Solver")
        .def(py::init<>())
        .def("solve", &Solver::solve);
    m.def("ping", []() { return c_compute(1); });
}

int main() { return c_compute(0); }
"#,
    );
    write(&dir, "app/__init__.py", "");
    write(
        &dir,
        "app/hooks.py",
        r#"def on_done():
    return 1

def on_progress():
    return 2
"#,
    );
    write(
        &dir,
        "app/main.py",
        r#"import ctypes
import tkinter as tk
import cmod
import pbmod

lib = ctypes.CDLL("libnative.so")

def helper():
    return 0

def run_all():
    helper()
    cmod.fast_hash()
    s = pbmod.Solver()
    s.solve()
    pbmod.ping()
    lib.c_compute(5)

btn = tk.Button(command=cmod.fast_hash)

if __name__ == "__main__":
    run_all()
"#,
    );

    write(&dir, "scripts/unrelated.py", UNRELATED_PY);
    write(
        &dir,
        "app/widget.py",
        r#"import cmod
import tkinter as tk

def install():
    tk.Button(command=cmod.fast_hash)

def unrelated():
    return 0
"#,
    );
    let (atlas, summary) = build_cpp(&dir, "src/native.cpp");
    assert!(summary.contains("브리지 "));
    assert!(
        atlas
            .base
            .functions
            .iter()
            .any(|f| f.id == "app.widget::install")
    );
    assert!(
        !atlas
            .base
            .functions
            .iter()
            .any(|f| f.id == "app.widget::unrelated" || f.file == "scripts/unrelated.py")
    );
    assert!(!atlas.base.commands.iter().any(|c| {
        c.reg
            .as_deref()
            .is_some_and(|r| r.starts_with("scripts/unrelated.py:"))
    }));
    assert!(!atlas.crates.iter().any(|c| c.id == "scripts"));
    for id in ["app.main::<module>", "app.main::helper"] {
        assert!(
            atlas.base.functions.iter().any(|f| f.id == id),
            "missing {id}"
        );
    }
    let edges = &atlas.base.edges;
    let has_edge = |from_sub: &str, to_sub: &str, via: &str| {
        edges.iter().any(|e| {
            e.from.contains(from_sub)
                && e.to.contains(to_sub)
                && e.kind == EdgeKind::Call
                && e.via.as_deref() == Some(via)
        })
    };

    // Python -> CPython PyMethodDef
    assert!(
        has_edge("app.main::run_all", "py_fast_hash", "cpython"),
        "missing cpython edge in {edges:#?}"
    );
    // Python -> pybind11 class method & lambda target
    assert!(
        has_edge("app.main::run_all", "Solver::solve", "pybind11"),
        "missing pybind11 method edge in {edges:#?}"
    );
    assert!(
        has_edge("app.main::run_all", "c_compute", "pybind11")
            || has_edge("app.main::run_all", "c_compute", "ctypes"),
        "missing pybind11/ctypes c_compute edge in {edges:#?}"
    );
    // C++ embedded Python -> Python hooks
    assert!(
        has_edge("py_fast_hash", "app.hooks::on_done", "py embed"),
        "missing CPython embed edge in {edges:#?}"
    );
    assert!(
        has_edge("Solver::solve", "app.hooks::on_progress", "py embed"),
        "missing pybind11 embed edge in {edges:#?}"
    );
    // Tkinter UI command -> CPython binding
    assert!(
        atlas
            .base
            .commands
            .iter()
            .any(|c| c.group == "Py UI" && c.root.contains("py_fast_hash")),
        "missing Py UI -> CPython command: {:#?}",
        atlas.base.commands
    );

    let _ = std::fs::remove_dir_all(&dir);
}

const UNRELATED_PY: &str = r#"from fastapi import FastAPI
app = FastAPI()

@app.get("/unrelated")
def unrelated():
    return 0

if __name__ == "__main__":
    unrelated()
"#;

#[test]
fn unmatched_ctypes_leaves_cpp_atlas_intact_and_skips_ts_scan() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("cpp-py-unmatched");
    let src = "src/native.cpp";
    write(
        &dir,
        src,
        r#"extern "C" int exported() { return 1; }
int main() { return exported(); }"#,
    );
    let (before, _) = build_cpp(&dir, src);
    write(&dir, "scripts/unrelated.py", UNRELATED_PY);
    write(
        &dir,
        "user.py",
        "import ctypes\nlib = ctypes.CDLL('native')\nlib.missing()\n",
    );
    std::fs::write(dir.join("invalid.ts"), [0xff]).unwrap();
    let (after, _) = build_cpp(&dir, src);
    assert_eq!(before, after);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctypes_only_export_is_reached_through_an_aliased_loader_in_another_file() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("cpp-py-ctypes-alias");
    let src = "src/native.cpp";
    write(
        &dir,
        src,
        r#"extern "C" int exported() { return 1; }
int main() { return exported(); }"#,
    );
    write(&dir, "pkg/__init__.py", "");
    write(
        &dir,
        "pkg/loader.py",
        "from ctypes import CDLL as Loader\nlib = Loader('native')\n",
    );
    // the caller names no ctypes itself
    write(
        &dir,
        "app.py",
        "from pkg.loader import lib\n\ndef run():\n    return lib.exported()\n",
    );
    let (atlas, _) = build_cpp(&dir, src);
    assert!(
        atlas.base.edges.iter().any(|e| e.from == "app::run"
            && e.to.contains("exported")
            && e.via.as_deref() == Some("ctypes")),
        "{:#?}",
        atlas.base.edges
    );
    let _ = std::fs::remove_dir_all(&dir);
}
