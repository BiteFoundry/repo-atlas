//! Exercise the CLI, linked Git worktrees and persisted run data with deterministic measurements.
use super::workspace::{Case, atlas, git};
use serde_json::{Value, json};
use std::env::{self, consts::EXE_SUFFIX};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CONFIG: &str = r#"
version = 1
[target]
objective = "runtime"
max_rounds = 1
candidates_per_round = 1
max_attempts = 1
beam_width = 1
[build]
build_cmd = 'phase4 release "{target_dir}/demo"'
release_bin = "{target_dir}/demo"
test_cmd = "cargo test --lib"
[profile]
cpu_cmd = 'echo cpu > "{out}"'
[gate]
ab_pairs = 6
final_verify = false
[[workloads]]
name = "train"
cmd = "phase4 oracle public {bin}"
oracle = "stdout-equal"
[[workloads]]
name = "sealed"
cmd = "phase4 oracle private-input {bin}"
oracle = "stdout-equal"
holdout = true
"#;

// A release encodes the two independent edits. The driver reads this artifact even when
// the harness moves it to before-bin or round0-bin. Timings depend on the artifact, not HEAD.
const TOOL: &str = r##"
use std::{env, fs, io, path::{Path, PathBuf}};
fn main() {
    let args: Vec<_> = env::args().collect();
    let side = PathBuf::from(env::var_os("FIXTURES").unwrap());
    let mode = env::var("SCENARIO").unwrap();
    let out = args.last().unwrap();
    let src = fs::read_to_string("src/lib.rs").unwrap();
    let first = src.contains("x * 2") || src.contains("y * 2");
    let second = fs::read_to_string("bench.txt").unwrap().trim() == "fast";
    match args[1].as_str() {
        "agent" => {
            let cwd = env::current_dir().unwrap();
            let arm = cwd.to_str().unwrap().rsplit('-').next().filter(|s| s.starts_with('b')).unwrap_or("main");
            let n = (1..).find(|n| !side.join(format!("{arm}-{n}")).exists()).unwrap();
            fs::write(side.join(format!("{arm}-{n}")), io::read_to_string(io::stdin()).unwrap()).unwrap();
            if arm == "b0" && mode == "leak" && n == 1 {
                let root = cwd.parent().unwrap();
                let run = fs::read_to_string(root.join("runs/latest-rsi")).unwrap();
                let state = root.join("runs").join(run.strip_prefix("atlas-harness/").unwrap());
                fs::copy(state.join("beam/batch.json"),side.join("batch")).unwrap();
            }
            if mode == "exit" {
                fs::write("bench.txt", "partial").unwrap();
                std::process::exit(7);
            }
            if arm == "b1" {
                fs::write("bench.txt", "fast").unwrap();
            } else if mode == "neutral" || (mode == "two" && n == 1) {
                fs::write("src/lib.rs", src.replace("helper(x) + helper(x)", "let y = helper(x); y + y")).unwrap();
            } else if mode == "two" {
                assert!(src.contains("let y = helper(x)"));
                fs::write("src/lib.rs", src.replace("y + y", "y * 2")).unwrap();
            } else {
                fs::write("src/lib.rs", src.replace("helper(x) + helper(x)", "x * 2")).unwrap();
            }
        }
        "release" => {
            let bin = Path::new(out);
            fs::create_dir_all(bin.parent().unwrap()).unwrap();
            let value = match (first, second) {
                (true, true) => "30", (true, false) => "60", (false, true) => "80", _ => "100",
            };
            fs::write(bin, value).unwrap();
            if value == "30" && mode == "profile" && !side.join("batch").exists() {
                // Main worktree just applied the second patch, before the stack verdict.
                let root = env::current_dir().unwrap().parent().unwrap().to_owned();
                let run = fs::read_to_string(root.join("runs/latest-rsi")).unwrap();
                let state = root.join("runs").join(run.strip_prefix("atlas-harness/").unwrap());
                fs::copy(state.join("beam/batch.json"), side.join("batch")).unwrap();
                fs::copy(root.join("log.jsonl"), side.join("winner")).unwrap();
            }
        }
        "build" => { fs::copy(side.join("base.json"), out).unwrap(); }
        "ingest-profile" => {
            let pct = if second { 20 } else if first { 45 } else { 70 };
            let data = r#"{"schema":"repo-atlas-metrics/1","profile":{"demo::double":{"selfPct":PCT},"demo::helper":{"selfPct":15}}}"#;
            fs::write(out, data.replace("PCT", &pct.to_string())).unwrap();
        }
        "oracle" => {
            let _ = fs::read(out).unwrap();
            if mode == "oracle" && out.contains("final-verify-target") { println!("wrong"); }
            else { println!("4"); }
        }
        "--runs" => {
            let private = out.contains("private-input");
            let bin = out.splitn(4, ' ').nth(3).unwrap().trim_matches('\'');
            let train: u32 = fs::read_to_string(bin).unwrap().parse().unwrap();
            let final_build = bin.contains("final-verify-target");
            let time = if private {
                if mode == "neutral" { fs::write(side.join("unexpected-bench"), "").unwrap(); }
                if mode == "export" && final_build { panic!("private-input export"); }
                if (mode == "leak" && train < 100) || (mode == "stack" && train == 30)
                    || (mode == "holdout" && final_build) { 9876 }
                else if train < 100 || (mode == "neutral" && !bin.contains("before-bin")) { 75 } else { 100 }
            } else if final_build {
                match mode.as_str() { "threshold" | "holdout" => 100, "regression" => 150, _ => train }
            } else { train };
            let data = r#"{"results":[{"measurements":[{"time_wall_clock":{"value":TIME}}]}]}"#;
            fs::write(&args[7], data.replace("TIME", &time.to_string())).unwrap();
        }
        _ => panic!("{args:?}"),
    }
}
"##;

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn setup(name: &str) -> Case {
    let mut c = Case::new(&format!("phase4-{name}"), &[]);
    fs::write(c.side.join("phase4.rs"), TOOL).unwrap();
    let tool = c.side.join(format!("phase4{EXE_SUFFIX}"));
    success(
        Command::new("rustc")
            .current_dir(&c.side)
            .args(["--edition=2024", "phase4.rs", "-o"])
            .arg(&tool)
            .output()
            .unwrap(),
    );
    for name in ["repo-atlas", "hyperfine"] {
        fs::copy(&tool, c.side.join(format!("{name}{EXE_SUFFIX}"))).unwrap();
    }
    let path = env::var_os("PATH").unwrap();
    let dirs = std::iter::once(c.side.clone()).chain(env::split_paths(&path));
    c.env.push(("PATH", env::join_paths(dirs).unwrap()));
    c.env.push(("FIXTURES", c.side.clone().into()));
    c
}

fn run(c: &Case, cfg: &str, mode: &str, resume: bool) -> Output {
    run_in(c, cfg, mode, resume, &c.side.join("build"))
}

fn run_in(c: &Case, cfg: &str, mode: &str, resume: bool, target: &Path) -> Output {
    let mut cmd = command(c, cfg, mode, target);
    if resume {
        cmd.arg("--resume");
    }
    cmd.output().unwrap()
}

fn command(c: &Case, cfg: &str, mode: &str, target: &Path) -> Command {
    let file = c.side.join("rsi.toml");
    fs::write(&file, cfg).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    cmd.arg("run")
        .arg(&c.repo)
        .arg("--config")
        .arg(file)
        .arg("--target-dir")
        .arg(target)
        .args(["--agent-cmd", "phase4 agent"])
        .envs(c.env.iter().cloned())
        .env("SCENARIO", mode)
        .env_remove("CARGO_TARGET_DIR");
    cmd
}

fn state(c: &Case) -> PathBuf {
    let run = read(c.state("runs/latest-rsi"));
    c.state("runs")
        .join(run.strip_prefix("atlas-harness/").unwrap())
}

fn rejected(out: Output, why: &str) {
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(why),
        "{out:?}"
    );
}

fn redacted(text: &str) {
    for private in [
        "sealed",
        "private-input",
        "9876",
        "-9776",
        "afterTime",
        "Train measurements:",
    ] {
        assert!(!text.contains(private), "{text}");
    }
}

#[test]
fn holdout_is_private_on_retry_and_resume_and_pinned_before_rollback() {
    let c = setup("private");
    let retry = CONFIG.replace("max_attempts = 1", "max_attempts = 2");
    success(run(&c, &retry, "leak", false));
    let rows = c.log();
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(row["reason"], "holdout check failed", "{row}");
        assert_eq!(row["holdouts"][0]["afterTime"], 9876.);
    }
    // Resume after the first failed attempt, before the second log append.
    fs::write(c.state("log.jsonl"), format!("{}\n", rows[0])).unwrap();
    success(run(&c, &retry, "leak", true));
    for n in 1..=3 {
        let prompt = read(c.side.join(format!("main-{n}")));
        redacted(&prompt);
        assert!(prompt.contains("Additional unseen holdout workloads"));
        if n > 1 {
            assert!(prompt.contains("holdout check failed"));
        }
        if n == 3 {
            assert!(prompt.contains("Reapply your fix on the clean worktree"));
            assert!(prompt.contains("failed stage 2: holdout check failed"));
        }
    }
    let dirty = c.worktree().join("bench.txt");
    fs::write(&dirty, "keep").unwrap();
    let train_only = CONFIG.rsplit_once("[[workloads]]").unwrap().0;
    let roles = state(&c).join("workloads.json");
    assert_eq!(
        serde_json::from_str::<Value>(&read(&roles)).unwrap(),
        json!({"train":false,"sealed":true})
    );
    for cfg in [
        train_only.to_string(),
        CONFIG.replace("holdout = true", "holdout = false"),
    ] {
        rejected(run(&c, &cfg, "leak", true), "drop a holdout");
        assert_eq!(read(&dirty), "keep");
    }
    let extra = CONFIG.to_owned() + &CONFIG[train_only.len()..].replace("sealed", "new");
    rejected(run(&c, &extra, "leak", true), "missing Round-0 baseline");
    assert_eq!(read(&dirty), "keep");
    // A pre-Phase-4 run with no benchmark rows still pins all baseline names.
    fs::remove_file(&roles).unwrap();
    fs::write(c.state("log.jsonl"), "").unwrap();
    rejected(run(&c, CONFIG, "leak", true), "change workload role");
    assert_eq!(
        serde_json::from_str::<Value>(&read(roles)).unwrap(),
        json!({"train":false,"sealed":false})
    );
    assert_eq!(read(dirty), "keep");
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

fn beam() -> String {
    CONFIG
        .replace("beam_width = 1", "beam_width = 2")
        .replace("candidates_per_round = 1", "candidates_per_round = 2")
}

#[test]
fn stack_rechecks_holdout_against_winner() {
    let c = setup("stack");
    success(run(&c, &beam(), "stack", false));
    let rows = c.log();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "commit");
    let prune = &rows[1];
    assert_eq!(prune["outcome"], "pruned", "{prune}");
    assert_eq!(prune["workloads"][0]["beforeTime"], 60.);
    assert_eq!(prune["workloads"][0]["afterTime"], 30.);
    assert_eq!(prune["holdouts"][0]["beforeTime"], 75.);
    assert_eq!(prune["holdouts"][0]["afterTime"], 9876.);
    assert_eq!(prune["reason"], "stack stage 2: holdout check failed");
    redacted(prune["reason"].as_str().unwrap());
    assert_eq!(read(c.worktree().join("bench.txt")).trim(), "100");
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn a_stacked_arm_keeps_its_slot_in_the_progress() {
    let c = setup("slots");
    let live = c.side.join("live.jsonl");
    let mut cmd = command(&c, &beam(), "stack", &c.side.join("build"));
    success(cmd.arg("--progress-jsonl").arg(&live).output().unwrap());
    let events: Vec<Value> = (read(&live).lines())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let slots = events.iter().filter_map(|e| e["slot"].as_str());
    assert!(slots.clone().all(|s| s == "b0" || s == "b1"), "{events:?}");
    // Once the winner is promoted, the other arm is verified on top of it.
    let won = events
        .iter()
        .position(|e| e["event"] == "candidate_promote");
    let stacked: Vec<_> = (events[won.unwrap()..].iter())
        .filter(|e| e["event"] == "attempt_stage")
        .collect();
    assert!(!stacked.is_empty(), "{events:?}");
    assert!(stacked.iter().all(|e| e["slot"] == "b1"), "{stacked:?}");
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn neutral_train_cannot_win_from_holdout() {
    let c = setup("neutral");
    success(run(&c, CONFIG, "neutral", false));
    let row = &c.log()[0];
    assert_eq!(row["outcome"], "fail");
    assert!(
        row["reason"].as_str().unwrap().contains("no Runtime win"),
        "{row}"
    );
    assert!(row.get("holdouts").is_none());
    assert!(!c.side.join("unexpected-bench").exists());
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn cumulative_retry_distinguishes_executed_and_deferred_tests() {
    for tests in [true, false] {
        let c = setup(&format!("two-{tests}"));
        let mut base: Value = serde_json::from_str(&atlas(0, true)).unwrap();
        base["tests"] = json!([]);
        fs::write(c.side.join("base.json"), base.to_string()).unwrap();
        let mut cfg = CONFIG.replace("max_attempts = 1", "max_attempts = 2");
        if !tests {
            cfg = cfg.replace("test_cmd = \"cargo test --lib\"", "");
        }
        success(run(&c, &cfg, "two", false));
        let rows = c.log();
        assert_eq!(rows[0]["stage"], 2, "{rows:?}");
        assert_eq!(rows[0]["selectedTests"], 0);
        assert_eq!(rows[1]["outcome"], "commit", "{rows:?}");
        let prompt = read(c.side.join("main-2"));
        for text in [
            if tests {
                "Build, executed tests, and Round-0 byte-identical oracle passed."
            } else {
                "no Stage 1 tests ran; full tests run at Stage 3"
            },
            "Your edits remain in the worktree",
            "Train measurements:",
            "speedup 0.0%",
            "no Runtime win",
            rows[0]["reason"].as_str().unwrap(),
        ] {
            assert!(prompt.contains(text), "{prompt}");
        }
        assert!(!prompt.contains("sealed"));
        assert!(read(c.worktree().join("src/lib.rs")).contains("let y = helper(x)"));
        fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
    }
}

#[test]
fn agent_exit_retries_at_stage_zero_then_rolls_back() {
    for legacy in [false, true] {
        let c = setup(&format!("exit-{legacy}"));
        let out = if legacy {
            Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
                .arg("run")
                .arg(&c.repo)
                .arg("--atlas")
                .arg(c.side.join("base.json"))
                .args([
                    "--mode",
                    "struct",
                    "--target",
                    "demo::double",
                    "--max-attempts",
                    "2",
                    "--agent-cmd",
                    "phase4 agent",
                ])
                .envs(c.env.iter().cloned())
                .env("SCENARIO", "exit")
                .output()
                .unwrap()
        } else {
            run(
                &c,
                &CONFIG.replace("max_attempts = 1", "max_attempts = 2"),
                "exit",
                false,
            )
        };
        success(out);
        let rows = c.log();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["stage"], 0, "{row}");
            assert!(
                row["reason"]
                    .as_str()
                    .unwrap()
                    .contains("agent command exited with")
            );
        }
        assert!(read(c.side.join("main-2")).contains("agent command exited with"));
        assert_eq!(read(c.worktree().join("bench.txt")).trim(), "100");
        fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
    }
}

#[test]
fn profile_diff_survives_mid_stack_and_next_round_before_first_log() {
    let c = setup("profile");
    success(run(&c, &beam(), "profile", false));
    let state = state(&c);
    let rows = c.log();
    assert_eq!(rows[1]["outcome"], "commit");
    let wt = c.worktree();
    // Recreate the mid-promotion checkpoint. The first arm alone has 45% CPU (B).
    git(
        &wt,
        &["reset", "--hard", rows[0]["commit"].as_str().unwrap()],
    );
    fs::copy(c.side.join("winner"), c.state("log.jsonl")).unwrap();
    fs::copy(c.side.join("batch"), state.join("beam/batch.json")).unwrap();
    let cfg = beam().replace("max_rounds = 1", "max_rounds = 2");
    success(run(&c, &cfg, "profile", true));
    let shift = "(prev 70.0%, -50.0pp)";
    let micro = read(c.side.join("b0-2"));
    assert!(
        micro.contains("## Profile shift since previous round") && micro.contains(shift),
        "{micro}"
    );
    let rows = c.log();
    assert_eq!(rows[1]["outcome"], "commit");
    assert_eq!(rows[2]["round"], 2);
    assert_eq!(read(state.join("round-start-metrics.round")), "2");
    // Leave Round 2's snapshot (C) and marker but rewind the log to the end of Round 1.
    fs::write(c.state("log.jsonl"), format!("{}\n{}\n", rows[0], rows[1])).unwrap();
    let macro_cfg = cfg
        .replace("[target]", "[target]\nscope = \"macro\"")
        .replace("beam_width = 2", "beam_width = 1");
    success(run(&c, &macro_cfg, "profile", true));
    let cluster = read(c.side.join("main-1"));
    assert!(
        cluster.contains("Refactor this cluster") && cluster.contains(shift),
        "{cluster}"
    );
    assert_eq!(c.log()[2]["round"], 2);
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

fn verification(out: Output, ok: bool) -> String {
    assert_eq!(out.status.success(), ok, "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    stdout[stdout.find("final_verify:").unwrap()..]
        .trim_end()
        .to_owned()
}

#[test]
fn final_verification_replays_latest_only_and_keeps_commits() {
    let c = setup("verify");
    let verify = CONFIG.replace("final_verify = false", "final_verify = true");
    let keep = c.side.join("build/keep");
    fs::create_dir_all(keep.parent().unwrap()).unwrap();
    fs::write(&keep, "user target").unwrap();
    let mut fingerprints = Vec::new();
    // Revisit configuration A after B. Even with the same HEAD this must measure again.
    for (n, (speed, scenario, ok)) in [
        (3, "pass", true),
        (4, "threshold", true),
        (3, "holdout", false),
        (5, "regression", false),
        (6, "oracle", false),
    ]
    .into_iter()
    .enumerate()
    {
        let cfg = verify.replace("[gate]", &format!("[gate]\nmin_speedup_pct = {speed}.0"));
        let summary = verification(run(&c, &cfg, scenario, n != 0), ok);
        let rows = c.log();
        assert_eq!(rows.len(), n + 2, "{rows:?}");
        assert_eq!(rows[0]["outcome"], "commit");
        let v = rows.last().unwrap();
        assert_eq!(v["outcome"], "verify");
        assert_eq!(v["round"], 0);
        assert_eq!(v["fromCommit"], git(&c.repo, &["rev-parse", "HEAD"]));
        assert_eq!(v["toCommit"], rows[0]["commit"]);
        assert_eq!(v["toCommit"], git(&c.worktree(), &["rev-parse", "HEAD"]));
        assert_eq!(v["reproduced"], scenario == "pass");
        fingerprints.push(v["verifyConfig"].as_str().unwrap().to_owned());
        if scenario == "pass" {
            assert!(v["failureKind"].is_null());
            assert_eq!(summary, "final_verify: reproduced");
        } else {
            assert_eq!(v["failureKind"], scenario, "{v}");
            assert_eq!(
                summary,
                format!(
                    "final_verify: NOT reproduced ({})",
                    v["reason"].as_str().unwrap()
                )
            );
        }
        if scenario != "oracle" {
            assert_eq!(v["workloads"][0]["beforeTime"], 100.);
            assert_eq!(v["holdouts"][0]["name"], "sealed");
        }
        if scenario == "holdout" {
            assert_eq!(v["workloads"][0]["afterTime"], 100.);
            assert_eq!(v["reason"], "holdout check failed");
            let report = success(
                Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
                    .arg("report")
                    .arg(&c.repo)
                    .output()
                    .unwrap(),
            );
            for text in [
                "- timeMetric: wall",
                "## Workload details",
                "## Final verification",
                "failureKind: holdout",
                "sealed",
            ] {
                assert!(report.contains(text), "{report}");
            }
        }
        let marker = state(&c).join("final-verify-target/old-build");
        assert!(!marker.exists());
        fs::write(&marker, "stale").unwrap();
        assert_eq!(verification(run(&c, &cfg, "export", true), ok), summary);
        assert!(marker.exists());
        assert_eq!(c.log(), rows);
        assert_eq!(read(&keep), "user target");
    }
    assert_eq!(fingerprints[0], fingerprints[2]);
    assert_ne!(fingerprints[0], fingerprints[1]);
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn final_execution_errors_are_retryable_and_missing_baselines_block_replay() {
    let c = setup("invalid");
    let cfg = CONFIG.replace("final_verify = false", "final_verify = true");
    let outside = cfg.replace("{target_dir}/demo", "{target_dir}/../outside");
    rejected(
        run(&c, &outside, "pass", false),
        "release_bin to resolve inside {target_dir}",
    );
    let identical = cfg.replace("private-input {bin}", "private-input fixed");
    rejected(run(&c, &identical, "pass", true), "rendered identical argv");
    let out = run(&c, &cfg, "export", true);
    redacted(&String::from_utf8_lossy(&out.stderr));
    rejected(out, "holdout check failed");
    assert_eq!(c.log().len(), 1);
    assert_eq!(
        verification(run(&c, &cfg, "pass", true), true),
        "final_verify: reproduced"
    );
    for file in ["round0.head", &format!("round0-bin{EXE_SUFFIX}")] {
        let path = state(&c).join(file);
        let backup = c.side.join(file);
        fs::rename(&path, &backup).unwrap();
        rejected(
            run(&c, &cfg, "pass", true),
            "requires Round-0 baseline binary and round0.head",
        );
        fs::rename(backup, path).unwrap();
        assert_eq!(c.log().len(), 2);
    }
    let reserved = state(&c).join("final-verify-target");
    let user_file = reserved.join("keep");
    fs::write(&user_file, "keep").unwrap();
    let collision = run_in(&c, &outside, "pass", true, &reserved);
    assert!(
        user_file.is_file(),
        "removed a file in the user's --target-dir"
    );
    rejected(collision, "--target-dir");
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn resumed_tournament_keeps_strategy_and_redacts_holdout_failures() {
    let c = setup("strategy");
    let cfg = CONFIG.replace("beam_width = 1", "beam_width = 2");
    success(run(&c, &cfg, "leak", false));
    let first = c.log();
    assert_eq!(first.len(), 2);
    assert_ne!(first[0]["strategy"], first[1]["strategy"]);
    fs::copy(c.side.join("batch"), state(&c).join("beam/batch.json")).unwrap();
    let retry = cfg.replace("max_attempts = 1", "max_attempts = 2");
    success(run(&c, &retry, "leak", true));
    let rows = c.log();
    assert_eq!(rows.len(), 4, "{rows:?}");
    for i in 0..2 {
        let strategy = first[i]["strategy"].as_str().unwrap();
        assert_eq!(rows[i + 2]["strategy"], strategy);
        let prompt = read(c.side.join(format!("b{i}-2")));
        assert!(prompt.contains(strategy));
        assert!(prompt.contains("[Strategy:"));
        assert!(prompt.contains("holdout check failed"));
        redacted(&prompt);
    }
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}
