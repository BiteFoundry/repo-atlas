//! Black-box public CLI acceptance tests for Rust call-site condition aggregation.
//!
//! Runs `cargo test` on `fixtures/condition-merge` and verifies `repo-atlas build`,
//! `repo-atlas validate`, and `repo-atlas pack` against every condition folding case:
//! single, repeated identical, differing (both orders), mixed conditional/unconditional,
//! unconditional, multi-arm match, single clipped, differing clipped (both orders),
//! clipped `if`/`else`, clipped `else` only, repeated identical clipped, and differing
//! long-scrutinee matches.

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
            .join(format!("condition-merge-{}-{id}-{tag}", std::process::id()));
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/condition-merge")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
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

fn run_atlas<S: AsRef<OsStr>>(args: &[S]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.args(args);
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    cmd.env_remove("RUSTC_BOOTSTRAP");
    cmd.output().unwrap()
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

#[test]
fn condition_merge_fixture_runtime_and_public_cli() {
    let work = WorkDir::new("cli");
    let ws = work.child("ws");
    copy_dir_recursive(&fixture_dir(), &ws);

    // 1. Verify runtime behavior of the fixture itself
    let mut ct = cargo_cmd();
    ct.args(["test", "--quiet"])
        .current_dir(&ws)
        .env("CARGO_TARGET_DIR", work.child("cargo-target"));
    let out = ct.output().unwrap();
    assert!(
        out.status.success(),
        "fixture cargo test failed:\nstdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );

    let Some(ra) = find_rust_analyzer() else {
        eprintln!("skipping CLI index check: rust-analyzer not found");
        return;
    };

    // 2. Initialize a git commit so build populates base.commit cleanly
    for args in [
        &["init", "--quiet"][..],
        &["add", "-A"][..],
        &["commit", "--quiet", "-m", "fixture init"][..],
    ] {
        let g = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(args)
            .current_dir(&ws)
            .output()
            .unwrap();
        assert!(g.status.success(), "git {args:?}:\n{}", text(&g.stderr));
    }

    let atlas_path = work.child("atlas.json");
    let report_path = work.child("report.json");
    let html_path = work.child("atlas.html");

    let build = run_atlas(&[
        "build",
        ws.to_str().unwrap(),
        "--rust-analyzer",
        &ra,
        "--out",
        atlas_path.to_str().unwrap(),
        "--report",
        report_path.to_str().unwrap(),
    ]);
    assert_eq!(
        build.status.code(),
        Some(0),
        "repo-atlas build failed:\nstdout:\n{}\nstderr:\n{}",
        text(&build.stdout),
        text(&build.stderr)
    );

    let validate = run_atlas(&["validate", atlas_path.to_str().unwrap()]);
    assert_eq!(
        validate.status.code(),
        Some(0),
        "repo-atlas validate failed:\nstdout:\n{}\nstderr:\n{}",
        text(&validate.stdout),
        text(&validate.stderr)
    );

    let pack = run_atlas(&[
        "pack",
        atlas_path.to_str().unwrap(),
        "--out",
        html_path.to_str().unwrap(),
    ]);
    assert_eq!(
        pack.status.code(),
        Some(0),
        "repo-atlas pack failed:\nstdout:\n{}\nstderr:\n{}",
        text(&pack.stdout),
        text(&pack.stderr)
    );
    assert!(std::fs::metadata(&html_path).unwrap().len() > 0);

    let atlas: Value =
        serde_json::from_str(&std::fs::read_to_string(&atlas_path).unwrap()).unwrap();
    let edges = atlas["base"]["edges"].as_array().unwrap();
    let edge_to_sink = |caller: &str| -> &Value {
        let from = format!("condition_merge::{caller}");
        let matches: Vec<&Value> = edges
            .iter()
            .filter(|e| {
                e["from"].as_str() == Some(from.as_str())
                    && e["to"].as_str() == Some("condition_merge::sink")
            })
            .collect();
        assert_eq!(matches.len(), 1, "expected 1 edge from {from}: {matches:?}");
        matches[0]
    };

    let clipped = "[shared_long_condition_prefix_exceeding_sixty_characters_0…]";
    let clipped_else = "[shared_long_condition_prefix_exceeding_sixty_character… 아님]";
    let expected: &[(&str, Option<&str>)] = &[
        ("shared_outer", Some("[outer]")),
        ("nested_else", Some("[outer] && [inner 아님]")),
        ("nested_match", Some("[outer] && [val = Some(n) if n > 0]")),
        ("single_cond", Some("[flag]")),
        ("repeated_same_cond", Some("[flag]")),
        ("left_first", None),
        ("right_first", None),
        ("cond_then_uncond", None),
        ("uncond_then_cond", None),
        ("all_uncond", None),
        ("match_two_arms", None),
        ("single_clipped", Some(clipped)),
        ("different_clipped_left_first", None),
        ("different_clipped_right_first", None),
        ("clipped_if_else", None),
        ("clipped_else", Some(clipped_else)),
        ("same_clipped_twice", Some(clipped)),
        ("different_long_scrutinee_matches", None),
    ];

    for &(caller, want_cond) in expected {
        let e = edge_to_sink(caller);
        assert_eq!(e["kind"].as_str(), Some("call"), "kind for {caller}: {e}");
        assert_eq!(
            e.get("cond").and_then(Value::as_str),
            want_cond,
            "cond for {caller}: {e}"
        );
        assert!(e.get("via").is_none(), "via for {caller}: {e}");
        assert!(e.get("conf").is_none(), "conf for {caller}: {e}");
        assert!(e.get("ctx").is_none(), "ctx for {caller}: {e}");
    }

    for caller in ["call_spawn", "spawn_call"] {
        let from = format!("condition_merge::{caller}");
        let mut actual: Vec<_> = edges
            .iter()
            .filter(|e| e["from"] == from && e["to"] == "condition_merge::sink")
            .map(|e| (e["kind"].as_str().unwrap(), e["cond"].as_str().unwrap()))
            .collect();
        actual.sort_unstable();
        assert_eq!(actual, [("call", "[direct]"), ("spawn", "[thread]")]);
    }

    // The same generic function receives a different concrete type on each edge.
    for (kind, receiver) in [("call", "First"), ("spawn", "Second")] {
        let incoming = edges
            .iter()
            .find(|e| {
                e["from"] == "condition_merge::main"
                    && e["to"] == "condition_merge::route"
                    && e["kind"] == kind
            })
            .unwrap();
        let dest = format!("condition_merge::<{receiver} as Handler>::handle");
        let outgoing = edges
            .iter()
            .find(|e| e["from"] == "condition_merge::route" && e["to"] == dest)
            .unwrap();
        let ctx = incoming["ctx"][0]["to"].as_str().unwrap();
        assert_eq!(incoming["ctx"].as_array().unwrap().len(), 1);
        assert_eq!(outgoing["ctx"], serde_json::json!([{ "from": ctx }]));
    }
}
