//! Exercise the full build and parse cache without a Tcl installation.
use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::fs;

const TCL_H: &str = r#"
#pragma once

struct Tcl_Interp;
struct Tcl_Obj;

using ClientData = void*;
using Tcl_Command = void*;
using Tcl_ObjCmdProc = int(ClientData, Tcl_Interp*, int, Tcl_Obj* const*);
using Tcl_CmdProc = int(ClientData, Tcl_Interp*, int, const char**);
using Tcl_CmdDeleteProc = void(ClientData);

constexpr int TCL_OK = 0;
constexpr int TCL_ERROR = 1;

extern "C" {
Tcl_Command Tcl_CreateObjCommand(Tcl_Interp*, const char*, Tcl_ObjCmdProc*,
                                 ClientData, Tcl_CmdDeleteProc*);
Tcl_Command Tcl_CreateCommand(Tcl_Interp*, const char*, Tcl_CmdProc*,
                              ClientData, Tcl_CmdDeleteProc*);
int Tcl_GetIndexFromObj(Tcl_Interp*, Tcl_Obj*, const char* const*, const char*, int, int*);
int Tcl_Eval(Tcl_Interp*, const char*);
int Tcl_EvalEx(Tcl_Interp*, const char*, int, int);
int Tcl_GlobalEval(Tcl_Interp*, const char*);
int Tcl_EvalFile(Tcl_Interp*, const char*);
inline void Tcl_SetObjResult(Tcl_Interp*, Tcl_Obj*) {}
}
"#;

const COMMANDS: &str = r#"
#include "tcl.h"

int Dispatch(ClientData, Tcl_Interp*, int, Tcl_Obj* const*);
int Legacy(ClientData, Tcl_Interp*, int, const char**) { return TCL_OK; }
int RunCmd(ClientData, Tcl_Interp*, int, Tcl_Obj* const*) { return TCL_OK; }
int CopyCmd(ClientData, Tcl_Interp*, int, Tcl_Obj* const*) { return TCL_OK; }
int RemoveCmd(ClientData, Tcl_Interp*, int, Tcl_Obj* const*) { return TCL_OK; }

struct Engine { static int run() { return TCL_OK; } };
int _wrap_engine(ClientData, Tcl_Interp* interp, int, Tcl_Obj* const* args) {
    Tcl_SetObjResult(interp, args[0]);
    return Engine::run();
}

int _wrap_ambiguous(ClientData data, Tcl_Interp* interp, int argc, Tcl_Obj* const* args) {
    return RunCmd(data, interp, argc, args) + CopyCmd(data, interp, argc, args);
}

struct CmdEntry { const char* name; Tcl_ObjCmdProc* proc; };
static const CmdEntry kCmds[] = {{"::run", RunCmd}, {"copy", &CopyCmd}};
static const CmdEntry kSentinel[] = {{"remove", RemoveCmd}, {nullptr, nullptr}};

int Example_Init(Tcl_Interp* interp) {
    Tcl_CreateObjCommand(interp, "::app::dispatch", &Dispatch, nullptr, nullptr);
    Tcl_CreateObjCommand(interp, "alias", Dispatch, nullptr, nullptr);
    Tcl_CreateCommand(interp, "legacy", Legacy, nullptr, nullptr);
    Tcl_CreateObjCommand(interp, "engine", _wrap_engine, nullptr, nullptr);
    Tcl_CreateObjCommand(interp, "ambiguous", _wrap_ambiguous, nullptr, nullptr);
    for (const auto& command : kCmds) {
        Tcl_CreateObjCommand(interp, command.name, command.proc, nullptr, nullptr);
    }
    for (auto command = kSentinel; command->name; ++command) {
        Tcl_CreateObjCommand(interp, command->name, command->proc, nullptr, nullptr);
    }
    return TCL_OK;
}

void Evaluate(Tcl_Interp* interp, const char* dynamic) {
    const char* script = "legacy";
    Tcl_Eval(interp, "app::dispatch read");
    Tcl_EvalEx(interp, script, -1, 0);
    Tcl_GlobalEval(interp, "run");
    Tcl_EvalFile(interp, "scripts/setup.tcl");
    Tcl_Eval(interp, dynamic);
}
"#;

const DISPATCH: &str = r#"
#include "tcl.h"

int Read() { return TCL_OK; }
int Audit() { return TCL_OK; }
int Save() { return TCL_OK; }
int Other() { return TCL_ERROR; }

int Dispatch(ClientData, Tcl_Interp* interp, int, Tcl_Obj* const* objv) {
    enum Operation { CMD_READ, CMD_GET, CMD_SAVE, CMD_EXTERNAL };
    static const char* const names[] = {"read", "get", "save", "external", nullptr};
    int index;
    if (Tcl_GetIndexFromObj(interp, objv[1], names, "operation", 0, &index) != TCL_OK)
        return TCL_ERROR;
    switch (index) {
        case CMD_READ:
        case CMD_GET:
            Audit();
            return Read();
        case CMD_SAVE: {
            return Save();
        }
        case CMD_EXTERNAL:
            Tcl_SetObjResult(interp, objv[0]);
            return TCL_OK;
        default:
            return Other();
    }
}
"#;

fn loc(source: &str, text: &str) -> String {
    let line = source.lines().position(|line| line.contains(text)).unwrap() + 1;
    format!("commands.cpp:{line}")
}

#[test]
fn resolves_tcl_bridges_and_reuses_cached_facts() {
    atlas_cpp::libclang_available().expect("libclang for Tcl bridge fixture");
    let dir = std::env::temp_dir().join(format!("atlas-cpp-tcl-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let dir = fs::canonicalize(dir)
        .map(atlas_cpp::paths::simplify)
        .unwrap();
    fs::write(dir.join("tcl.h"), TCL_H).unwrap();
    fs::write(dir.join("commands.cpp"), COMMANDS).unwrap();
    fs::write(dir.join("dispatch.cpp"), DISPATCH).unwrap();
    let units: Vec<_> = ["commands.cpp", "dispatch.cpp"]
        .into_iter()
        .map(|file| {
            json!({
                "directory": dir,
                "file": file,
                "arguments": ["clang++", "-std=c++17", "-c", file]
            })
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
    assert_eq!(cold.report.cache.as_ref().unwrap().parsed, 2);
    assert!(!cold.tcl.is_empty());
    let id = |name: &str| {
        cold.atlas
            .base
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing graph function {name}"))
            .id
            .as_str()
    };

    let commands: Vec<_> = cold
        .tcl
        .commands
        .iter()
        .map(|c| {
            assert_eq!(c.registrar_id.as_deref(), Some(id("Example_Init")));
            (
                c.tcl_name.as_str(),
                c.handler_id.as_str(),
                c.swig_target_id.as_deref(),
                c.reg.clone(),
            )
        })
        .collect();
    assert_eq!(
        commands,
        vec![
            (
                "alias",
                id("Dispatch"),
                None,
                loc(COMMANDS, "\"alias\", Dispatch")
            ),
            (
                "ambiguous",
                id("_wrap_ambiguous"),
                None,
                loc(COMMANDS, "\"ambiguous\", _wrap")
            ),
            (
                "app::dispatch",
                id("Dispatch"),
                None,
                loc(COMMANDS, "\"::app::dispatch\", &Dispatch")
            ),
            (
                "copy",
                id("CopyCmd"),
                None,
                loc(COMMANDS, "command.name, command.proc")
            ),
            (
                "engine",
                id("_wrap_engine"),
                Some(id("Engine::run")),
                loc(COMMANDS, "\"engine\", _wrap")
            ),
            (
                "legacy",
                id("Legacy"),
                None,
                loc(COMMANDS, "Tcl_CreateCommand(interp")
            ),
            (
                "remove",
                id("RemoveCmd"),
                None,
                loc(COMMANDS, "command->name, command->proc")
            ),
            (
                "run",
                id("RunCmd"),
                None,
                loc(COMMANDS, "command.name, command.proc")
            ),
        ]
    );
    let subcommands: Vec<_> = cold
        .tcl
        .subcommands
        .iter()
        .map(|s| {
            (
                s.tcl_name.as_str(),
                s.subcmd_name.as_str(),
                s.target_ids.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        subcommands,
        vec![
            ("alias", "get", vec![id("Audit"), id("Read")]),
            ("alias", "read", vec![id("Audit"), id("Read")]),
            ("alias", "save", vec![id("Save")]),
            ("app::dispatch", "get", vec![id("Audit"), id("Read")]),
            ("app::dispatch", "read", vec![id("Audit"), id("Read")]),
            ("app::dispatch", "save", vec![id("Save")]),
        ]
    );
    let evals: Vec<_> = cold
        .tcl
        .evals
        .iter()
        .map(|e| {
            assert_eq!(e.caller_id, id("Evaluate"));
            (e.is_file, e.text.as_str(), e.loc.clone())
        })
        .collect();
    assert_eq!(
        evals,
        vec![
            (
                false,
                "app::dispatch read",
                loc(COMMANDS, "Tcl_Eval(interp, \"app::dispatch read\")")
            ),
            (false, "legacy", loc(COMMANDS, "Tcl_EvalEx(interp")),
            (false, "run", loc(COMMANDS, "Tcl_GlobalEval(interp")),
            (
                true,
                "scripts/setup.tcl",
                loc(COMMANDS, "Tcl_EvalFile(interp")
            ),
        ]
    );

    let warm = build_with(&options, &extra).unwrap();
    let stats = warm.report.cache.as_ref().unwrap();
    assert_eq!(stats.hits, cold.report.cache.as_ref().unwrap().parsed);
    assert_eq!(stats.parsed, 0);
    assert_eq!(warm.tcl, cold.tcl);
    fs::remove_dir_all(dir).unwrap();
}
