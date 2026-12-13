use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::fs;

#[test]
fn resolves_one_and_two_hop_registrations_across_units() {
    if let Err(err) = atlas_cpp::libclang_available() {
        eprintln!("Skipping Tcl wrapper fixture: {err}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("atlas-tcl-wrapper-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = atlas_cpp::paths::simplify(fs::canonicalize(dir).unwrap());
    fs::write(
        dir.join("api.h"),
        r#"
struct Interp;
using Handler = int();
void Tcl_CreateObjCommand(Interp*, const char*, Handler*, void*, void*);
void register_cmd(Interp*, const char*, Handler*);
void add_app_cmd(Handler*, const char*, const char*, Handler*);
"#,
    )
    .unwrap();
    fs::write(
        dir.join("wrapper.cpp"),
        r#"
#include "api.h"
void register_cmd(Interp* interp, const char* name, Handler* cb) {
    Tcl_CreateObjCommand(interp, name, cb, nullptr, nullptr);
}
void add_app_cmd(Handler* cb, const char* label, const char* name, Handler* fallback) {
    register_cmd(nullptr, name, cb);
    if (!cb) add_app_cmd(cb, label, name, fallback);
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("commands.cpp"),
        r#"
#include "api.h"
int run_cb() { return 0; }
void unrelated(const char*, Handler*) {}
void install_one(Interp* interp) { register_cmd(interp, "run", run_cb); }
int fallback() { return 0; }
void install_two() { add_app_cmd(&run_cb, "unused", "::run", fallback); }
Handler* choose_handler() { return run_cb; }
void ignored() {
    unrelated("ghost", run_cb);
    register_cmd(nullptr, "dynamic", choose_handler());
}
"#,
    )
    .unwrap();
    let units: Vec<_> = ["commands.cpp", "wrapper.cpp"]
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
    let built = build_with(&options, &extra).unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    let id = |name| {
        built
            .atlas
            .base
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap()
            .id
            .as_str()
    };
    assert_eq!(built.tcl.commands.len(), 2);
    for (registrar, line) in [("install_one", 5), ("install_two", 7)] {
        let command = built
            .tcl
            .commands
            .iter()
            .find(|c| c.registrar_id.as_deref() == Some(id(registrar)))
            .unwrap();
        assert_eq!(command.tcl_name, "run");
        assert_eq!(command.handler_id, id("run_cb"));
        assert_eq!(command.reg, format!("commands.cpp:{line}"));
    }
    let warm = build_with(&options, &extra).unwrap();
    assert_eq!(warm.report.cache.unwrap().hits, 2);
    assert_eq!(warm.tcl, built.tcl);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reads_cached_facts_from_before_wrapper_support() {
    let legacy = json!({"registrations": [], "subcommands": [], "swig_targets": [], "evals": []});
    let facts: atlas_cpp::tcl_bridge::Facts = serde_json::from_value(legacy.clone()).unwrap();
    assert!(facts.is_empty());
    assert_eq!(serde_json::to_value(facts).unwrap(), legacy);
}

#[test]
fn resolves_deeply_parenthesized_const_name_in_wrapper() {
    if let Err(err) = atlas_cpp::libclang_available() {
        eprintln!("Skipping Tcl wrapper paren fixture: {err}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("atlas-tcl-paren-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let dir = atlas_cpp::paths::simplify(fs::canonicalize(dir).unwrap());
    fs::write(
        dir.join("main.cpp"),
        r#"
struct Interp;
using Handler = int();
void Tcl_CreateObjCommand(Interp*, const char*, Handler*, void*, void*);
void register_cmd(Interp* interp, const char* name, Handler* cb) {
    Tcl_CreateObjCommand(interp, name, cb, nullptr, nullptr);
}
int run_cb() { return 0; }
const char* kName = "deep_run";
void install(Interp* interp) {
    register_cmd(interp, ((((((((((((((((((kName)))))))))))))))))), run_cb);
}
"#,
    )
    .unwrap();
    let db = dir.join("compile_commands.json");
    fs::write(
        &db,
        serde_json::to_vec(&[json!({
            "directory": dir,
            "file": "main.cpp",
            "arguments": ["clang++", "-std=c++17", "-c", "main.cpp"]
        })])
        .unwrap(),
    )
    .unwrap();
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
    let built = atlas_cpp::build(&options).unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    assert_eq!(built.tcl.commands.len(), 1);
    assert_eq!(built.tcl.commands[0].tcl_name, "deep_run");
    fs::remove_dir_all(dir).unwrap();
}
