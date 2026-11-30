//! Black-box CLI acceptance and runtime tests for cross-crate `current_exe()` command-factory
//! worker spawning (`fixtures/worker-factory`).
//!
//! Covers:
//! - Runtime `--jobs 1` (0 child worker processes) vs `--jobs 2` (2 child worker processes).
//! - Positive cross-crate `Plan { worker: Some(&worker) }` -> `execute` -> `dispatch_units` ->
//!   `spawn_unit` -> `handle_worker` inferred `spawn` edge (no shortcut from `run_batch`).
//! - Adversarial negative controls: `differentProgram`, `factoryNotPassed`, `commandOnlyBuilt`,
//!   `disjointHelperCalls`, `unknownLeadingArg`, `reboundExe`, and in-fixture `neg_*` functions.

use pretty_assertions::assert_eq;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, VecDeque};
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
            .join(format!("worker-factory-{}-{id}-{tag}", std::process::id()));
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/worker-factory")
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

fn run_atlas<S: AsRef<OsStr>>(args: &[S], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.args(args);
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    cmd.env_remove("RUSTC_BOOTSTRAP");
    cmd.env("CARGO_NET_OFFLINE", "true");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "target" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(name);
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

fn build_and_validate(ws: &Path, work: &WorkDir, label: &str, ra: &str) -> Value {
    let out_path = work.child(&format!("{label}.json"));
    let target_dir = work.child("target-build");
    let args = [
        "build",
        ws.to_str().unwrap(),
        "--rust-analyzer",
        ra,
        "--out",
        out_path.to_str().unwrap(),
    ];
    let o = run_atlas(&args, &[("CARGO_TARGET_DIR", target_dir.to_str().unwrap())]);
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
    serde_json::from_slice(&std::fs::read(&out_path).unwrap()).unwrap()
}

fn spawn_edges_to(atlas: &Value, target: &str) -> Vec<(String, String, Option<String>)> {
    atlas["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "spawn" && e["to"] == target)
        .map(|e| {
            (
                e["from"].as_str().unwrap().to_string(),
                e["conf"].as_str().unwrap_or("").to_string(),
                e["via"].as_str().map(String::from),
            )
        })
        .collect()
}

fn reachable_from(atlas: &Value, root: &str) -> BTreeSet<String> {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in atlas["base"]["edges"].as_array().unwrap() {
        adj.entry(e["from"].as_str().unwrap())
            .or_default()
            .push(e["to"].as_str().unwrap());
    }
    let mut seen = BTreeSet::from([root.to_string()]);
    let mut q = VecDeque::from([root]);
    while let Some(u) = q.pop_front() {
        if let Some(nexts) = adj.get(u) {
            for &v in nexts {
                if seen.insert(v.to_string()) {
                    q.push_back(v);
                }
            }
        }
    }
    seen
}

/// Runtime control: `--jobs 1` processes both items in-process (0 child worker processes), while
/// `--jobs 2` spawns 2 distinct child `batch-worker` processes.
#[test]
fn runtime_jobs_1_vs_2_child_process_counts() {
    let work = WorkDir::new("runtime");
    let target = work.child("target");
    let build = cargo_cmd()
        .args([
            "build",
            "--offline",
            "--manifest-path",
            fixture_dir().join("Cargo.toml").to_str().unwrap(),
            "--bin",
            "batch-tool",
        ])
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "fixture build failed:\n{}",
        text(&build.stderr)
    );
    let bin = target
        .join("debug")
        .join(format!("batch-tool{}", std::env::consts::EXE_SUFFIX));

    // --jobs 1: 0 child workers spawned
    let log1 = work.child("jobs1.pids");
    let out1 = Command::new(&bin)
        .args(["run", "--jobs", "1"])
        .env("BATCH_TOOL_WORKER_LOG", &log1)
        .output()
        .unwrap();
    assert!(out1.status.success(), "{}", text(&out1.stderr));
    assert_eq!(text(&out1.stdout).trim(), "ok:alpha,ok:beta");
    assert!(
        !log1.exists(),
        "--jobs 1 should not spawn any child worker processes"
    );

    // --jobs 2: 2 distinct child worker processes spawned
    let log2 = work.child("jobs2.pids");
    let out2 = Command::new(&bin)
        .args(["run", "--jobs", "2"])
        .env("BATCH_TOOL_WORKER_LOG", &log2)
        .output()
        .unwrap();
    assert!(out2.status.success(), "{}", text(&out2.stderr));
    assert_eq!(text(&out2.stdout).trim(), "ok:alpha,ok:beta");
    let pids: BTreeSet<String> = std::fs::read_to_string(&log2)
        .unwrap()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(
        pids.len(),
        2,
        "--jobs 2 should spawn 2 distinct child workers, got {pids:?}"
    );

    // negative controls binary path runs cleanly
    let chk = Command::new(&bin).arg("check").output().unwrap();
    assert!(chk.status.success(), "{}", text(&chk.stderr));
}

/// Black-box CLI extraction on `fixtures/worker-factory` and mutated negative controls:
/// original emits the single inferred `spawn` edge `worker_core::spawn_unit ->
/// worker_core::handle_worker` (connecting `batch-tool run` to `handle_worker` without any
/// shortcut from `run_batch`), while every negative control produces 0 spawn edges to
/// `handle_worker`.
#[test]
fn cross_crate_worker_factory_positive_and_negative_controls() {
    let Some(ra) = find_rust_analyzer() else {
        eprintln!("skipping: rust-analyzer not found");
        return;
    };
    let work = WorkDir::new("controls");

    // 1. Original fixture: exactly one inferred spawn edge at actual spawn site.
    let orig_ws = work.child("original");
    copy_dir_recursive(&fixture_dir(), &orig_ws);
    let orig = build_and_validate(&orig_ws, &work, "original", &ra);
    assert_eq!(
        spawn_edges_to(&orig, "worker_core::handle_worker"),
        vec![(
            "worker_core::spawn_unit".to_string(),
            "inferred".to_string(),
            Some("CLI batch-tool batch-worker ⇢".to_string()),
        )]
    );
    let reached = reachable_from(&orig, "tool_cli::run_batch");
    assert!(reached.contains("worker_core::spawn_unit"));
    assert!(reached.contains("worker_core::handle_worker"));
    assert!(
        !orig["base"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["from"] == "tool_cli::run_batch" && e["to"] == "worker_core::handle_worker"),
        "must not add indiscriminate run_batch -> handle_worker shortcut"
    );

    // 1b. Identity-return positive controls: passing `&plan` through a call-site-specific
    // identity helper (single-arg and chained multi-arg) preserves the exact inferred spawn edge.
    for label in ["identityPlanHelper", "secondArgIdentityHelper"] {
        let case_ws = work.child(label);
        copy_dir_recursive(&fixture_dir(), &case_ws);
        let cli_path = case_ws.join("crates/tool-cli/src/main.rs");
        let code = std::fs::read_to_string(&cli_path).unwrap();
        let start = code.find("fn run_batch(").unwrap();
        let end = code[start..].find("\n}").unwrap() + start + 2;
        let before = &code[start..end];
        let mut after = before.to_string();
        match label {
            "identityPlanHelper" => {
                after = after.replace(
                    "let out = worker_core::execute(&plan,",
                    "let out = worker_core::execute(identity_plan(&plan),",
                );
                after.push_str(
                    "\nfn identity_plan<'a>(p: &'a worker_core::Plan<'a>) -> &'a worker_core::Plan<'a> { p }\n",
                );
            }
            "secondArgIdentityHelper" => {
                after = after.replace(
                    "let out = worker_core::execute(&plan,",
                    "let out = worker_core::execute(select_plan(\"active\", &plan),",
                );
                after.push_str(
                    "\nfn identity_plan<'a>(p: &'a worker_core::Plan<'a>) -> &'a worker_core::Plan<'a> { p }\nfn select_plan<'a>(_label: &str, p: &'a worker_core::Plan<'a>) -> &'a worker_core::Plan<'a> { identity_plan(p) }\n",
                );
            }
            _ => unreachable!(),
        }
        assert_ne!(before, after.as_str(), "mutation for {label} had no effect");
        let updated = format!("{}{}{}", &code[..start], after, &code[end..]);
        std::fs::write(&cli_path, updated).unwrap();
        let atlas = build_and_validate(&case_ws, &work, label, &ra);
        assert_eq!(
            spawn_edges_to(&atlas, "worker_core::handle_worker"),
            vec![(
                "worker_core::spawn_unit".to_string(),
                "inferred".to_string(),
                Some("CLI batch-tool batch-worker ⇢".to_string()),
            )],
            "positive control {label} must emit 1 spawn edge to handle_worker"
        );
        let reached = reachable_from(&atlas, "tool_cli::run_batch");
        assert!(reached.contains("worker_core::spawn_unit"));
        assert!(reached.contains("worker_core::handle_worker"));
    }

    // 2. Adversarial negative controls: every single variant must emit 0 spawn edges to handle_worker.
    let cases = [
        "differentProgram",
        "factoryNotPassed",
        "commandOnlyBuilt",
        "disjointHelperCalls",
        "wrongArgIdentityHelper",
        "mutatedRefIdentityHelper",
        "branchingReturnHelper",
        "unknownLeadingArg",
        "mutatedPath",
        "literalMethod",
        "reboundExe",
        "lookalikePassthrough",
    ];
    for label in cases {
        let case_ws = work.child(label);
        copy_dir_recursive(&fixture_dir(), &case_ws);
        let cli_path = case_ws.join("crates/tool-cli/src/main.rs");
        let code = std::fs::read_to_string(&cli_path).unwrap();
        let start = code.find("fn run_batch(").unwrap();
        let end = code[start..].find("\n}").unwrap() + start + 2;
        let before = &code[start..end];
        let mut after = before.to_string();
        match label {
            "differentProgram" => {
                after = after.replace(
                    "ProcessCommand::new(&exe)",
                    "ProcessCommand::new(\"unrelated-program\")",
                );
            }
            "factoryNotPassed" => {
                after = after.replace("worker: Some(&worker)", "worker: None");
            }
            "unknownLeadingArg" => {
                after = after.replace(
                    "c.arg(\"batch-worker\");",
                    "let _setup = c.arg(\"some-other-subcommand\"); c.arg(\"batch-worker\");",
                );
            }
            "disjointHelperCalls" => {
                after = after.replace(
                    "let out = worker_core::execute(&plan,",
                    "let _unused = pass_plan(&plan); let other = || ProcessCommand::new(\"unrelated-program\"); let active = worker_core::Plan { jobs, worker: Some(&other) }; let out = worker_core::execute(pass_plan(&active),",
                );
                after.push_str(
                    "\nfn pass_plan<'a>(p: &'a worker_core::Plan<'a>) -> &'a worker_core::Plan<'a> { p }\n",
                );
            }
            "wrongArgIdentityHelper" => {
                after = after.replace(
                    "let out = worker_core::execute(&plan,",
                    "let other = || ProcessCommand::new(\"unrelated-program\"); let active = worker_core::Plan { jobs, worker: Some(&other) }; let out = worker_core::execute(pick_second(&plan, &active),",
                );
                after.push_str(
                    "\nfn pick_second<'a>(_first: &'a worker_core::Plan<'a>, second: &'a worker_core::Plan<'a>) -> &'a worker_core::Plan<'a> { second }\n",
                );
            }
            "mutatedRefIdentityHelper" => {
                after = after
                    .replace(
                        "let plan = worker_core::Plan",
                        "let mut plan = worker_core::Plan",
                    )
                    .replace(
                        "let out = worker_core::execute(&plan,",
                        "let out = worker_core::execute(clear_worker(&mut plan),",
                    );
                after.push_str(
                    "\nfn clear_worker<'a>(p: &'a mut worker_core::Plan<'a>) -> &'a mut worker_core::Plan<'a> { p.worker = None; p }\n",
                );
            }
            "branchingReturnHelper" => {
                after = after.replace(
                    "let out = worker_core::execute(&plan,",
                    "let other = || ProcessCommand::new(\"unrelated-program\"); let active = worker_core::Plan { jobs, worker: Some(&other) }; let out = worker_core::execute(maybe_plan(&plan, &active, false),",
                );
                after.push_str(
                    "\nfn maybe_plan<'a>(p: &'a worker_core::Plan<'a>, other: &'a worker_core::Plan<'a>, flag: bool) -> &'a worker_core::Plan<'a> { if flag { return p; } other }\n",
                );
            }
            "mutatedPath" => {
                after = after.replace(
                    "let exe = std::env::current_exe()?;",
                    "let mut exe = std::env::current_exe()?; exe.set_file_name(\"other-program\");",
                );
            }
            "literalMethod" => {
                let full = code.replace(
                    "arg(\"no-such-cmd\")",
                    "arg(\"batch-worker\".replace(\"batch-worker\", \"other\"))",
                );
                assert_ne!(code, full, "mutation for literalMethod had no effect");
                std::fs::write(&cli_path, full).unwrap();
            }
            "reboundExe" => {
                after = after.replace(
                    "let exe = std::env::current_exe()?;",
                    "let mut exe = std::env::current_exe()?; exe = std::path::PathBuf::from(\"unrelated-program\");",
                );
            }
            "lookalikePassthrough" => {
                after = after.replace(
                    "let exe = std::env::current_exe()?;",
                    "let exe = FakeCtx(std::env::current_exe()?).context(\"x\");",
                );
                after.push_str(
                    "\nstruct FakeCtx(std::path::PathBuf);\nimpl FakeCtx { fn context(self, _: &str) -> std::path::PathBuf { std::path::PathBuf::from(\"unrelated-program\") } }\n",
                );
            }
            "commandOnlyBuilt" => {
                let lib_path = case_ws.join("crates/worker-core/src/lib.rs");
                let t = std::fs::read_to_string(&lib_path).unwrap();
                let a = t.find("fn spawn_unit(").unwrap();
                let c = t[a..].find('{').unwrap() + a;
                let b = t[c..].find("\n}").unwrap() + c;
                let updated = format!(
                    "{}{{ let _command = start(); Ok(String::new()) {}",
                    &t[..c],
                    &t[b..]
                );
                std::fs::write(&lib_path, updated).unwrap();
            }
            _ => unreachable!(),
        }
        if !matches!(label, "commandOnlyBuilt" | "literalMethod") {
            assert_ne!(before, after.as_str(), "mutation for {label} had no effect");
            let updated = format!("{}{}{}", &code[..start], after, &code[end..]);
            std::fs::write(&cli_path, updated).unwrap();
        }
        let atlas = build_and_validate(&case_ws, &work, label, &ra);
        if label == "literalMethod" {
            assert_eq!(
                spawn_edges_to(&atlas, "worker_core::handle_worker"),
                vec![(
                    "worker_core::spawn_unit".to_string(),
                    "inferred".to_string(),
                    Some("CLI batch-tool batch-worker ⇢".to_string()),
                )],
                "literalMethod must not add a spawn edge from neg_unknown_subcommand"
            );
        } else {
            assert_eq!(
                spawn_edges_to(&atlas, "worker_core::handle_worker"),
                Vec::new(),
                "negative control {label} must produce 0 spawn edges to handle_worker"
            );
        }
    }
}
