//! `repo-atlas update` on a Rust workspace through the binary: `build --no-ir`, a refactor of the
//! working tree, `update --no-ir`, and the delta read back by `diff-data --delta`.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CARGO_TOML: &str = "[package]\nname = \"upd\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const MAIN_BASE: &str = r#"fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

fn total(items: &[&str]) -> u64 {
    let mut sum = 0;
    for i in items {
        sum += parse(i);
    }
    sum
}

fn main() {
    println!("{}", total(&["1", "2"]));
}
"#;
/// total's loop extracted into sum_of; the lines of parse and main stay where they were
const MAIN_HEAD: &str = r#"fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

fn total(items: &[&str]) -> u64 {
    sum_of(items)
}





fn main() {
    println!("{}", total(&["1", "2"]));
}

fn sum_of(items: &[&str]) -> u64 {
    let mut sum = 0;
    for i in items {
        sum += parse(i);
    }
    sum
}
"#;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-rust-update-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .args(args)
        .output()
        .expect("repo-atlas")
}

fn ok(o: &Output) -> String {
    let (out, err) = (
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr),
    );
    assert!(o.status.success(), "{out}{err}");
    out.into_owned()
}

fn o(s: &str) -> &std::ffi::OsStr {
    std::ffi::OsStr::new(s)
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(path, text).expect("write");
}

#[test]
fn update_writes_the_delta_of_a_rust_refactor() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    }
    let dir = tmp("refactor");
    let repo = dir.join("upd");
    write(&repo.join("Cargo.toml"), CARGO_TOML);
    write(&repo.join("src/main.rs"), MAIN_BASE);
    let (base, delta) = (dir.join("base.json"), dir.join("delta.json"));
    ok(&run(&[
        o("build"),
        repo.as_os_str(),
        o("--no-ir"),
        o("--out"),
        base.as_os_str(),
    ]));
    write(&repo.join("src/main.rs"), MAIN_HEAD);
    let said = ok(&run(&[
        o("update"),
        base.as_os_str(),
        repo.as_os_str(),
        o("--no-ir"),
        o("--out"),
        delta.as_os_str(),
    ]));
    assert!(
        said.contains("functionsChanged 2, functionsRemoved 0"),
        "{said}"
    );

    // the delta as diff-data reads it: sum_of is new, and no call was lost
    let diff = ok(&run(&[
        o("diff-data"),
        base.as_os_str(),
        o("--delta"),
        delta.as_os_str(),
        o("--expect"),
        o("refactor"),
        o("--format"),
        o("json"),
    ]));
    let diff: Value = serde_json::from_str(&diff).expect("json");
    assert_eq!(diff["refactorCheck"]["ok"], true, "{diff}");
    let added = diff["functions"]["added"].as_array().expect("added");
    assert_eq!(added.len(), 1, "{diff}");

    // the delta itself: the new sum_of and the changed total, with the edges from both
    let read = |p: &Path| std::fs::read(p).expect("read");
    let d: atlas_engine::AtlasDelta = serde_json::from_slice(&read(&delta)).expect("delta");
    let mut names: Vec<&str> = d.functions.iter().map(|f| f.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["sum_of", "total"]);
    let id = |name: &str| &d.functions.iter().find(|f| f.name == name).expect(name).id;
    assert_eq!(added[0]["id"], json!(id("sum_of")));
    let to =
        |from: &str| -> Vec<&str> { d.edges[id(from)].iter().map(|e| e.to.as_str()).collect() };
    assert_eq!(to("total"), [id("sum_of").as_str()]);
    assert_eq!(to("sum_of").len(), 1);
    let base: atlas_model::Atlas = serde_json::from_slice(&read(&base)).expect("base");
    assert!(matches!(
        atlas_engine::apply_delta(&base, &d),
        atlas_engine::DeltaApplyOutcome::Applied { .. }
    ));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn update_of_another_language_exits_2() {
    let dir = tmp("python");
    let base = dir.join("base.json");
    let data = json!({
        "schema": atlas_model::SCHEMA, "repo": {"name": "t", "lang": "python"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {"commit": {"sha": "abc"}, "edges": [],
            "functions": [{"id": "f", "crate": "app", "name": "f", "file": "a.py", "line": 1,
                           "code": "def f(): pass",
                           "hash": atlas_model::hash::body_hash("def f(): pass")}],
            "commands": [{"id": "bin:f", "group": "bin", "verb": "RUN", "label": "f", "root": "f"}]},
    });
    write(&base, &data.to_string());
    let out = run(&[
        o("update"),
        base.as_os_str(),
        dir.as_os_str(),
        o("--out"),
        dir.join("delta.json").as_os_str(),
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.contains("update는 Rust와 C/C++ 데이터만 지원합니다"),
        "{err}"
    );
    assert!(!dir.join("delta.json").exists());
    let _ = std::fs::remove_dir_all(dir);
}
