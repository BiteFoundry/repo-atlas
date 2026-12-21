//! Phase 2 against real cargo builds, linked worktrees, Git promotions and persisted batches.
use super::workspace::{Case, atlas, git};
use serde_json::{Value, json};
use std::env::{self, consts::EXE_SUFFIX};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MAIN: &str = "fn main() { println!(\"{}\", demo::double(2)); }\n";
const DOUBLE: &str = r#"include!("helper.rs");
pub fn double(x: i32) -> i32 {
    std::hint::black_box("base-double");
    helper(x) + helper(x)
}
#[test]
fn doubles() { assert_eq!(double(2), 4); }
"#;
const HELPER: &str = r#"pub fn helper(x: i32) -> i32 {
    std::hint::black_box("base-helper");
    x + 0
}
"#;

// The agent consumes one directory of replacement sources per arm and attempt. The benchmark
// sees only the compiled executable. In particular a stacked win must measure 60 -> 30.
const MOCK: &str = r##"
use std::{env, fs, hash::{DefaultHasher, Hash, Hasher}, io, path::{Path, PathBuf}};

fn build(side: &Path, out: &str) {
    let mut functions = vec![];
    for file in ["src/lib.rs", "src/helper.rs"] {
        let source = fs::read_to_string(file).unwrap();
        for (i, line) in source.lines().enumerate() {
            let Some(sig) = line.strip_prefix("pub fn ") else { continue };
            let name = sig.split_once('(').unwrap().0;
            let code = source.lines().skip(i).take_while(|l| *l != "}").collect::<Vec<_>>().join("\n") + "\n}";
            let end = i + code.lines().count();
            let mut hash = DefaultHasher::new();
            code.hash(&mut hash);
            functions.push(format!(r#"{{"id":"demo::{name}","name":"{name}","crate":"demo","file":"{file}",
                "line":{},"endLine":{end},"hash":"{:x}","code":{code:?}}}"#, i+1, hash.finish()));
        }
    }
    let template = fs::read_to_string(side.join("atlas.json")).unwrap();
    fs::write(out, template.replace("\"FUNCTIONS\"", &format!("[{}]", functions.join(",")))).unwrap();
}

// Capture the real pre-publication files while Git still has control, or at the retry barrier.
fn checkpoint(side: &Path, root: &Path) {
    let run = fs::read_to_string(root.join("runs/latest-rsi")).unwrap();
    let state = root.join("runs").join(run.split('/').next_back().unwrap());
    let saved = side.join("checkpoint");
    fs::create_dir(&saved).unwrap();
    for file in ["base.json", "base.head", "beam/batch.json", &format!("before-bin{}", env::consts::EXE_SUFFIX)] {
        fs::copy(state.join(file), saved.join(Path::new(file).file_name().unwrap())).unwrap();
    }
    fs::copy(root.join("log.jsonl"), saved.join("log.jsonl")).unwrap();
}

fn main() {
    let args: Vec<_> = env::args().collect();
    let side = PathBuf::from(env::var_os("FIXTURES").unwrap());
    let cwd = env::current_dir().unwrap();
    let leaf = cwd.file_name().unwrap().to_str().unwrap();
    let arm = leaf.rsplit('-').next().filter(|s| s.starts_with('b')).unwrap_or("main");
    let out = args.last().unwrap();
    match args[1].as_str() {
        "agent" => {
            let n = (1..).find(|n| !side.join(format!("{arm}-{n}.prompt")).exists()).unwrap();
            if arm == "b0" && n == 2 && side.join("save-retry").exists() {
                checkpoint(&side, cwd.parent().unwrap());
            }
            let step = side.join(format!("{arm}-{n}"));
            fs::write(step.with_extension("prompt"), io::read_to_string(io::stdin()).unwrap()).unwrap();
            for file in fs::read_dir(step).unwrap() {
                let file = file.unwrap();
                fs::write(Path::new("src").join(file.file_name()), fs::read(file.path()).unwrap()).unwrap();
            }
        }
        "checkpoint" => {
            if arm == "main" { checkpoint(&side, cwd.parent().unwrap()); }
        }
        "extra" => {
            let attempt = if side.join("main-2.prompt").exists() { 2 } else { 1 };
            fs::write(side.join(format!("check-{attempt}")), "").unwrap();
            if attempt == 1 { panic!("extra check rejected first edit"); }
        }
        "--runs" => {
            let bytes = fs::read(out.trim_matches(&['"', '\''][..])).unwrap();
            let bin = String::from_utf8_lossy(&bytes);
            let time = match (bin.contains("fast-double"), bin.contains("fast-helper")) {
                (true, true) if bin.contains("bad-stack") => 60,
                (true, true) => 30,
                (true, false) => 60,
                (false, true) => 80,
                _ if bin.contains("mild-double") => 80,
                _ => 100,
            };
            let data = r#"{"results":[{"measurements":[{"time_wall_clock":{"value":TIME},"memory_peak_resident":{"value":1024}}]}]}"#;
            fs::write(&args[7], data.replace("TIME", &time.to_string())).unwrap();
        }
        cmd => {
            assert!(env::current_exe().unwrap().parent().unwrap().ends_with("control-bin"));
            match cmd {
                "build" => build(&side, out),
                "ingest-profile" => {
                    let inputs: Vec<_> = args.windows(2).filter(|w| w[0] == "--input")
                        .map(|w| fs::read_to_string(&w[1]).unwrap().trim().to_string()).collect();
                    assert_eq!(inputs, ["one", "two"]);
                    fs::write(out, r#"{"schema":"repo-atlas-metrics/1","profile":{
                        "demo::double":{"selfPct":60},"demo::helper":{"selfPct":40}}}"#).unwrap();
                }
                _ => panic!("{args:?}"),
            }
        }
    }
}
"##;

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

fn setup(name: &str, width: usize, attempts: usize) -> Case {
    let mut c = Case::new(&format!("phase2-{name}"), &[]);
    for (file, code) in [("lib.rs", DOUBLE), ("helper.rs", HELPER), ("main.rs", MAIN)] {
        fs::write(c.repo.join("src").join(file), code).unwrap();
    }
    git(&c.repo, &["add", "src"]);
    git(&c.repo, &["commit", "-qm", "demo"]);
    let mut template: Value = serde_json::from_str(&atlas(0, true)).unwrap();
    template["base"]["functions"] = json!("FUNCTIONS");
    fs::write(c.side.join("atlas.json"), template.to_string()).unwrap();
    fs::write(c.side.join("mock.rs"), MOCK).unwrap();
    let tool = c.side.join(format!("phase2{EXE_SUFFIX}"));
    let mut rustc = Command::new("rustc");
    rustc
        .current_dir(&c.side)
        .args(["--edition=2024", "mock.rs", "-o"]);
    success(rustc.arg(&tool).output().unwrap());
    for name in ["repo-atlas", "hyperfine"] {
        fs::copy(&tool, c.side.join(format!("{name}{EXE_SUFFIX}"))).unwrap();
    }
    let path = env::var_os("PATH").unwrap();
    let dirs = std::iter::once(c.side.clone()).chain(env::split_paths(&path));
    c.env.push(("PATH", env::join_paths(dirs).unwrap()));
    c.env.push(("FIXTURES", c.side.clone().into()));
    let scope = if name == "macro" { "macro" } else { "micro" };
    let objective = if cfg!(windows) { "runtime" } else { "pareto" };
    let config = format!(
        r#"
version = 1
[target]
objective = "{objective}"
scope = "{scope}"
max_rounds = 1
beam_width = {width}
candidates_per_round = {width}
max_attempts = {attempts}
[build]
release_bin = "demo"
test_cmd = "cargo test --lib"
[gate]
ab_pairs = 6
[profile]
cpu_cmd = ['echo one > "{{out}}"', 'echo two > "{{out}}"']
[[workloads]]
name = "double"
cmd = '"{{bin}}"'
oracle = "stdout-equal"
"#
    );
    fs::write(c.side.join("rsi.toml"), config).unwrap();
    c
}

fn edit(c: &Case, step: &str, file: &str, code: &str) {
    let dir = c.side.join(step);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(file), code).unwrap();
}

fn faster(marker: &str) -> String {
    DOUBLE
        .replace("base-double", marker)
        .replace("helper(x) + helper(x)", "helper(x) * 2")
}

fn helper(marker: &str) -> String {
    HELPER.replace("base-helper", marker).replace("x + 0", "x")
}

fn distinct(c: &Case, n: usize) {
    edit(c, &format!("b0-{n}"), "lib.rs", &faster("fast-double"));
    edit(c, &format!("b1-{n}"), "helper.rs", &helper("fast-helper"));
}

fn command(c: &Case, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    cmd.arg("run")
        .arg(&c.repo)
        .arg("--config")
        .arg(c.side.join("rsi.toml"))
        .args(["--agent-cmd", "phase2 agent"])
        .args(args)
        .envs(c.env.iter().cloned())
        .env_remove("CARGO_TARGET_DIR");
    cmd
}

fn run(c: &Case, args: &[&str]) -> Vec<Value> {
    success(command(c, args).output().unwrap());
    c.log()
}

fn state(c: &Case) -> PathBuf {
    let branch = read(c.state("runs/latest-rsi"));
    c.state("runs")
        .join(branch.strip_prefix("atlas-harness/").unwrap())
}

fn prompt(c: &Case, step: &str) -> String {
    read(c.side.join(format!("{step}.prompt")))
}

fn bench(row: &Value, before: f64, after: f64) {
    let w = &row["workloads"][0];
    assert_eq!(w["pairs"], 6, "{row}");
    assert_eq!(w["beforeTime"], before);
    assert_eq!(w["afterTime"], after);
    if before > after {
        assert!(w["pTime"].as_f64().unwrap() < 0.05);
    }
}

fn history(c: &Case, rows: &[Value], commits: usize, pruned: usize) {
    let wt = c.worktree();
    assert_eq!(
        git(&wt, &["branch", "--show-current"]),
        read(c.state("runs/latest-rsi"))
    );
    let shas = git(&wt, &["rev-list", "--reverse", "main..HEAD"]);
    let logged: Vec<_> = rows
        .iter()
        .filter(|r| r["outcome"] == "commit")
        .map(|r| r["commit"].as_str().unwrap())
        .collect();
    assert_eq!(logged.len(), commits, "{rows:#?}");
    assert_eq!(logged, shas.lines().collect::<Vec<_>>());
    let prunes = rows.iter().filter(|r| r["outcome"] == "pruned");
    assert_eq!(prunes.count(), pruned);
    assert!(rows.iter().all(|r| r["round"] == 1));
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert!(!state(c).join("beam/batch.json").exists());
    for i in 0..2 {
        assert!(!PathBuf::from(format!("{}-b{i}", wt.display())).exists());
    }
}

fn report(c: &Case, summary: &str) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    let text = success(cmd.arg("report").arg(&c.repo).output().unwrap());
    assert!(text.contains(summary), "{text}");
    assert!(text.contains("failed at stage 0: 0, stage 1: 0, stage 2: 0, stage 3: 0"));
}

fn clean(c: Case) {
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn distinct_winners_stack_against_the_promoted_binary() {
    let c = setup("stack", 2, 1);
    distinct(&c, 1);
    let rows = run(&c, &[]);
    assert_eq!(rows.len(), 2, "{rows:#?}");
    history(&c, &rows, 2, 0);
    assert_eq!(rows[0]["candidate"], "demo::double");
    assert_eq!(rows[1]["candidate"], "demo::helper");
    bench(&rows[0], 100., 60.);
    bench(&rows[1], 60., 30.);
    let wt = c.worktree();
    assert!(read(wt.join("src/lib.rs")).contains("fast-double"));
    assert!(read(wt.join("src/helper.rs")).contains("fast-helper"));
    assert!(git(&wt, &["log", "-1", "--format=%B"]).contains("Atlas-Beam-Stack: "));
    report(&c, "2 (2 committed, 0 failed)");
    clean(c);
}

#[test]
fn conflicts_and_failed_reverification_prune_and_consume_both_round_slots() {
    for conflict in [true, false] {
        let c = setup(if conflict { "conflict" } else { "regression" }, 2, 1);
        distinct(&c, 1);
        if conflict {
            for arm in ["b0", "b1"] {
                let code = format!("// {arm}\n{MAIN}");
                edit(&c, &format!("{arm}-1"), "main.rs", &code);
            }
        } else {
            edit(&c, "b1-1", "helper.rs", &helper("fast-helper bad-stack"));
        }
        let rows = run(&c, &[]);
        assert_eq!(rows.len(), 2, "{rows:#?}");
        history(&c, &rows, 1, 1);
        assert_eq!(rows[0]["outcome"], "commit");
        assert_eq!(rows[1]["outcome"], "pruned");
        let reason = rows[1]["reason"].as_str().unwrap();
        if conflict {
            assert!(reason.contains("cherry-pick conflict"));
            bench(&rows[1], 100., 80.);
        } else {
            assert!(reason.contains("stack stage 2:"), "{reason}");
            bench(&rows[1], 60., 60.);
        }
        assert_eq!(read(c.worktree().join("src/helper.rs")), HELPER);
        report(&c, "2 (1 committed, 0 failed, 1 pruned)");
        // 5d: with no batch left, the pruned candidate is still hot and otherwise eligible.
        assert_eq!(run(&c, &["--resume"]), rows);
        assert!(!c.side.join("b0-2.prompt").exists());
        clean(c);
    }
}

const TARGET: &[&str] = &["--target", "demo::double"];

fn tournament(name: &str, fail: bool) -> Case {
    let c = setup(name, 2, 1);
    let marker = if fail { "unchanged" } else { "mild-double" };
    edit(&c, "b0-1", "lib.rs", &faster(marker));
    edit(&c, "b1-1", "lib.rs", &faster("fast-double"));
    c
}

#[test]
fn tournament_promotes_the_stronger_sibling_even_after_terminal_failure() {
    for fail in [false, true] {
        let c = tournament(if fail { "mixed" } else { "rank" }, fail);
        let rows = run(&c, TARGET);
        assert_eq!(rows.len(), 2, "{rows:#?}");
        history(&c, &rows, 1, usize::from(!fail));
        assert!(rows.iter().all(|r| r["candidate"] == "demo::double"));
        assert!(prompt(&c, "b0-1").contains("Strategy: reduce repeated computation."));
        assert!(prompt(&c, "b1-1").contains("Strategy: improve locality and avoid allocations."));
        let winner = &rows[usize::from(fail)];
        let other = &rows[usize::from(!fail)];
        assert_eq!(winner["beam"], 1);
        assert_eq!(winner["outcome"], "commit");
        bench(winner, 100., 60.);
        assert_eq!(other["beam"], 0);
        if fail {
            assert_eq!(other["outcome"], "fail");
            assert_eq!(other["stage"], 2);
        } else {
            assert_eq!(other["outcome"], "pruned");
            bench(other, 100., 80.);
        }
        assert!(read(c.worktree().join("src/lib.rs")).contains("fast-double"));
        clean(c);
    }
}

fn retry(rows: &[Value], stage: u32) {
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0]["outcome"], "fail");
    assert_eq!(rows[0]["attempt"], 1);
    assert_eq!(rows[0]["stage"], stage, "{}", rows[0]);
    if stage == 3 {
        assert_eq!(rows[0]["retryable"], true);
        bench(&rows[0], 100., 60.);
    }
    assert_eq!(rows[1]["attempt"], 2);
    assert_eq!(rows[1]["outcome"], "commit", "{}", rows[1]);
    bench(&rows[1], 100., 60.);
}

#[test]
fn complexity_feedback_preserves_measurements_and_accepts_extraction() {
    let c = setup("complexity", 1, 2);
    let config = c.side.join("rsi.toml");
    let limits = "\n[gate.complexity]\nmax_fn_lines = 4\n";
    fs::write(&config, read(&config) + limits).unwrap();
    let fast = faster("fast-double");
    let long = fast.replace("helper(x) * 2", "let y = helper(x);\n    y * 2");
    edit(&c, "main-1", "lib.rs", &long);
    let extracted = fast.replace("helper(x) * 2", "twice(helper(x))")
        + "\npub fn twice(y: i32) -> i32 {\n    y * 2\n}\n";
    edit(&c, "main-2", "lib.rs", &extracted);
    let rows = run(&c, &[]);
    retry(&rows, 3);
    let reason = rows[0]["reason"].as_str().unwrap();
    assert_eq!(
        reason,
        "src/lib.rs:2 demo::double: 5 exceeds max_fn_lines 4 (was 4)"
    );
    assert!(prompt(&c, "main-2").contains(reason));
    let stages = "agent stage0 stage1 stage2Build stage2Oracle stage2Bench stage3";
    for key in stages.split_whitespace() {
        assert!(rows[0]["stageSeconds"][key].as_f64().unwrap() > 0., "{key}");
    }
    assert_eq!(read(c.worktree().join("src/lib.rs")), extracted);
    assert!(read(state(&c).join("base.json")).contains("demo::twice"));
    clean(c);
}

// Git runs post-merge after moving HEAD and post-commit after writing the stack trailer.
// Save those precise boundaries without timing a process kill or adding harness failpoints.
fn hook(c: &Case, event: &str) {
    let hooks = c.repo.join(".git/hooks");
    let dir = hooks.to_str().unwrap();
    git(&c.repo, &["config", "core.hooksPath", dir]);
    let file = hooks.join(event);
    fs::write(&file, "#!/bin/sh\nphase2 checkpoint\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn restore(c: &Case) -> Value {
    let saved = c.side.join("checkpoint");
    let state = state(c);
    for name in ["base.head", "base.json", &format!("before-bin{EXE_SUFFIX}")] {
        fs::copy(saved.join(name), state.join(name)).unwrap();
    }
    fs::copy(saved.join("log.jsonl"), c.state("log.jsonl")).unwrap();
    let batch = read(saved.join("batch.json"));
    fs::write(state.join("beam/batch.json"), &batch).unwrap();
    serde_json::from_str(&batch).unwrap()
}

fn recovered(c: &Case, head: &str, base: &str) {
    let wt = c.worktree();
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(state(c).join("base.head")), head);
    assert_eq!(read(state(c).join("base.json")), base);
    let before = state(c).join(format!("before-bin{EXE_SUFFIX}"));
    let release = wt.join(format!("target/release/demo{EXE_SUFFIX}"));
    assert!(fs::read(before).unwrap() == fs::read(release).unwrap());
    for arm in ["b0", "b1"] {
        assert!(!c.side.join(format!("{arm}-2.prompt")).exists());
    }
}

#[test]
fn resume_both_failed_arms_at_the_second_attempt() {
    let c = setup("retry", 2, 2);
    fs::write(c.side.join("save-retry"), "").unwrap();
    edit(&c, "b0-1", "lib.rs", &faster("unchanged"));
    edit(&c, "b1-1", "helper.rs", &HELPER.replace("x + 0", "x"));
    distinct(&c, 2);
    history(&c, &run(&c, &[]), 2, 0);
    git(&c.worktree(), &["reset", "--hard", "main"]);
    let batch = restore(&c);
    assert_eq!(batch["assigned"].as_array().unwrap().len(), 2);
    assert_eq!(batch["finalized"], json!([]));
    assert_eq!(c.log().len(), 2);
    fs::remove_file(c.side.join("save-retry")).unwrap();
    for arm in ["b0", "b1"] {
        fs::remove_file(c.side.join(format!("{arm}-2.prompt"))).unwrap();
    }
    let rows = run(&c, &["--resume"]);
    assert_eq!(rows.len(), 4, "{rows:#?}");
    history(&c, &rows, 2, 0);
    for i in 0..2 {
        assert_eq!(rows[i]["stage"], 2);
        assert_eq!(rows[i]["attempt"], 1);
        assert_eq!(rows[i]["beam"], i);
        bench(&rows[i], 100., 100.);
        assert_eq!(rows[i + 2]["beam"], i);
        assert_eq!(rows[i + 2]["attempt"], 2);
        assert_eq!(rows[i + 2]["candidate"], rows[i]["candidate"]);
        assert!(prompt(&c, &format!("b{i}-2")).contains(rows[i]["reason"].as_str().unwrap()));
    }
    clean(c);
}

#[test]
fn resume_fast_forward_before_log_and_before_finalization() {
    let c = tournament("ff", false);
    hook(&c, "post-merge");
    let original = run(&c, TARGET);
    let head = git(&c.worktree(), &["rev-parse", "HEAD"]);
    let base = read(state(&c).join("base.json"));
    let batch = restore(&c);
    assert_eq!(batch["passed"][0]["sha"], head);
    assert_eq!(batch["finalized"], json!([]));
    assert_ne!(read(state(&c).join("base.head")), head);
    assert_ne!(read(state(&c).join("base.json")), base);
    assert!(c.log().is_empty());
    let args = ["--resume", "--target", "demo::double"];
    let rows = run(&c, &args);
    history(&c, &rows, 1, 1);
    assert_eq!(rows[0]["commit"], head);
    assert_eq!(rows[0]["workloads"], original[0]["workloads"]);
    recovered(&c, &head, &base);

    // The log append made it to disk, but batch.finalized still has its pre-merge value.
    fs::write(c.state("log.jsonl"), format!("{}\n", rows[0])).unwrap();
    fs::write(state(&c).join("beam/batch.json"), batch.to_string()).unwrap();
    let resumed = run(&c, &args);
    history(&c, &resumed, 1, 1);
    assert_eq!(resumed[0], rows[0]);
    recovered(&c, &head, &base);
    clean(c);
}

#[test]
fn resume_stacked_commit_recovers_reverified_evidence() {
    let c = setup("trailer", 2, 1);
    distinct(&c, 1);
    hook(&c, "post-commit");
    let original = run(&c, &[]);
    let wt = c.worktree();
    let head = git(&wt, &["rev-parse", "HEAD"]);
    let base = read(state(&c).join("base.json"));
    let batch = restore(&c);
    let pending = &batch["pending_stack"];
    let marker = pending["marker"].as_str().unwrap();
    assert!(
        git(&wt, &["log", "-1", "--format=%B"]).contains(&format!("Atlas-Beam-Stack: {marker}"))
    );
    assert_eq!(pending["parent_sha"], original[0]["commit"]);
    assert_ne!(batch["passed"][1]["sha"], head);
    bench(&batch["passed"][1], 100., 80.);
    bench(pending, 60., 30.);
    assert_eq!(c.log(), original[..1]);
    let rows = run(&c, &["--resume"]);
    history(&c, &rows, 2, 0);
    assert_eq!(rows[1]["commit"], head);
    assert_eq!(rows[1]["workloads"], pending["workloads"]);
    recovered(&c, &head, &base);
    clean(c);
}

#[test]
fn resume_mixed_tournament_promotes_saved_pass_without_another_agent() {
    let c = tournament("saved", true);
    hook(&c, "post-merge");
    let original = run(&c, TARGET);
    fs::remove_file(c.repo.join(".git/hooks/post-merge")).unwrap();
    git(&c.worktree(), &["reset", "--hard", "main"]);
    let batch = restore(&c);
    assert_eq!(batch["finalized"], json!([0]));
    assert_eq!(batch["passed"][0]["beam"], 1);
    assert_eq!(c.log(), original[..1]);
    assert_eq!(original[0]["outcome"], "fail");
    let rows = run(&c, &["--resume", "--target", "demo::double"]);
    history(&c, &rows, 1, 0);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["commit"], batch["passed"][0]["sha"]);
    assert_eq!(rows[1]["beam"], 1);
    assert!(!c.side.join("b0-2.prompt").exists());
    assert!(!c.side.join("b1-2.prompt").exists());
    clean(c);
}

#[test]
fn resume_preserves_dirty_named_and_unregistered_slots() {
    let c = tournament("ownership", false);
    run(&c, TARGET);
    let slot = PathBuf::from(format!("{}-b0", c.worktree().display()));
    let path = slot.to_str().unwrap();
    git(&c.repo, &["worktree", "add", "--detach", path]);
    git(&slot, &["switch", "-c", "user-branch"]);
    let dirty = slot.join("src/lib.rs");
    fs::write(&dirty, "user edit").unwrap();
    for reason in [
        "expected a registered detached worktree",
        "missing .git file",
    ] {
        let out = command(&c, &["--resume"]).output().unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(reason),
            "{out:?}"
        );
        assert_eq!(read(&dirty), "user edit");
        if slot.join(".git").exists() {
            git(&slot, &["checkout", "--detach"]);
            fs::remove_file(slot.join(".git")).unwrap();
        }
    }
    clean(c);
}

#[test]
fn extra_check_waits_for_a_win_and_can_request_a_retry() {
    for first in ["oracle", "bench", "extra"] {
        let c = setup(first, 1, 2);
        if first == "oracle" {
            edit(&c, "main-1", "main.rs", "fn main() {}");
            edit(&c, "main-2", "main.rs", MAIN);
        }
        let reject = first != "extra";
        let marker = if first == "bench" {
            "unchanged"
        } else {
            "fast-double"
        };
        edit(&c, "main-1", "lib.rs", &faster(marker));
        edit(&c, "main-2", "lib.rs", &faster("fast-double"));
        let rows = run(&c, &["--extra-check", "phase2 extra"]);
        retry(&rows, if reject { 2 } else { 3 });
        assert_eq!(c.side.join("check-1").exists(), !reject);
        assert!(c.side.join("check-2").exists());
        let feedback = prompt(&c, "main-2");
        match first {
            "oracle" => assert!(feedback.contains("first difference")),
            "bench" => bench(&rows[0], 100., 100.),
            _ => assert!(feedback.contains("extra check rejected first edit")),
        }
        clean(c);
    }
}

#[test]
fn macro_pack_and_commit_cover_both_sources() {
    let c = setup("macro", 1, 1);
    edit(&c, "main-1", "lib.rs", &faster("fast-double"));
    edit(&c, "main-1", "helper.rs", &helper("fast-helper"));
    let rows = run(&c, &[]);
    history(&c, &rows, 1, 0);
    let pack = prompt(&c, "main-1");
    let sources = pack.split_once("## Source of cluster members").unwrap().1;
    assert!(sources.contains("helper(x) + helper(x)") && sources.contains("x + 0"));
    assert_eq!(rows[0]["kind"], "macro_chain");
    assert_eq!(rows[0]["members"], json!(["demo::double", "demo::helper"]));
    assert_eq!(
        rows[0]["memberFiles"],
        json!(["src/lib.rs", "src/helper.rs"])
    );
    bench(&rows[0], 100., 30.);
    let diff = git(&c.worktree(), &["diff", "--name-only", "HEAD^", "HEAD"]);
    assert_eq!(diff, "src/helper.rs\nsrc/lib.rs");
    clean(c);
}
