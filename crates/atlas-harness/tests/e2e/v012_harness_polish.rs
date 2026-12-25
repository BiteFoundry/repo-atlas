//! End-to-end tests for v0.12.0 atlas-harness polish, agent controls, budget resume & learning:
//! - Track A: `.git` (dir + binary index + nested worktree file) skipped in prepared workspaces
//! - Track B: `--effort` on preset CLI, `rsi.max_tokens`, `--agent agy` refusal, budget-bump `--resume`
//!   (both `max_tokens` and `max_cost_usd`, idempotent when cap unchanged, non-budget change refused)
//! - Track C: deterministic diff-digest `edit` in same-run retry & cross-run memory, holdout `edit` hiding,
//!   build-fail `changedFiles`/`stats`/`edit`, and train oracle mismatch preservation
//! - Track D: v2 tournament strategy rotation (`beam_width > 1` vs `beam_width = 1`) and v2 `exhausted` skip across rounds
use super::v057_rsi::{exe, read, success, text, value};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

const TOOL: &str = r###"
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, exit},
};

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).unwrap()
}
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env::var("FIXTURE").unwrap()).join(name)
}
fn log(name: &str, line: &str) {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(fixture(name))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}
fn next_numbered(prefix: &str, ext: &str) -> (usize, fs::File) {
    let mut n = 1;
    loop {
        let path = fixture(&format!("{prefix}{n}{ext}"));
        match fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(file) => return (n, file),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists),
        }
        n += 1;
    }
}
fn real() -> Command {
    let mut c = Command::new(env::var_os("REAL_CONTROL").unwrap());
    if env::var("LIBCLANG_PATH").is_ok_and(|p| p.contains("bitefoundry")) {
        c.env_remove("LIBCLANG_PATH");
    }
    c
}
fn control(args: &[String]) {
    let status = real().args(args).status().unwrap();
    exit(status.code().unwrap());
}
fn emit_claude_result(cost: f64, inp: u64, out: u64, cr: u64) {
    println!(
        "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":1,\"total_cost_usd\":{cost},\"usage\":{{\"input_tokens\":{inp},\"output_tokens\":{out},\"cache_read_input_tokens\":{cr},\"cache_creation_input_tokens\":0}}}}"
    );
    let _ = std::io::stdout().flush();
}
fn emit_codex_turn(raw_in: u64, cached: u64, out: u64) {
    println!(
        "{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":{raw_in},\"cached_input_tokens\":{cached},\"output_tokens\":{out}}}}}"
    );
    let _ = std::io::stdout().flush();
}
fn main() {
    let mut a: Vec<String> = env::args().collect();
    let stem = |p: &str| Path::new(p).file_stem().unwrap().to_str().unwrap().to_owned();
    if stem(&a[0]) == "repo-atlas" {
        return control(&a[1..]);
    }
    if stem(&a[0]) == "claude" {
        let mut prompt = String::new();
        std::io::stdin().read_to_string(&mut prompt).unwrap();
        let (n, mut file) = next_numbered("claude-prompt-", ".txt");
        file.write_all(prompt.as_bytes()).unwrap();
        log("claude-argv.log", &a[1..].join(" "));
        let target = "product/core/a.cc";
        let code = read(target) + &format!(" // gain-{n}\n");
        fs::write(target, code).unwrap();
        emit_claude_result(0.20, 100, 20, 300);
        return;
    }
    if a[1] == "launch" {
        if stem(&a[3]) != "fixture" {
            #[cfg(windows)]
            if a[3].eq_ignore_ascii_case("cmd")
                && a.get(4).map(String::as_str) == Some("/S")
                && a.get(5).map(String::as_str) == Some("/C")
                && let Some(cmdline) = a.get(6)
            {
                use std::os::windows::process::CommandExt;
                let status = Command::new("cmd")
                    .raw_arg(format!("/S /C \"{cmdline}\""))
                    .status()
                    .unwrap();
                exit(status.code().unwrap());
            }
            exit(
                Command::new(&a[3])
                    .args(&a[4..])
                    .status()
                    .unwrap()
                    .code()
                    .unwrap(),
            );
        }
        a.drain(1..4);
    }
    let sources = ["product/core/a.cc", "product/core/other.cc"];
    match a[1].as_str() {
        "agent" => {
            let mut prompt = String::new();
            std::io::stdin().read_to_string(&mut prompt).unwrap();
            let (call_n, mut file) = next_numbered("prompt-", ".txt");
            file.write_all(prompt.as_bytes()).unwrap();
            let first = prompt.lines().next().unwrap_or("");
            let is_other = first.contains("other.cc") || first.contains("hot1");
            let target = sources[usize::from(is_other)];
            let mode = env::var("AGENT_MODE").unwrap_or_else(|_| "win".into());
            match mode.as_str() {
                "git-check-win" => {
                    assert!(!Path::new(".git").exists(), ".git must not exist in edit-src");
                    assert!(
                        !Path::new("product/core/.git").exists(),
                        "nested .git must not exist in edit-src"
                    );
                    let code = read(target) + &format!(" // gain-{call_n}\n");
                    fs::write(target, code).unwrap();
                }
                "codex-tokens" => {
                    let code = read(target) + &format!(" // gain-{call_n}\n");
                    fs::write(target, code).unwrap();
                    let raw_in = if call_n == 1 { 400 } else { 500 };
                    emit_codex_turn(raw_in, 200, 100);
                }
                "cost-rounds" => {
                    let code = read(target) + &format!(" // gain-{call_n}\n");
                    fs::write(target, code).unwrap();
                    let cost = if call_n == 1 {
                        0.40
                    } else if call_n == 2 {
                        0.35
                    } else {
                        0.25
                    };
                    emit_claude_result(cost, 100, 25, 200);
                }
                "retry-chain" => {
                    let code = read(target);
                    if call_n == 1 {
                        fs::write(target, format!("{code}\n// BUILD_BREAK_EDIT_1\n")).unwrap();
                    } else if call_n == 2 {
                        fs::write(target, format!("{code}\n// ORACLE_BAD_EDIT_2\n")).unwrap();
                    } else {
                        fs::write(target, format!("{code}\n// gain-final-3\n")).unwrap();
                    }
                }
                "holdout-and-train-reject" => {
                    let code = read(target);
                    if is_other {
                        // Passes train speedup, regresses secret holdout.
                        fs::write(
                            target,
                            format!("{code}\n// gain-ho // SECRET_HO_EDIT_MARKER\n"),
                        )
                        .unwrap();
                    } else {
                        // Misses train speedup threshold.
                        fs::write(target, format!("{code}\n// TRAIN_SLOW_EDIT_MARKER\n")).unwrap();
                    }
                }
                "tournament-two" => {
                    let code = read(target);
                    if first.contains("reduce repeated computation") {
                        fs::write(target, format!("{code}\n// gain-strat-0\n")).unwrap();
                    } else {
                        fs::write(target, format!("{code}\n// strat-1-no-gain\n")).unwrap();
                    }
                }
                "exhaust-first-promote-second" => {
                    let code = read(target);
                    if is_other {
                        fs::write(target, format!("{code}\n// gain-other-{call_n}\n")).unwrap();
                    } else {
                        fs::write(target, format!("{code}\n// no-gain-a-{call_n}\n")).unwrap();
                    }
                }
                "win" => {
                    let code = read(target) + &format!(" // gain-{call_n}\n");
                    fs::write(target, code).unwrap();
                }
                other => panic!("unknown AGENT_MODE={other}"),
            }
        }
        "build" => {
            let out_bin = Path::new(&a[2]);
            let a_src = read("product/core/a.cc");
            let o_src = read("product/core/other.cc");
            if a_src.contains("BUILD_BREAK_EDIT_1") || o_src.contains("BUILD_BREAK_EDIT_1") {
                eprintln!("SYNTAX_FAIL_V012: build error");
                exit(1);
            }
            let gains = a_src.matches("// gain").count() + o_src.matches("// gain").count();
            let cost = 100usize.saturating_sub(gains * 25).max(10);
            let bad_oracle = usize::from(a_src.contains("ORACLE_BAD_EDIT_2"));
            let bad_holdout = usize::from(o_src.contains("SECRET_HO_EDIT_MARKER"));
            fs::create_dir_all(out_bin.parent().unwrap()).unwrap();
            fs::write(out_bin, format!("{cost} {bad_oracle} {bad_holdout}\n")).unwrap();
        }
        "test" => {
            let report = r#"{"tests":[{"suite":"s","classname":"c","name":"t1","status":"pass"}]}"#;
            fs::write(&a[3], report).unwrap();
        }
        "oracle" => {
            let bin = read(&a[2]);
            let parts: Vec<usize> = bin.split_whitespace().map(|s| s.parse().unwrap()).collect();
            let bad_oracle = parts.get(1).copied().unwrap_or(0) != 0;
            let body = if bad_oracle && a[3] == "train" {
                "corrupted"
            } else {
                "ok"
            };
            fs::write(&a[4], body).unwrap();
        }
        "measure" => {
            let bin = read(&a[2]);
            let parts: Vec<usize> = bin.split_whitespace().map(|s| s.parse().unwrap()).collect();
            let cost = parts[0] as f64;
            let bad_oracle = parts.get(1).copied().unwrap_or(0) != 0;
            let bad_holdout = parts.get(2).copied().unwrap_or(0) != 0;
            let wl = a[3].as_str();
            let body = if bad_oracle && wl == "train" {
                "corrupted"
            } else {
                "ok"
            };
            fs::write(&a[4], body).unwrap();
            let sec = if bad_holdout && wl == "secret_holdout_v012" {
                2.50
            } else {
                cost / 100.0
            };
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&a[5])
                .unwrap();
            write!(f, "{{\"time_wall_clock\":{sec}}}").unwrap();
        }
        other => panic!("unknown fixture action {other}"),
    }
}
"###;

const CONFIG: &str = r#"
version = 2

[vcs]
kind = "p4"
baseline = "prepared"
prepared_dir = "@D/src"

[workspace]
state_root = "@D/state"
source_subdir = "product"
editable = ["core/"]

[cpp]
compile_commands = "@D/compile_commands.json"
path_map = ["@D/src={workspace}"]
no_ir = true

[execution]
sandbox = "custom"
sandbox_cmd = ["@T", "launch", "{stage}"]
build = ["@T", "build", "{build_dir}/app"]
release_bin = "{build_dir}/app"
test = ["@T", "test", "{bin}", "{test_report}"]
test_format = "json"
benchmark = ["@T", "measure", "{bin}", "{workload}", "{out}", "{measure_out}"]
command_timeout_seconds = 60

[rsi]
objective = "runtime"
scope = "micro"
beam_width = 1
max_rounds = 1
candidates_per_round = 1
max_attempts = 1
max_wall_seconds = 300

[gate]
min_speedup_pct = 5.0
ab_pairs = 6
final_verify = false

[[workloads]]
name = "train"
cmd = '"@T" oracle "{bin}" "train" "{out}"'
oracle = "file-equal"

[[workloads]]
name = "secret_holdout_v012"
cmd = '"@T" oracle "{bin}" "secret_holdout_v012" "{out}"'
oracle = "file-equal"
holdout = true

[output]
directory = "{state}/export"
"#;

fn fixture_bin() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = env::temp_dir().join(format!("atlas-v012-fixture-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("fixture.rs");
        let bin = dir.join(exe("fixture"));
        fs::write(&src, TOOL).unwrap();
        let out = Command::new("rustc")
            .args(["--edition=2024", "-O"])
            .arg(&src)
            .arg("-o")
            .arg(&bin)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "rustc fixture failed:\n{}",
            text(&out)
        );
        bin
    })
}

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn err_text(out: Output) -> String {
    assert!(!out.status.success(), "unexpected success:\n{}", text(&out));
    text(&out)
}

struct V012Project {
    dir: PathBuf,
    config: String,
    env: Vec<(String, String)>,
}

impl V012Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("atlas-v012-e2e-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["src/product/core", "bin", "home"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let tool = fixture_bin();
        fs::copy(tool, dir.join("bin").join(exe("fixture"))).unwrap();
        fs::copy(tool, dir.join("bin").join(exe("repo-atlas"))).unwrap();
        fs::copy(tool, dir.join("bin").join(exe("claude"))).unwrap();

        let mut entries = Vec::new();
        for (i, file) in ["a.cc", "other.cc"].iter().enumerate() {
            let main = if i == 0 {
                "\nint main() { return hot0(3); }\n"
            } else {
                ""
            };
            let body = format!(
                "int sum{i}(int n) {{\n  int s = 0;\n  for (int j = 0; j < n; j++) s += j;\n  return s;\n}}\n\
                 int hot{i}(int n) {{\n  int v = 0;\n  for (int k = 0; k < n; k++) v += sum{i}(k);\n  return v;\n}}{main}"
            );
            let p = dir.join("src/product/core").join(file);
            fs::write(&p, body).unwrap();
            entries.push(json!({
                "directory": slash(&dir.join("src")),
                "file": slash(&p),
                "arguments": ["clang++", "-c", slash(&p)],
            }));
        }
        fs::write(
            dir.join("compile_commands.json"),
            json!(entries).to_string(),
        )
        .unwrap();

        let config = CONFIG
            .replace("@T", &slash(&dir.join("bin").join(exe("fixture"))))
            .replace("@D", &slash(&dir));
        Self {
            dir,
            config,
            env: Vec::new(),
        }
    }

    fn set(&mut self, table: &str, line: &str) {
        let head = format!("[{table}]\n");
        if !self.config.contains(&head) {
            self.config.push_str(&head);
        }
        if let Some((key, _)) = line.split_once('=') {
            let key = key.trim();
            let mut out = String::new();
            let mut in_table = false;
            let mut replaced = false;
            for l in self.config.lines() {
                let trimmed = l.trim();
                if trimmed.starts_with('[') && trimmed.ends_with(']') {
                    in_table = trimmed == format!("[{table}]");
                } else if in_table
                    && trimmed
                        .split_once('=')
                        .is_some_and(|(k, _)| k.trim() == key)
                {
                    out.push_str(line);
                    out.push('\n');
                    replaced = true;
                    continue;
                }
                out.push_str(l);
                out.push('\n');
            }
            if replaced {
                self.config = out;
                return;
            }
        }
        self.config = self.config.replace(&head, &format!("{head}{line}\n"));
    }

    fn cmd_raw(&self, action: &str, args: &[&str], with_default_agent: bool) -> Output {
        let sep = if cfg!(windows) { r"}\\" } else { "}/" };
        fs::write(self.dir.join("cfg.toml"), self.config.replace("}/", sep)).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
        c.current_dir(&self.dir).arg(action).arg("src");
        c.args(["--config", "cfg.toml"]).args(args);
        if action == "run" {
            if with_default_agent
                && !args.contains(&"--baseline-only")
                && !args.contains(&"--agent")
            {
                c.args(["--agent-cmd", "fixture agent"]);
            }
            if !args.contains(&"--control-bin") {
                c.arg("--control-bin")
                    .arg(self.dir.join("bin").join(exe("repo-atlas")));
            }
        }
        let path = env::split_paths(&env::var_os("PATH").unwrap()).collect::<Vec<_>>();
        let path = [vec![self.dir.join("bin")], path].concat();
        c.env("PATH", env::join_paths(path).unwrap())
            .env("HOME", self.dir.join("home"))
            .env_remove("P4TICKETS")
            .env("FIXTURE", &self.dir)
            .env("REAL_CONTROL", super::p4_rsi::control())
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        c.output().unwrap()
    }

    fn cmd(&self, action: &str, args: &[&str]) -> Output {
        self.cmd_raw(action, args, true)
    }

    fn run_dir(&self) -> PathBuf {
        fs::read_dir(self.dir.join("state/runs"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .max()
            .unwrap()
    }

    fn private(&self) -> PathBuf {
        self.run_dir().join("private")
    }

    fn log(&self) -> Vec<Value> {
        read(self.private().join("log.jsonl"))
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn prompts(&self, prefix: &str) -> Vec<String> {
        let mut out = Vec::new();
        for n in 1..=20 {
            let p = self.dir.join(format!("{prefix}{n}.txt"));
            if !p.exists() {
                break;
            }
            out.push(read(p));
        }
        out
    }
}

impl Drop for V012Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn track_a_prepared_skips_binary_git_index_and_promotes() {
    let mut p = V012Project::new();
    fs::create_dir_all(p.dir.join("src/.git")).unwrap();
    fs::write(p.dir.join("src/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        p.dir.join("src/.git/index"),
        b"DIRC\0\0\0\x02binary-index\0",
    )
    .unwrap();
    fs::write(
        p.dir.join("src/product/core/.git"),
        "gitdir: /tmp/elsewhere\n",
    )
    .unwrap();
    p.env.push(("AGENT_MODE".into(), "git-check-win".into()));

    success(p.cmd("run", &[]));

    let report = value(p.private().join("report.json"));
    assert_eq!(report["stopReason"], "max_rounds", "{report}");
    let baseline = value(p.private().join("baseline.json"));
    assert!(
        baseline["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| !f["workspaceRel"].as_str().unwrap().contains(".git")),
        "baseline should contain no .git entry: {baseline}"
    );
    let patch = read(p.dir.join("state/export/accepted.patch"));
    assert!(patch.contains("gain-1"), "{patch}");
    assert!(!patch.contains(".git"), "{patch}");
}

#[test]
fn track_b_effort_max_tokens_agy_refusal_and_budget_bump_resume() {
    // 1. --agent agy rejects both max_cost_usd and max_tokens at startup.
    let mut agy_cost = V012Project::new();
    agy_cost.set("rsi", "max_cost_usd = 1.0");
    let err = err_text(agy_cost.cmd_raw("run", &["--agent", "agy"], false));
    assert!(err.contains("agy"), "{err}");

    let mut agy_tok = V012Project::new();
    agy_tok.set("rsi", "max_tokens = 1000");
    let err = err_text(agy_tok.cmd_raw("run", &["--agent", "agy"], false));
    assert!(err.contains("agy"), "{err}");

    // 2. --agent claude --effort high passes `--effort high` through to the preset CLI.
    let eff = V012Project::new();
    success(eff.cmd_raw("run", &["--agent", "claude", "--effort", "high"], false));
    let argv = read(eff.dir.join("claude-argv.log"));
    assert!(argv.contains("--effort high"), "{argv}");

    // 3. rsi.max_tokens with Codex-format usage: promotes Round 1 & 2, stops on max_tokens,
    //    no-bump --resume makes 0 agent calls, bumped --resume finishes Round 3 without re-running S0.
    let mut tok = V012Project::new();
    tok.set("rsi", "max_rounds = 3");
    tok.set("rsi", "max_tokens = 900");
    tok.env.push(("AGENT_MODE".into(), "codex-tokens".into()));
    success(tok.cmd("run", &[]));
    let r1 = value(tok.private().join("report.json"));
    assert_eq!(r1["stopReason"], "max_tokens", "{r1}");
    assert_eq!(r1["agentUsage"]["agentCalls"], 2, "{r1}");
    assert_eq!(tok.prompts("prompt-").len(), 2);

    // Resume without raising cap: 0 new agent calls, stays max_tokens.
    success(tok.cmd("run", &["--resume"]));
    let r2 = value(tok.private().join("report.json"));
    assert_eq!(r2["stopReason"], "max_tokens", "{r2}");
    assert_eq!(tok.prompts("prompt-").len(), 2);

    // Raise cap and resume: completes Round 3, cumulative 3 calls.
    tok.set("rsi", "max_tokens = 5000");
    success(tok.cmd("run", &["--resume"]));
    let r3 = value(tok.private().join("report.json"));
    assert_eq!(r3["stopReason"], "max_rounds", "{r3}");
    assert_eq!(r3["agentUsage"]["agentCalls"], 3, "{r3}");
    assert_eq!(tok.prompts("prompt-").len(), 3);

    // 4. Budget-bump --resume for max_cost_usd, while non-budget setting change still mismatches.
    let mut cost = V012Project::new();
    cost.set("rsi", "max_rounds = 3");
    cost.set("rsi", "max_cost_usd = 0.60");
    cost.env.push(("AGENT_MODE".into(), "cost-rounds".into()));
    success(cost.cmd("run", &[]));
    let c1 = value(cost.private().join("report.json"));
    assert_eq!(c1["stopReason"], "max_cost_usd", "{c1}");
    assert_eq!(c1["agentUsage"]["agentCalls"], 2, "{c1}");

    // Changing a non-budget setting (agent_timeout_seconds) mid-RSI must still fail fingerprint check.
    cost.set("rsi", "max_cost_usd = 2.00");
    cost.set("execution", "agent_timeout_seconds = 15");
    let err = err_text(cost.cmd("run", &["--resume"]));
    assert!(err.contains("run fingerprint mismatch"), "{err}");

    // Restore non-budget setting and keep raised max_cost_usd -> resumes cleanly to Round 3.
    cost.config = cost.config.replace("agent_timeout_seconds = 15\n", "");
    success(cost.cmd("run", &["--resume"]));
    let c2 = value(cost.private().join("report.json"));
    assert_eq!(c2["stopReason"], "max_rounds", "{c2}");
    assert_eq!(c2["agentUsage"]["agentCalls"], 3, "{c2}");
    let total_cost = c2["agentUsage"]["costUsd"].as_f64().unwrap();
    assert!((total_cost - 1.00).abs() < 1e-6, "{c2}");
}

#[test]
fn track_c_diff_digest_memory_holdout_hiding_build_stats_and_train_oracle() {
    // 1. Same-run retries: attempt 1 build fail -> attempt 2 train oracle mismatch -> attempt 3 win.
    let mut p = V012Project::new();
    p.set("rsi", "max_attempts = 3");
    p.env.push(("AGENT_MODE".into(), "retry-chain".into()));
    success(p.cmd("run", &[]));

    let log = p.log();
    assert_eq!(log[1]["outcome"], "reject", "{log:?}");
    assert!(
        log[1]["changedFiles"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "{:?}",
        log[1]
    );
    assert!(log[1]["stats"].is_object(), "{:?}", log[1]);
    assert!(
        log[1]["edit"]
            .as_str()
            .is_some_and(|e| e.contains("BUILD_BREAK_EDIT_1")),
        "{:?}",
        log[1]
    );
    assert!(
        log[2]["edit"]
            .as_str()
            .is_some_and(|e| e.contains("ORACLE_BAD_EDIT_2")),
        "{:?}",
        log[2]
    );
    assert_eq!(log[3]["outcome"], "commit", "{log:?}");

    let prompts = p.prompts("prompt-");
    assert_eq!(prompts.len(), 3);
    assert!(prompts[1].contains("BUILD_BREAK_EDIT_1"), "{}", prompts[1]);
    assert!(
        prompts[1].contains("Each edit below was tried and got the result on its line"),
        "{}",
        prompts[1]
    );
    // Attempt 3 sees the real train oracle mismatch reason (not `measurement_failed`) + edit digest.
    assert!(
        prompts[2].contains("first difference at byte offset"),
        "{}",
        prompts[2]
    );
    assert!(prompts[2].contains("ORACLE_BAD_EDIT_2"), "{}", prompts[2]);
    assert!(
        !prompts[2].contains("secret_holdout_v012"),
        "{}",
        prompts[2]
    );

    // 2. Cross-run memory: train reject keeps `edit`, holdout reject hides `edit` & holdout name.
    let mem_file = p.dir.join("shared-memory.jsonl");
    let mut r1 = V012Project::new();
    r1.set("rsi", "candidates_per_round = 2");
    r1.env
        .push(("AGENT_MODE".into(), "holdout-and-train-reject".into()));
    success(r1.cmd("run", &["--memory", mem_file.to_str().unwrap()]));

    let mem_text = read(&mem_file);
    assert!(mem_text.contains("TRAIN_SLOW_EDIT_MARKER"), "{mem_text}");
    assert!(!mem_text.contains("SECRET_HO_EDIT_MARKER"), "{mem_text}");
    assert!(!mem_text.contains("secret_holdout_v012"), "{mem_text}");

    let mut r2 = V012Project::new();
    r2.set("rsi", "candidates_per_round = 2");
    r2.env.push(("AGENT_MODE".into(), "win".into()));
    success(r2.cmd("run", &["--memory", mem_file.to_str().unwrap()]));
    let r2_prompts = r2.prompts("prompt-");
    assert_eq!(r2_prompts.len(), 2);
    assert!(
        r2_prompts
            .iter()
            .any(|pr| pr.contains("TRAIN_SLOW_EDIT_MARKER")
                && pr.contains("Each edit below was tried and got the result on its line")),
        "{r2_prompts:?}"
    );
    for pr in &r2_prompts {
        assert!(!pr.contains("SECRET_HO_EDIT_MARKER"), "{pr}");
        assert!(!pr.contains("secret_holdout_v012"), "{pr}");
    }
}

#[test]
fn track_d_v2_tournament_strategy_rotation_and_exhausted_skip() {
    // 1. Tournament (beam_width = 2, 1 candidate): distinct Strategy hints + log/memory recording.
    let mut tour = V012Project::new();
    tour.set("rsi", "beam_width = 2");
    tour.set("rsi", "candidates_per_round = 1");
    tour.env
        .push(("AGENT_MODE".into(), "tournament-two".into()));
    success(tour.cmd("run", &[]));

    let prompts = tour.prompts("prompt-");
    assert_eq!(prompts.len(), 2);
    let combined = format!("{}\n---\n{}", prompts[0], prompts[1]);
    assert!(
        combined.contains("Strategy: reduce repeated computation.")
            && combined.contains("Strategy: improve locality and avoid allocations."),
        "{combined}"
    );
    let log = tour.log();
    let strategies: Vec<_> = log.iter().filter_map(|r| r["strategy"].as_str()).collect();
    assert_eq!(strategies.len(), 2, "{log:?}");
    assert!(
        log[1]["fnHash"].as_str().is_some_and(|h| !h.is_empty()),
        "{log:?}"
    );
    let mem = read(tour.dir.join("state/rsi-memory.jsonl"));
    assert!(mem.contains("[Strategy:"), "{mem}");

    // beam_width = 1 must not inject Strategy or write a null "strategy" key.
    let mut single = V012Project::new();
    single.env.push(("AGENT_MODE".into(), "win".into()));
    success(single.cmd("run", &[]));
    let sp = single.prompts("prompt-");
    assert!(!sp[0].contains("Strategy:"), "{}", sp[0]);
    let slog = single.log();
    assert!(slog.iter().all(|r| r.get("strategy").is_none()), "{slog:?}");

    // 2. Exhausted candidate skip across rounds: Round 1 exhausts hot0 and promotes hot1,
    //    so Round 2 runs on s1 where hot0's fnHash is unchanged and skips hot0.
    let mut exh = V012Project::new();
    exh.set("rsi", "max_rounds = 2");
    exh.set("rsi", "candidates_per_round = 2");
    exh.set("rsi", "max_attempts = 1");
    exh.env
        .push(("AGENT_MODE".into(), "exhaust-first-promote-second".into()));
    success(exh.cmd("run", &[]));

    let r1_queue: Vec<Value> =
        serde_json::from_str(&read(exh.private().join("round-1.json"))).unwrap();
    let hot0_id = r1_queue
        .iter()
        .find(|c| c["file"].as_str().is_some_and(|f| f.ends_with("a.cc")))
        .expect("round-1 should include hot0")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r2_queue: Vec<Value> =
        serde_json::from_str(&read(exh.private().join("round-2.json"))).unwrap();
    assert!(
        r2_queue.iter().all(|c| c["id"] != hot0_id),
        "exhausted {hot0_id} should be excluded from round 2 queue: {r2_queue:?}"
    );
    let r2_rows: Vec<_> = exh.log().into_iter().filter(|r| r["round"] == 2).collect();
    assert!(
        r2_rows.iter().all(|r| r["candidate"]["id"] != hot0_id),
        "exhausted {hot0_id} must not be attempted in round 2: {r2_rows:?}"
    );
}
