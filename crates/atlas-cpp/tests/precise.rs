//! fixtures/cpp-precise (C3-2) against its hand-written answer (expected.json): every function,
//! every edge with its kind and `conf`, the edges that must not be there and the command names.
//! Data functions are matched to the answer's keys by file and line, as scripts/cpp-compare.mjs
//! does. Built three ways: a CMake configure by repo-atlas, a `compile_commands.json` made
//! outside (targets from a configure-only run into a temporary folder) and compile commands of a
//! copy without `CMakeLists.txt` (top folder targets). Without libclang or cmake the test says so
//! and passes.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

fn fixture() -> PathBuf {
    std::fs::canonicalize(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-precise"),
    )
    .expect("fixture")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn skip() -> bool {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 C/C++ 고정 사례를 건너뜀: {e}");
        return true;
    }
    if std::process::Command::new("cmake")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("SKIP: cmake가 없어 cpp-precise 사례를 건너뜀");
        return true;
    }
    false
}

fn build(dir: &Path, cc: Option<PathBuf>, config: &Config) -> atlas_cpp::Built {
    atlas_cpp::build(&atlas_cpp::Options {
        dir: dir.to_path_buf(),
        compile_commands: cc,
        jobs: 2,
        worker: None,
        repo: Repo {
            name: "cpp-precise".into(),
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

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn answer() -> Value {
    let text = std::fs::read_to_string(fixture().join("expected.json")).expect("expected.json");
    serde_json::from_str(&text).expect("expected.json JSON")
}

/// data function id → answer key, by file and line (the answer's `start` to `line`)
fn keys(data: &Value, exp: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for f in data["base"]["functions"].as_array().expect("functions") {
        let (file, line) = (s(f, "file"), f["line"].as_u64().unwrap_or(0));
        let hit: Vec<&Value> = exp["functions"]
            .as_array()
            .expect("answer functions")
            .iter()
            .filter(|e| {
                let end = e["line"].as_u64().unwrap_or(0);
                let start = e["start"].as_u64().unwrap_or(end);
                s(e, "file") == file && (start..=end).contains(&line)
            })
            .collect();
        assert_eq!(hit.len(), 1, "{file}:{line} {}", s(f, "id"));
        out.insert(s(f, "id"), s(hit[0], "key"));
    }
    out
}

/// (from, to, kind, conf) of the data's edges in answer keys
fn edges(
    data: &Value,
    keys: &HashMap<String, String>,
) -> BTreeSet<(String, String, String, String)> {
    data["base"]["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .map(|e| {
            (
                keys[&s(e, "from")].clone(),
                keys[&s(e, "to")].clone(),
                s(e, "kind"),
                s(e, "conf"),
            )
        })
        .collect()
}

/// (label, root key) of the commands
fn commands(data: &Value, keys: &HashMap<String, String>) -> BTreeSet<(String, String)> {
    data["base"]["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .map(|c| (s(c, "label"), keys[&s(c, "root")].clone()))
        .collect()
}

fn check(b: &atlas_cpp::Built) -> Value {
    let data = serde_json::to_value(&b.atlas).expect("data");
    let report = atlas_model::validate(&data);
    assert!(report.ok(), "{:?}", report.errors);
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    let exp = answer();
    let keys = keys(&data, &exp);
    let want_fns: BTreeSet<String> = exp["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .map(|f| s(f, "key"))
        .collect();
    let got_fns: BTreeSet<String> = keys.values().cloned().collect();
    assert_eq!(got_fns, want_fns);
    let want: BTreeSet<(String, String, String, String)> = exp["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .map(|e| (s(e, "from"), s(e, "to"), s(e, "kind"), s(e, "conf")))
        .collect();
    let got = edges(&data, &keys);
    assert_eq!(got, want);
    for n in exp["notEdges"].as_array().expect("notEdges") {
        assert!(
            !got.iter().any(|e| e.0 == s(n, "from") && e.1 == s(n, "to")),
            "{} -> {}: {}",
            s(n, "from"),
            s(n, "to"),
            s(n, "why")
        );
    }
    data
}

#[test]
fn precise_matches_the_answer_through_a_cmake_configure() {
    if skip() {
        return;
    }
    let dir = temp("precise-cmake");
    let config = Config::from_toml(&format!(
        "[cpp]\nbuild_dir = {}\n",
        serde_json::to_string(&dir.join("build").display().to_string()).expect("string")
    ))
    .expect("config");
    let b = build(&fixture(), None, &config);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(b.report.targets_from, "cmake");
    let data = check(&b);
    let exp = answer();
    let keys = keys(&data, &exp);
    let want: BTreeSet<(String, String)> = exp["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .map(|c| (s(c, "path"), s(c, "root")))
        .collect();
    assert_eq!(commands(&data, &keys), want);
    // the type parameter's call and the template conversions are counted, not guessed
    let sites = &b.report.call_sites;
    assert!(sites.unresolved_type_param >= 1, "{sites:?}");
    assert!(sites.conversions >= 1, "{sites:?}");
}

#[test]
fn compile_commands_made_outside_get_cmake_target_names() {
    if skip() {
        return;
    }
    // a build folder configured without a File API query, as a user's would be
    let dir = temp("precise-outside");
    let build_dir = dir.join("build");
    let mut cmake = std::process::Command::new("cmake");
    if cfg!(windows)
        && std::process::Command::new("ninja")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    {
        cmake.args(["-G", "Ninja"]);
    }
    let out = cmake
        .arg("-S")
        .arg(fixture())
        .arg("-B")
        .arg(&build_dir)
        .arg("-DCMAKE_EXPORT_COMPILE_COMMANDS=ON")
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .output()
        .expect("cmake");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!build_dir.join(".cmake/api/v1/reply").exists());
    let b = build(
        &fixture(),
        Some(build_dir.join("compile_commands.json")),
        &Config::default(),
    );
    assert_eq!(b.report.targets_from, "cmake-configure");
    assert_eq!(b.report.targets_note, None);
    // the user's build folder is left as it was
    assert!(!build_dir.join(".cmake/api/v1/reply").exists());
    let _ = std::fs::remove_dir_all(&dir);
    let data = check(&b);
    let crates: Vec<String> = data["crates"]
        .as_array()
        .expect("crates")
        .iter()
        .map(|c| s(c, "name"))
        .collect();
    assert_eq!(crates, ["precise", "precise_core", "include"]);
    let labels: Vec<String> = data["base"]["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .map(|c| s(c, "label"))
        .collect();
    assert_eq!(
        labels,
        ["precise", "precise envs", "precise scope", "precise text"]
    );
}

#[test]
fn folder_targets_name_a_program_after_its_file() {
    if skip() {
        return;
    }
    // a copy without CMakeLists.txt: the targets are the top folders
    let dir = temp("precise-folders");
    for sub in ["include/precise", "src"] {
        std::fs::create_dir_all(dir.join(sub)).expect("dir");
        for e in std::fs::read_dir(fixture().join(sub)).expect("read") {
            let p = e.expect("entry").path();
            std::fs::copy(&p, dir.join(sub).join(p.file_name().expect("name"))).expect("copy");
        }
    }
    let include = format!("-I{}", dir.join("include").display());
    let cc: Vec<Value> = [
        "src/env.cpp",
        "src/precise.cpp",
        "src/scope.cpp",
        "src/text.cpp",
    ]
    .iter()
    .map(|f| {
        let file = dir.join(f).display().to_string();
        serde_json::json!({"directory": dir.display().to_string(), "file": file,
                "arguments": ["c++", "-std=c++17", include, "-c", file]})
    })
    .collect();
    let path = dir.join("compile_commands.json");
    std::fs::write(&path, Value::Array(cc).to_string()).expect("write");
    let b = build(&dir, Some(path), &Config::default());
    assert_eq!(b.report.targets_from, "folders");
    let data = serde_json::to_value(&b.atlas).expect("data");
    let _ = std::fs::remove_dir_all(&dir);
    // `src/precise.cpp` names the program, and the CLI paths start with the same name
    let labels: Vec<String> = data["base"]["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .map(|c| s(c, "label"))
        .collect();
    assert_eq!(
        labels,
        ["precise", "precise envs", "precise scope", "precise text"]
    );
}
