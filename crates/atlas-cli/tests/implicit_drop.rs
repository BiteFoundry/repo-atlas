//! Black-box CLI acceptance tests for Rust implicit `Drop::drop` extraction.
//!
//! Covers runtime drop counter controls in `fixtures/implicit-drop`, positive/negative Drop edges,
//! deduplication, same-name/local-shadow disambiguation, default vs `--features guard-lib/alt_drop`,
//! `panic=unwind` vs `panic=abort`, `--scip` only (`unavailable`), partial MIR failure (`partial`),
//! and history `--commits` vs `--append` parity with stale `.mir` isolation.

use pretty_assertions::assert_eq;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

/// Per-process, per-call unique temporary directory that cleans up on drop.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("implicit-drop-{}-{id}-{tag}", std::process::id()));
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

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/implicit-drop")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn read_json(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn cargo_cmd() -> Command {
    if Command::new("rustup")
        .args(["run", "1.99.1", "cargo", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let mut c = Command::new("rustup");
        c.args(["run", "1.99.1", "cargo"]);
        c
    } else {
        Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
    }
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

fn run_atlas<S: AsRef<OsStr>>(args: &[S], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.args(args);
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    cmd.env_remove("RUSTC_BOOTSTRAP");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

/// Runs `repo-atlas build` + `repo-atlas validate`, asserting both exit 0, and returns
/// `(atlas_json, report_json, raw_atlas_bytes)`.
fn build_and_validate(
    ws: &Path,
    work: &WorkDir,
    label: &str,
    extra_args: &[&str],
    env: &[(&str, &str)],
) -> (Value, Value, Vec<u8>) {
    let out_path = work.child(&format!("{label}-atlas.json"));
    let rep_path = work.child(&format!("{label}-report.json"));
    let mut args = vec!["build".to_string(), ws.to_string_lossy().into_owned()];
    args.extend(extra_args.iter().map(|s| (*s).to_string()));
    args.extend([
        "--out".to_string(),
        out_path.to_string_lossy().into_owned(),
        "--report".to_string(),
        rep_path.to_string_lossy().into_owned(),
    ]);
    let o = run_atlas(&args, env);
    assert_eq!(
        o.status.code(),
        Some(0),
        "build ({label}) failed:\nstdout:\n{}\nstderr:\n{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let v = run_atlas(&["validate", out_path.to_str().unwrap()], &[]);
    assert_eq!(
        v.status.code(),
        Some(0),
        "validate ({label}) failed:\nstdout:\n{}\nstderr:\n{}",
        text(&v.stdout),
        text(&v.stderr)
    );
    let raw = std::fs::read(&out_path).unwrap();
    let atlas: Value = serde_json::from_slice(&raw).unwrap();
    (atlas, read_json(&rep_path), raw)
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}:\n{}", text(&o.stderr));
    text(&o.stdout).trim().to_string()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "target" || name == ".git" || name == "index.scip" {
            continue;
        }
        let (from, to) = (entry.path(), dst.join(&name));
        if from.is_dir() {
            copy_dir_recursive(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

/// Stages an isolated git copy of `fixtures/implicit-drop` inside `work`.
fn stage_fixture_git(work: &WorkDir, append_root_cargo_toml: Option<&str>) -> PathBuf {
    let dir = work.child("ws");
    copy_dir_recursive(&fixture_dir(), &dir);
    if let Some(extra) = append_root_cargo_toml {
        let manifest = dir.join("Cargo.toml");
        let mut content = std::fs::read_to_string(&manifest).unwrap();
        content.push('\n');
        content.push_str(extra);
        std::fs::write(&manifest, content).unwrap();
    }
    git_in(&dir, &["init", "--quiet"]);
    git_in(&dir, &["add", "-A"]);
    git_in(&dir, &["commit", "--quiet", "-m", "fixture init"]);
    dir
}

fn assert_mir_report(report: &Value, status: &str, expected: usize, collected: usize) {
    let mir = &report["implicitDropMir"];
    assert_eq!(mir["status"], status, "implicitDropMir: {mir}");
    assert_eq!(mir["targetsExpected"], expected, "implicitDropMir: {mir}");
    assert_eq!(mir["targetsCollected"], collected, "implicitDropMir: {mir}");
    if collected > 0 {
        assert!(
            mir["totalBytes"].as_u64().is_some_and(|b| b > 0),
            "expected totalBytes > 0: {mir}"
        );
    } else {
        assert_eq!(mir["totalBytes"], 0, "implicitDropMir: {mir}");
    }
}

fn implicit_drop_edges(atlas: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for e in atlas["base"]["edges"].as_array().unwrap() {
        if e.get("via").and_then(Value::as_str) == Some("implicit Drop") {
            assert_eq!(e["kind"], "call", "implicit Drop edge kind: {e}");
            assert_eq!(e["conf"], "inferred", "implicit Drop edge conf: {e}");
            out.push((
                e["from"].as_str().unwrap().to_string(),
                e["to"].as_str().unwrap().to_string(),
            ));
        }
    }
    out
}

fn edges_to_any_drop(atlas: &Value) -> Vec<(String, String)> {
    let drop_ids: BTreeSet<&str> = atlas["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f.get("libTrait").and_then(Value::as_str) == Some("core::ops::drop::Drop"))
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    atlas["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| drop_ids.contains(e["to"].as_str().unwrap()))
        .map(|e| {
            (
                e["from"].as_str().unwrap().to_string(),
                e["to"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn fn_map(atlas: &Value) -> BTreeMap<String, &Value> {
    atlas["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["id"].as_str().unwrap().to_string(), f))
        .collect()
}

fn direct_edges_from(atlas: &Value, from: &str) -> Vec<String> {
    atlas["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from)
        .map(|e| e["to"].as_str().unwrap().to_string())
        .collect()
}

fn pairs(v: &Value) -> Vec<(String, String)> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let a = r.as_array().unwrap();
            (a[0].as_str().unwrap().into(), a[1].as_str().unwrap().into())
        })
        .collect()
}

fn assert_drop_expectations(
    atlas: &Value,
    required: &[(String, String)],
    forbidden_callers: &[String],
    forbidden_pairs: &[(String, String)],
) {
    let drops = implicit_drop_edges(atlas);
    for (from, to) in required {
        let count = drops.iter().filter(|(f, t)| f == from && t == to).count();
        assert_eq!(
            count, 1,
            "expected exactly 1 implicit Drop edge ({from} -> {to}), got {count}; all: {drops:#?}"
        );
    }
    let any_drop = edges_to_any_drop(atlas);
    for caller in forbidden_callers {
        let bad: Vec<_> = any_drop.iter().filter(|(f, _)| f == caller).collect();
        assert!(
            bad.is_empty(),
            "negative caller {caller} must have 0 Drop edges, got {bad:?}"
        );
    }
    for (from, to) in forbidden_pairs {
        assert!(
            !any_drop.iter().any(|(f, t)| f == from && t == to),
            "forbidden Drop link ({from} -> {to}) appeared; all: {any_drop:#?}"
        );
    }
}

#[path = "implicit_drop/dyn_calls.rs"]
mod dyn_calls;
#[path = "implicit_drop/history.rs"]
mod history;
#[path = "implicit_drop/mir.rs"]
mod mir;
#[path = "implicit_drop/traits.rs"]
mod traits;
