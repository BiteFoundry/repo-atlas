//! End-to-end mixed C/C++ + Tcl/Tk UI build & standalone Tcl CLI build tests.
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

fn build_cpp(dir: &Path, src: &str) -> Atlas {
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
            "--report-out",
            root.join("report.json").to_str().unwrap(),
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
    Atlas::from_json(&text).expect("parse atlas")
}

#[test]
fn standalone_tcl_build_validates() {
    let dir = temp_dir("tcl-standalone");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tcl-ui");
    let out = dir.join("tcl-atlas.json");
    let status = Command::new(bin())
        .args([
            "build",
            fixture.to_str().unwrap(),
            "--lang",
            "tcl",
            "--out",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("run repo-atlas");
    assert!(status.success(), "repo-atlas --lang tcl failed");
    let text = std::fs::read_to_string(&out).expect("read out");
    let atlas = Atlas::from_json(&text).expect("parse atlas");
    assert_eq!(atlas.repo.lang.as_deref(), Some("tcl"));
    assert!(!atlas.base.commands.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mixed_cpp_and_tcl_ui_bridges_both_directions() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("cpp-tcl-ui");
    write(
        &dir,
        "include/tcl.h",
        r#"#pragma once
struct Tcl_Interp;
struct Tcl_Obj;
typedef int (*Tcl_ObjCmdProc)(void*, Tcl_Interp*, int, Tcl_Obj* const[]);
typedef void (*Tcl_CmdDeleteProc)(void*);
void Tcl_CreateObjCommand(Tcl_Interp*, const char*, Tcl_ObjCmdProc, void*, Tcl_CmdDeleteProc);
int Tcl_GetIndexFromObj(Tcl_Interp*, Tcl_Obj*, const char* const*, const char*, int, int*);
int Tcl_Eval(Tcl_Interp*, const char*);
int Tcl_EvalFile(Tcl_Interp*, const char*);
"#,
    );
    write(
        &dir,
        "src/engine.cpp",
        r#"#include "tcl.h"

namespace sim {
class Engine {
public:
    void step() {}
};
static Engine g_engine;
}

static void handle_read() {}
static void handle_write() {}

static int store_cmd(void*, Tcl_Interp* interp, int objc, Tcl_Obj* const objv[]) {
    static const char* const subcmds[] = {"read", "write", nullptr};
    enum Sub { SUB_READ = 0, SUB_WRITE = 1 };
    int idx = 0;
    if (Tcl_GetIndexFromObj(interp, objv[1], subcmds, "subcmd", 0, &idx) != 0) return 1;
    switch (idx) {
        case SUB_READ:
            handle_read();
            break;
        case SUB_WRITE:
            handle_write();
            break;
    }
    Tcl_Eval(interp, "gui::refresh_status");
    return 0;
}

static int _wrap_Engine_step(void*, Tcl_Interp*, int, Tcl_Obj* const[]) {
    sim::g_engine.step();
    return 0;
}

int App_Init(Tcl_Interp* interp) {
    Tcl_CreateObjCommand(interp, "store", store_cmd, nullptr, nullptr);
    Tcl_CreateObjCommand(interp, "engine_step", _wrap_Engine_step, nullptr, nullptr);
    Tcl_EvalFile(interp, "ui/main.tk");
    return 0;
}

int main() {
    return App_Init(nullptr);
}
"#,
    );
    write(
        &dir,
        "ui/main.tk",
        r#"namespace eval gui {
    proc refresh_status {} {
        return 0
    }
    proc on_load {} {
        store read
        engine_step
    }
}
button .b1 -text "Load" -command gui::on_load
button .b2 -text "Save" -command {store write}
"#,
    );

    write(
        &dir,
        "unrelated.tcl",
        "proc separate {} {return 1}\nbutton .b -text Unrelated -command separate\n",
    );
    let atlas = build_cpp(&dir, "src/engine.cpp");
    // T-F01-2. One native main command, followed by the Tcl registrations and UI.
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
    let gate = Command::new(bin())
        .current_dir(&dir)
        .args([
            "gate",
            "atlas-data.json",
            "--report-in",
            "report.json",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(gate.status.success(), "{gate:?}");
    let gate: serde_json::Value = serde_json::from_slice(&gate.stdout).unwrap();
    assert!(atlas.snapshot.is_none());
    assert_eq!(report["toolVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(gate["toolVersion"], report["toolVersion"]);
    assert_eq!(report["functions"], atlas.base.functions.len());
    assert_eq!(report["commands"], gate["summary"]["commands"]);
    assert_eq!(report["cppCommands"], 1);
    assert!(atlas.base.commands.len() > 1);
    assert!(
        !atlas
            .base
            .functions
            .iter()
            .any(|f| f.file == "unrelated.tcl")
    );
    assert!(!atlas.base.commands.iter().any(|c| c.label == "Unrelated"));
    let edges = &atlas.base.edges;
    let has_edge = |from: &str, to_sub: &str, via: &str| {
        edges.iter().any(|e| {
            e.from == from
                && e.to.contains(to_sub)
                && e.kind == EdgeKind::Call
                && e.via.as_deref() == Some(via)
        })
    };

    // Tcl -> C++ subcommand (`store read` -> `handle_read`, NOT `handle_write`)
    assert!(
        has_edge("tcl::gui::on_load", "handle_read", "tcl subcommand"),
        "missing tcl subcommand edge in {edges:#?}"
    );
    assert!(
        !has_edge("tcl::gui::on_load", "handle_write", "tcl subcommand"),
        "unexpected handle_write fan-out in {edges:#?}"
    );
    // Tcl -> SWIG wrapper contracted directly to `sim::Engine::step`
    assert!(
        has_edge("tcl::gui::on_load", "Engine::step", "swig tcl"),
        "missing swig tcl edge in {edges:#?}"
    );
    // C++ Tcl_Eval -> Tcl proc `gui::refresh_status`
    assert!(
        edges.iter().any(|e| {
            e.from.contains("store_cmd")
                && e.to == "tcl::gui::refresh_status"
                && e.via.as_deref() == Some("tcl eval")
        }),
        "missing tcl eval edge in {edges:#?}"
    );
    // C++ Tcl_EvalFile -> Tcl script init `ui/main.tk`
    assert!(
        edges.iter().any(|e| {
            e.from.contains("App_Init")
                && e.to == "tcl::ui/main.tk::<init>"
                && e.via.as_deref() == Some("tcl file")
        }),
        "missing tcl file edge in {edges:#?}"
    );
    // Tk UI commands include both Tcl proc root and direct C++ subcommand root (`store write`)
    assert!(
        atlas
            .base
            .commands
            .iter()
            .any(|c| c.group == "Tk UI" && c.root == "tcl::gui::on_load"),
        "missing Tk UI -> Tcl proc command: {:#?}",
        atlas.base.commands
    );
    assert!(
        atlas
            .base
            .commands
            .iter()
            .any(|c| c.group == "Tk UI" && c.root.contains("handle_write")),
        "missing Tk UI -> C++ subcommand command: {:#?}",
        atlas.base.commands
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tcl_extension_without_main_uses_the_registered_handler() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("cpp-tcl-extension");
    let src = "src/extension.cpp";
    write(
        &dir,
        src,
        r#"struct Tcl_Interp;
struct Tcl_Obj;
typedef int (*Handler)(void*, Tcl_Interp*, int, Tcl_Obj* const[]);
void Tcl_CreateObjCommand(Tcl_Interp*, const char*, Handler, void*, void*);
static int run_cmd(void*, Tcl_Interp*, int, Tcl_Obj* const[]) { return 0; }
int App_Init(Tcl_Interp* interp) {
    Tcl_CreateObjCommand(interp, "run", run_cmd, nullptr, nullptr);
    return 0;
}"#,
    );
    write(&dir, "run.tcl", "run\n");
    write(&dir, "other.tcl", "puts unrelated\n");
    let atlas = build_cpp(&dir, src);
    assert_eq!(atlas.base.commands.len(), 1);
    let cmd = &atlas.base.commands[0];
    assert_eq!(
        (&*cmd.group, &*cmd.verb, &*cmd.label),
        ("Tcl", "CMD", "run")
    );
    assert!(cmd.root.contains("run_cmd"));
    assert!(
        atlas
            .base
            .edges
            .iter()
            .any(|e| e.from == "tcl::run.tcl::<init>" && e.to == cmd.root)
    );
    let result = Command::new(bin())
        .arg("validate")
        .arg(dir.join("atlas-data.json"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn eval_file_fallback_only_exposes_the_connected_script() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("cpp-tcl-eval-file");
    let src = "src/eval.cpp";
    write(
        &dir,
        src,
        r#"struct Tcl_Interp;
int Tcl_EvalFile(Tcl_Interp*, const char*);
int App_Init(Tcl_Interp* interp) { return Tcl_EvalFile(interp, "startup.tcl"); }
"#,
    );
    write(&dir, "startup.tcl", "puts ready\n");
    write(&dir, "other.tcl", "puts unrelated\n");
    let atlas = build_cpp(&dir, src);
    assert_eq!(atlas.base.commands.len(), 1);
    let cmd = &atlas.base.commands[0];
    assert_eq!(
        (&*cmd.verb, &*cmd.root),
        ("SCRIPT", "tcl::startup.tcl::<init>")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
