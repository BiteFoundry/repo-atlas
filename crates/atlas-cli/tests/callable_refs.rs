//! Black-box public CLI acceptance tests for Plan §1 (RCA 1, 8):
//! Rust callable reference execution evidence, dormant vs activated closures, `Iterator::any`,
//! `std::thread::spawn`, direct/indirect/callback self-recursion, self-address negative control,
//! `repo-atlas build -> validate -> pack`, and TUI recursive tree expansion termination.

use atlas_model::Atlas;
use atlas_tui::App;
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

struct WorkDir(PathBuf);

impl WorkDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("callable-refs-{}-{id}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn child(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn find_rust_analyzer() -> Option<String> {
    if Command::new("rustup")
        .args(["run", "1.99.1", "rust-analyzer", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rustup run 1.99.1 rust-analyzer".into());
    }
    if Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rust-analyzer".into());
    }
    None
}

fn run_atlas<S: AsRef<OsStr>>(args: &[S], target_dir: &PathBuf) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.args(args);
    cmd.env("CARGO_TARGET_DIR", target_dir);
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    cmd.env_remove("RUSTC_BOOTSTRAP");
    cmd.output().unwrap()
}

fn write_project(dir: &Path, main_rs: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"callable_case\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.rs"), main_rs).unwrap();
}

fn edges_of(v: &Value, from: &str, to: &str) -> Vec<(String, Option<String>)> {
    v["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from && e["to"] == to)
        .map(|e| {
            (
                e["kind"].as_str().unwrap().to_string(),
                e["cond"].as_str().map(str::to_string),
            )
        })
        .collect()
}

fn write_dep_crate(dir: &Path, name: &str, lib_rs: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
}

fn edge_details(v: &Value, from: &str, to: &str) -> Vec<(String, Option<String>, Option<String>)> {
    v["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from && e["to"] == to)
        .map(|e| {
            (
                e["kind"].as_str().unwrap().to_string(),
                e["conf"].as_str().map(str::to_string),
                e["via"].as_str().map(str::to_string),
            )
        })
        .collect()
}

fn assert_inferred_mir_call(v: &Value, from: &str, to: &str) {
    assert_eq!(
        edge_details(
            v,
            &format!("callable_case::{from}"),
            &format!("callable_case::{to}"),
        ),
        vec![(
            "call".into(),
            Some("inferred".into()),
            Some("MIR call".into())
        )],
        "{from} -> {to}"
    );
}

fn build_callable_fixture(tag: &str, source: &str) -> Value {
    let ra =
        find_rust_analyzer().expect("rust-analyzer must be available for callable_refs CLI test");
    let tmp = WorkDir::new(tag);
    let ws = tmp.child("ws");
    let target = tmp.child("target");
    let out_json = tmp.child("atlas.json");
    write_project(&ws, source);
    let out = run_atlas(
        &[
            "build",
            ws.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            out_json.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        out.status.success(),
        "build {tag} failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    serde_json::from_str(&std::fs::read_to_string(out_json).unwrap()).unwrap()
}

#[path = "callable_refs/callbacks.rs"]
mod callbacks;
#[path = "callable_refs/execution.rs"]
mod execution;
#[path = "callable_refs/operators.rs"]
mod operators;
#[path = "callable_refs/tables.rs"]
mod tables;
