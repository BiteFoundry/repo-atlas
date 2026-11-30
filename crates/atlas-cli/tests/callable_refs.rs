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
    cmd.env("CARGO_NET_OFFLINE", "true");
    cmd.env("CARGO_TARGET_DIR", target_dir);
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    cmd.env_remove("RUSTC_BOOTSTRAP");
    cmd.output().unwrap()
}

const DORMANT_SRC: &str = r#"use std::hint::black_box;
use std::thread;

struct Node {
    hit: bool,
    children: Vec<Node>,
}

fn invoked() { println!("invoked"); }
fn merely_named() { println!("merely-named"); }
fn dormant_body() { println!("dormant-body"); }
fn spawned_worker() { println!("spawned-worker"); }
fn pointer_address_only() { let _ = black_box(merely_named as fn()); }
fn run_pointer() { let f: fn() = black_box(invoked); f(); }
fn closure_only_built() { let c = || dormant_body(); let _ = black_box(c); }
fn spawn_worker() { let _ = thread::spawn(spawned_worker).join(); }
fn loopback(n: u32) { if n > 0 { loopback(n - 1); } }
fn indirect_loop(n: u32) { if n > 0 { let f: fn(u32) = indirect_loop; f(n - 1); } }
fn check_tree(node: &Node) -> bool { node.hit || node.children.iter().any(check_tree) }
fn merely_save_self() { let _ = black_box(merely_save_self as fn()); }

fn main() {
    pointer_address_only();
    run_pointer();
    closure_only_built();
    spawn_worker();
    loopback(1);
    indirect_loop(1);
    let _ = check_tree(&Node { hit: false, children: vec![] });
    merely_save_self();
}
"#;

const ACTIVATED_SRC: &str = r#"use std::hint::black_box;
use std::thread;

struct Node {
    hit: bool,
    children: Vec<Node>,
}

fn invoked() { println!("invoked"); }
fn merely_named() { println!("merely-named"); }
fn dormant_body() { println!("dormant-body"); }
fn spawned_worker() { println!("spawned-worker"); }
fn pointer_address_only() { black_box(merely_named as fn())(); }
fn run_pointer() { let f: fn() = black_box(invoked); f(); }
fn closure_only_built() { let c = || dormant_body(); black_box(c)(); }
fn spawn_worker() { let _ = thread::spawn(spawned_worker).join(); }
fn loopback(n: u32) { if n > 0 { loopback(n - 1); } }
fn indirect_loop(n: u32) { if n > 0 { let f: fn(u32) = indirect_loop; f(n - 1); } }
fn check_tree(node: &Node) -> bool { node.hit || node.children.iter().any(check_tree) }
fn merely_save_self() { let _ = black_box(merely_save_self as fn()); }

fn main() {
    pointer_address_only();
    run_pointer();
    closure_only_built();
    spawn_worker();
    loopback(1);
    indirect_loop(1);
    let _ = check_tree(&Node { hit: false, children: vec![] });
    merely_save_self();
}
"#;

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

#[test]
fn cli_build_validate_pack_and_tui_self_recursion_navigation() {
    let Some(ra) = find_rust_analyzer() else {
        panic!("rust-analyzer must be available for callable_refs CLI test");
    };

    let tmp = WorkDir::new("e2e");
    let ws = tmp.child("ws");
    let target = tmp.child("target");

    // 1. Dormant controls + self-recursion
    write_project(&ws, DORMANT_SRC);
    let dormant_json = tmp.child("dormant.json");
    let out = run_atlas(
        &[
            "build",
            ws.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            dormant_json.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        out.status.success(),
        "build dormant failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let val = run_atlas(&["validate", dormant_json.to_str().unwrap()], &target);
    assert!(
        val.status.success(),
        "validate dormant failed:\n{}\n{}",
        text(&val.stdout),
        text(&val.stderr)
    );
    let packed = tmp.child("dormant.html");
    let pack = run_atlas(
        &[
            "pack",
            dormant_json.to_str().unwrap(),
            "--out",
            packed.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        pack.status.success(),
        "pack dormant failed:\n{}\n{}",
        text(&pack.stdout),
        text(&pack.stderr)
    );
    assert!(packed.exists());

    let dormant_text = std::fs::read_to_string(&dormant_json).unwrap();
    let dormant: Value = serde_json::from_str(&dormant_text).unwrap();
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::pointer_address_only",
            "callable_case::merely_named"
        ),
        vec![]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::closure_only_built",
            "callable_case::dormant_body"
        ),
        vec![]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::merely_save_self",
            "callable_case::merely_save_self"
        ),
        vec![]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::run_pointer",
            "callable_case::invoked"
        ),
        vec![("call".into(), None)]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::spawn_worker",
            "callable_case::spawned_worker"
        ),
        vec![("spawn".into(), None)]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::loopback",
            "callable_case::loopback"
        ),
        vec![("call".into(), Some("[n > 0]".into()))]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::indirect_loop",
            "callable_case::indirect_loop"
        ),
        vec![("call".into(), Some("[n > 0]".into()))]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::check_tree",
            "callable_case::check_tree"
        ),
        vec![("call".into(), None)]
    );

    // Verify TUI tree shows self-recursion rows marked `cyc` and terminates cleanly,
    // even if someone attempts to force-open the cycle child row.
    let atlas = Atlas::from_json(&dormant_text).unwrap();
    let mut app = App::new(&atlas).unwrap();
    assert!(!app.rows_cut);
    let mut cyc_keys: Vec<Vec<u32>> = Vec::new();
    for rec in [
        "callable_case::loopback",
        "callable_case::indirect_loop",
        "callable_case::check_tree",
    ] {
        let rows: Vec<_> = app.rows.iter().filter(|r| r.id == rec).collect();
        assert_eq!(
            rows.len(),
            2,
            "expected parent and cycle-terminated self-child row for {rec}, got {rows:?}"
        );
        assert!(!rows[0].cyc && rows[0].open && rows[0].can_open);
        assert!(rows[1].cyc && !rows[1].open && !rows[1].can_open);
        cyc_keys.push(rows[1].key.clone());
    }
    for k in cyc_keys {
        app.open.insert(k, true);
    }
    app.rebuild();
    assert!(!app.rows_cut);
    for rec in [
        "callable_case::loopback",
        "callable_case::indirect_loop",
        "callable_case::check_tree",
    ] {
        let rows: Vec<_> = app.rows.iter().filter(|r| r.id == rec).collect();
        assert_eq!(rows.len(), 2);
        assert!(rows[1].cyc && !rows[1].can_open);
    }

    // 2. Activated controls: executing pointer & closure turns both into 1 edge each.
    write_project(&ws, ACTIVATED_SRC);
    let activated_json = tmp.child("activated.json");
    let out = run_atlas(
        &[
            "build",
            ws.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            activated_json.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        out.status.success(),
        "build activated failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let activated: Value =
        serde_json::from_str(&std::fs::read_to_string(&activated_json).unwrap()).unwrap();
    assert_eq!(
        edges_of(
            &activated,
            "callable_case::pointer_address_only",
            "callable_case::merely_named"
        ),
        vec![("call".into(), None)]
    );
    assert_eq!(
        edges_of(
            &activated,
            "callable_case::closure_only_built",
            "callable_case::dormant_body"
        ),
        vec![("call".into(), None)]
    );
    assert_eq!(
        edges_of(
            &activated,
            "callable_case::merely_save_self",
            "callable_case::merely_save_self"
        ),
        vec![]
    );
}
