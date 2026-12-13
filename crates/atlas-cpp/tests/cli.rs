//! fixtures/cpp-cli against its hand-written answer (expected.json, C2-3): the functions and the
//! C1 edges, every CLI command with its path, root, registration and description, the inline
//! handlers in the report, and none of the `notCommands`. The fixture is configured with CMake
//! (targets from the File API); its CLI11 and cxxopts stand-ins are a separate CMake project, so
//! their functions are not repository functions. Without libclang or cmake the test says so and
//! passes.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-cli")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn skip() -> bool {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 C/C++ CLI 고정 사례를 건너뜀: {e}");
        return true;
    }
    if std::process::Command::new("cmake")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("SKIP: cmake가 없어 C/C++ CLI 고정 사례를 건너뜀");
        return true;
    }
    false
}

fn build(dir: &std::path::Path, jobs: usize) -> atlas_cpp::Built {
    let config = Config::from_toml(&format!(
        "[cpp]\nbuild_dir = {}\n",
        serde_json::to_string(&dir.join("build").display().to_string()).expect("string")
    ))
    .expect("config");
    atlas_cpp::build(&atlas_cpp::Options {
        dir: fixture(),
        compile_commands: None,
        jobs,
        worker: None,
        repo: Repo {
            name: "cpp-cli".into(),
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

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// Data function id → expected key, by file and line as scripts/cpp-compare.mjs does.
fn keys(exp: &Value, b: &atlas_cpp::Built) -> HashMap<String, String> {
    let fns = exp["functions"].as_array().expect("functions");
    let mut out = HashMap::new();
    for f in &b.atlas.base.functions {
        let hits: Vec<&Value> = fns
            .iter()
            .filter(|e| {
                let line = e["line"].as_u64().unwrap_or(0);
                let start = e.get("start").and_then(Value::as_u64).unwrap_or(line);
                s(e, "file") == Some(f.file.as_str()) && (start..=line).contains(&u64::from(f.line))
            })
            .collect();
        assert_eq!(hits.len(), 1, "{} ({}:{})", f.id, f.file, f.line);
        out.insert(f.id.clone(), s(hits[0], "key").expect("key").to_string());
    }
    out
}

#[test]
#[cfg_attr(windows, ignore = "fixture uses POSIX <getopt.h>/<unistd.h>")]
fn cli_commands_match_the_answer() {
    if skip() {
        return;
    }
    let dir = temp("cli");
    let b = build(&dir, 1);
    let exp = expected();
    let data = serde_json::to_value(&b.atlas).expect("data");
    let report = atlas_model::validate(&data);
    assert!(report.ok(), "{:?}", report.errors);
    assert_eq!(b.report.targets_from, "cmake");
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    let key = keys(&exp, &b);
    let key_of = |id: &str| key.get(id).cloned().unwrap_or_else(|| format!("? {id}"));

    // functions: every one of the answer, once
    let want: BTreeSet<&str> = exp["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .filter_map(|f| s(f, "key"))
        .collect();
    let got: BTreeSet<&str> = key.values().map(String::as_str).collect();
    assert_eq!(got, want);
    assert_eq!(b.atlas.base.functions.len(), want.len());

    // edges: the C1 ones and the C2 table edges (C2-1), nothing outside the answer
    let edges: BTreeSet<(String, String, String)> = b
        .atlas
        .base
        .edges
        .iter()
        .map(|e| (key_of(&e.from), key_of(&e.to), e.kind.as_str().to_string()))
        .collect();
    let mut c1 = BTreeSet::new();
    let mut all = BTreeSet::new();
    for e in exp["edges"].as_array().expect("edges") {
        let t = (
            s(e, "from").expect("from").to_string(),
            s(e, "to").expect("to").to_string(),
            s(e, "kind").expect("kind").to_string(),
        );
        if s(e, "stage").unwrap_or("C1") == "C1" {
            c1.insert(t.clone());
        }
        all.insert(t);
    }
    assert!(c1.is_subset(&edges));
    assert_eq!(edges, all);

    // commands
    let cmds = &b.atlas.base.commands;
    let mut cli_want = 0;
    let mut inline_want = BTreeSet::new();
    for e in exp["commands"].as_array().expect("commands") {
        let path = s(e, "path").expect("path");
        if let Some(i) = s(e, "inline") {
            inline_want.insert(i.to_string());
            continue;
        }
        let root = s(e, "root").expect("root");
        if s(e, "group").is_none() {
            // the program's own command (C1)
            let c = cmds
                .iter()
                .find(|c| c.group != "CLI" && key_of(&c.root) == root)
                .unwrap_or_else(|| panic!("no command for {path}"));
            assert_eq!(c.label, path);
            continue;
        }
        cli_want += 1;
        let c = cmds
            .iter()
            .find(|c| c.label == path)
            .unwrap_or_else(|| panic!("no CLI command {path}"));
        assert_eq!(
            (c.group.as_str(), c.verb.as_str()),
            ("CLI", "CLI"),
            "{path}"
        );
        assert_eq!(c.id, path);
        assert_eq!(key_of(&c.root), root, "{path}");
        assert_eq!(c.reg.as_deref(), s(e, "reg"), "{path}");
        if let Some(d) = s(e, "desc") {
            assert_eq!(c.desc.as_deref(), Some(d), "{path}");
        }
    }
    assert_eq!(cmds.iter().filter(|c| c.group == "CLI").count(), cli_want);
    assert_eq!(b.report.adapters.subcommands, cli_want);
    let inline_got: BTreeSet<String> = b.report.adapters.inline_handlers.iter().cloned().collect();
    assert_eq!(inline_got, inline_want);
    assert!(b.report.adapters.command_collisions.is_empty());
    // FFI commands (C2-2) say a function is a public API, not that a branch is a command
    for n in exp["notCommands"].as_array().expect("notCommands") {
        for c in cmds.iter().filter(|c| c.group != "FFI") {
            let by_root = s(n, "root").is_some_and(|r| key_of(&c.root) == r);
            let by_path = s(n, "path").is_some_and(|p| c.label == p);
            assert!(!by_root && !by_path, "{} matches {n}", c.label);
        }
    }

    // a second build gives the same data
    let again = build(&dir, 1);
    assert_eq!(
        serde_json::to_string(&again.atlas).expect("data"),
        serde_json::to_string(&b.atlas).expect("data")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Four C programs' `main` share the USR `c:@F@main`, six C++ ones `c:@F@main#I#**C#`, and the
/// static `usage` of optc, mbox, xtool and deep share `c:main.c@F@usage`. Functions are merged by USR, file and
/// line, so each stays its own and calls go to the one of the caller's program.
#[test]
fn functions_of_one_usr_in_two_programs_stay_apart() {
    if skip() {
        return;
    }
    let dir = temp("cli-usr");
    let b = build(&dir, 1);
    let f = &b.atlas.base.functions;
    let mains: BTreeSet<(&str, &str)> = f
        .iter()
        .filter(|x| {
            x.symbol
                .as_deref()
                .is_some_and(|u| u.starts_with("c:@F@main"))
        })
        .map(|x| (x.id.as_str(), x.file.as_str()))
        .collect();
    assert_eq!(mains.len(), 10, "{mains:?}");
    let usage: Vec<&atlas_model::schema::Function> = f
        .iter()
        .filter(|x| x.symbol.as_deref() == Some("c:main.c@F@usage"))
        .collect();
    let files: BTreeSet<&str> = usage.iter().map(|x| x.file.as_str()).collect();
    assert_eq!(
        files,
        BTreeSet::from([
            "src/deep/main.c",
            "src/mbox/main.c",
            "src/optc/main.c",
            "src/xtool/main.c"
        ])
    );
    for u in &usage {
        let main = f
            .iter()
            .find(|x| x.file == u.file && x.symbol.as_deref() == Some("c:@F@main"))
            .expect("main");
        let to: Vec<&str> = b
            .atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from == main.id && e.to.contains("usage"))
            .map(|e| e.to.as_str())
            .collect();
        assert_eq!(to, vec![u.id.as_str()], "{}", main.id);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
