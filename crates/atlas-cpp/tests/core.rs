//! fixtures/cpp-core against its hand-written answer (expected.json): functions, edges and
//! commands, once from compile commands written here (targets from the top folders) and once
//! through a CMake configure (targets from the File API). libclang is run directly, no index file.
//! Without libclang (or cmake, for the second) the test says so and passes.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::PathBuf;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-core")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn no_libclang() -> bool {
    match atlas_cpp::libclang_available() {
        Ok(()) => false,
        Err(e) => {
            eprintln!("SKIP: libclang이 없어 C/C++ 고정 사례를 건너뜀: {e}");
            true
        }
    }
}

fn build(config: &Config, compile_commands: Option<PathBuf>) -> atlas_cpp::Built {
    atlas_cpp::build(&atlas_cpp::Options {
        dir: fixture(),
        compile_commands,
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "cpp-core".into(),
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
        config,
    })
    .expect("build")
}

/// The parts of the data expected.json pins, in its form.
fn shown(b: &atlas_cpp::Built) -> Value {
    let base = &b.atlas.base;
    let mut summaries = serde_json::Map::new();
    let mut code = serde_json::Map::new();
    for f in &base.functions {
        if let Some(s) = &f.summary {
            let v = match &f.doc {
                Some(d) => json!([s, d]),
                None => json!([s]),
            };
            summaries.insert(f.id.clone(), v);
        }
        if [
            "shapes::geo::max_of",
            "shapes::geo::Square::Square",
            "tool::run",
        ]
        .contains(&f.id.as_str())
        {
            code.insert(f.id.clone(), json!(f.code));
        }
    }
    json!({
        "crates": b.atlas.crates.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
        "functions": base.functions.iter().map(|f| json!([f.id, f.name, f.file, f.line])).collect::<Vec<_>>(),
        "edges": base.edges.iter().map(|e| match e.conf {
            Some(_) => json!([e.from, e.to, e.kind.as_str(), "inferred"]),
            None => json!([e.from, e.to, e.kind.as_str()]),
        }).collect::<Vec<_>>(),
        "commands": base.commands.iter().map(|c| json!([c.id, c.label, c.root, c.reg])).collect::<Vec<_>>(),
        "summaries": summaries,
        "code": code,
    })
}

fn expected() -> Value {
    let text = std::fs::read_to_string(fixture().join("expected.json")).expect("expected.json");
    let mut v: Value = serde_json::from_str(&text).expect("expected.json JSON");
    v.as_object_mut().expect("object").remove("_");
    v
}

fn check(b: &atlas_cpp::Built) {
    assert_eq!(shown(b), expected());
    let data = serde_json::to_value(&b.atlas).expect("data");
    let report = atlas_model::validate(&data);
    assert!(report.ok(), "{:?}", report.errors);
    assert_eq!(b.report.lang, "cpp");
    assert_eq!(
        (b.report.translation_units, b.report.failed_units.len()),
        (4, 0)
    );
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
}

#[test]
fn from_compile_commands_with_folder_targets() {
    if no_libclang() {
        return;
    }
    let dir = temp("cc");
    let fx = std::fs::canonicalize(fixture()).expect("fixture");
    let include = format!("-I{}", fx.join("shapes").display());
    let entry = |file: &str, args: Vec<&str>| {
        let f = fx.join(file).display().to_string();
        let mut a: Vec<String> = args.into_iter().map(String::from).collect();
        a.extend(["-c".to_string(), f.clone()]);
        json!({"directory": dir.display().to_string(), "file": f, "arguments": a})
    };
    let cc = json!([
        entry("shapes/shape.cpp", vec!["c++", "-std=c++17", &include]),
        entry("shapes/util.cpp", vec!["c++", "-std=c++17", &include]),
        entry("app/main.cpp", vec!["c++", "-std=c++17", &include]),
        entry("tool/main.c", vec!["cc"]),
    ]);
    let path = dir.join("compile_commands.json");
    std::fs::write(&path, cc.to_string()).expect("write");
    let b = build(&Config::default(), Some(path));
    // the fixture is a CMake project: its targets come from a configure-only run (C3-2), with the
    // same names as its top folders; without cmake they are the top folders
    let cmake = std::process::Command::new("cmake")
        .arg("--version")
        .output()
        .is_ok();
    let from = if cmake { "cmake-configure" } else { "folders" };
    assert_eq!(b.report.targets_from, from);
    check(&b);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn from_a_cmake_configure_with_file_api_targets() {
    if no_libclang() {
        return;
    }
    if std::process::Command::new("cmake")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("SKIP: cmake가 없어 CMake configure 사례를 건너뜀");
        return;
    }
    let dir = temp("cmake");
    let config = Config::from_toml(&format!(
        "[cpp]\nbuild_dir = {}\n",
        toml_string(&dir.join("build").display().to_string())
    ))
    .expect("config");
    let b = build(&config, None);
    assert_eq!(b.report.targets_from, "cmake");
    assert!(b.report.cmake_build_dir.is_some());
    check(&b);
    // excluded paths leave their functions out
    let config = Config::from_toml(&format!(
        "[cpp]\nbuild_dir = {}\nexclude = [\"tool/\"]\n",
        toml_string(&dir.join("build").display().to_string())
    ))
    .expect("config");
    let b = build(&config, None);
    assert!(b.atlas.base.functions.iter().all(|f| f.krate != "tool"));
    assert_eq!(b.report.skipped_units, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

fn toml_string(s: &str) -> String {
    serde_json::to_string(s).expect("string")
}
