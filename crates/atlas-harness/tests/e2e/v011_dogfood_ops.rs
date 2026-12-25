//! End-to-end tests for v0.11.0 dogfood fixes and Agent Ops / UX improvements:
//! - D1: GoogleTest JUnit `status="notrun" result="suppressed"` (`DISABLED_*`) promotes wins & rejects `Pass -> Disabled`
//! - D2: `agent_timeout_seconds`, streaming `agent.log` partial stdout+tokens on timeout, `rsi.max_cost_usd`
//!   (promotes verified win before stopping, `--resume` cumulative cost, codex startup rejection,
//!   `--baseline-only` -> `--resume` s0 fingerprint invariance, `report.json`/`report.md`/`status`/`progress.jsonl`)
//! - D5b: `sweep_slots` leaves zero `work/slot-*` directories after completion / carry-over / early stop
//! - D6a: `--agent claude` MCP `--metrics` & `--coverage` auto-wiring + mid-run coverage immutability
//! - D6b: `atlas-harness init` v2 scaffolding, overwrite/overlap protection, and Unix `plan --check-execution`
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
    thread,
    time::Duration,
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
        "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":2,\"total_cost_usd\":{cost},\"usage\":{{\"input_tokens\":{inp},\"output_tokens\":{out},\"cache_read_input_tokens\":{cr},\"cache_creation_input_tokens\":0}}}}"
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
        // Fake `claude` CLI on PATH to exercise real `agent::command_with_options` + `Round::agent`.
        let mut prompt = String::new();
        std::io::stdin().read_to_string(&mut prompt).unwrap();
        let (_, mut file) = next_numbered("claude-prompt-", ".txt");
        file.write_all(prompt.as_bytes()).unwrap();
        log("claude-argv.log", &a[1..].join(" "));
        let cfg_idx = a.iter().position(|x| x == "--mcp-config").expect("missing --mcp-config");
        let mcp_path = &a[cfg_idx + 1];
        let mcp_body = read(mcp_path);
        log("claude-mcp.log", &mcp_body);
        if let Ok(orig_cov) = env::var("MUTATE_COVERAGE_FILE") {
            // Mutate user's original coverage file mid-run to prove private snapshot immutability.
            let _ = fs::write(&orig_cov, "corrupted-mid-run\n");
        }
        let target = "product/core/a.cc";
        let code = read(target) + " // gain\n";
        fs::write(target, code).unwrap();
        emit_claude_result(0.25, 100, 20, 500);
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
            let target = sources[usize::from(first.contains("other.cc") || first.contains("hot1"))];
            let mode = env::var("AGENT_MODE").unwrap_or_else(|_| "win".into());
            match mode.as_str() {
                "win" => {
                    let code = read(target) + &format!(" // gain-{call_n}\n");
                    fs::write(target, code).unwrap();
                }
                "disable-test" => {
                    let code = read(target) + " // gain // disable-active\n";
                    fs::write(target, code).unwrap();
                }
                "hang-partial" => {
                    println!(
                        "{{\"type\":\"assistant\",\"message\":{{\"id\":\"msg_p1\",\"usage\":{{\"input_tokens\":12,\"output_tokens\":34,\"cache_read_input_tokens\":56,\"cache_creation_input_tokens\":0}}}}}}"
                    );
                    let _ = std::io::stdout().flush();
                    eprintln!("agent stderr before hang");
                    let _ = std::io::stderr().flush();
                    thread::sleep(Duration::from_secs(10));
                }
                "cost-two-rounds" => {
                    let code = read(target) + &format!(" // gain-{call_n}\n");
                    fs::write(target, code).unwrap();
                    let cost = if call_n == 1 { 0.40 } else { 0.35 };
                    emit_claude_result(cost, 100 * call_n as u64, 25, 400);
                }
                "carry-cost" => {
                    let code = read(target);
                    if prompt.contains("BROKEN_BUILD_MARKER") {
                        fs::write(target, code.replace("// break-build", "// gain-fixed")).unwrap();
                    } else {
                        fs::write(target, code + "\n// break-build\n").unwrap();
                    }
                    emit_claude_result(0.15, 50, 10, 200);
                }
                other => panic!("unknown AGENT_MODE={other}"),
            }
        }
        "build" => {
            let out_bin = Path::new(&a[2]);
            let a_src = read("product/core/a.cc");
            let o_src = read("product/core/other.cc");
            if a_src.contains("// break-build") || o_src.contains("// break-build") {
                eprintln!("BROKEN_BUILD_MARKER: syntax error");
                exit(1);
            }
            let gains = a_src.matches("// gain").count() + o_src.matches("// gain").count();
            let cost = 100usize.saturating_sub(gains * 30).max(10);
            let disabled = usize::from(a_src.contains("// disable-active"));
            fs::create_dir_all(out_bin.parent().unwrap()).unwrap();
            fs::write(out_bin, format!("{cost} {disabled}\n")).unwrap();
        }
        "test-gtest" => {
            let bin = read(&a[2]);
            let parts: Vec<usize> = bin
                .split_whitespace()
                .map(|s| s.parse::<usize>().unwrap())
                .collect();
            let active_disabled = parts.get(1).copied().unwrap_or(0) != 0;
            let active_case = if active_disabled {
                "<testcase name=\"ActiveCase\" status=\"notrun\" result=\"suppressed\" time=\"0\" classname=\"Suite\" />"
            } else {
                "<testcase name=\"ActiveCase\" status=\"run\" result=\"completed\" time=\"0.01\" classname=\"Suite\" />"
            };
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <testsuites tests=\"2\" failures=\"0\" disabled=\"1\" errors=\"0\" name=\"AllTests\">\n\
                   <testsuite name=\"Suite\" tests=\"2\" failures=\"0\" disabled=\"1\" errors=\"0\">\n\
                     {active_case}\n\
                     <testcase name=\"DISABLED_LegacyCase\" status=\"notrun\" result=\"suppressed\" time=\"0\" classname=\"Suite\" />\n\
                   </testsuite>\n\
                 </testsuites>\n"
            );
            fs::write(&a[3], xml).unwrap();
        }
        "oracle" => fs::write(&a[2], "ok").unwrap(),
        "measure" => {
            let bin = read(&a[2]);
            let cost: f64 = bin.split_whitespace().next().unwrap().parse().unwrap();
            let sec = cost / 100.0;
            fs::write(&a[3], "ok").unwrap();
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&a[4])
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
test = ["@T", "test-gtest", "{bin}", "{test_report}"]
test_format = "junit"
benchmark = ["@T", "measure", "{bin}", "{out}", "{measure_out}"]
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
cmd = '"@T" oracle "{out}"'
oracle = "file-equal"

[[workloads]]
name = "secret_holdout_v011"
cmd = '"@T" oracle "{out}"'
oracle = "file-equal"
holdout = true

[output]
directory = "{state}/export"
"#;

fn fixture_bin() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = env::temp_dir().join(format!("atlas-v011-fixture-{}", std::process::id()));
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

fn ok_stdout(out: Output) -> String {
    assert!(out.status.success(), "{}", text(&out));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn err_text(out: Output) -> String {
    assert!(!out.status.success(), "unexpected success:\n{}", text(&out));
    text(&out)
}

struct V011Project {
    dir: PathBuf,
    config: String,
    env: Vec<(String, String)>,
}

impl V011Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("atlas-v011-e2e-{}-{id}", std::process::id()));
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
            env: vec![],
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

    fn work_slots(&self) -> Vec<String> {
        let work = self.run_dir().join("work");
        if !work.is_dir() {
            return vec![];
        }
        fs::read_dir(work)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("slot-"))
            .collect()
    }

    fn log(&self) -> Vec<Value> {
        read(self.private().join("log.jsonl"))
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|r| r["outcome"] != "baseline")
            .collect()
    }
}

impl Drop for V011Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn d1_googletest_disabled_promotes_win_and_rejects_pass_to_disabled() {
    // 1. GoogleTest XML with DISABLED_LegacyCase (status="notrun" result="suppressed") promotes win.
    let p = V011Project::new();
    success(p.cmd("run", &[]));
    let rows = p.log();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "commit", "{rows:?}");
    // Prompt Line 2 tells the agent not to self-build or self-benchmark.
    let prompt = read(p.dir.join("prompt-1.txt"));
    assert!(
        prompt.contains("Do not run CMake, full builds, test suites, or benchmarks yourself"),
        "{prompt}"
    );
    assert!(
        p.work_slots().is_empty(),
        "leftover slots: {:?}",
        p.work_slots()
    );

    // 2. Disabling a previously passing test (Pass -> Disabled) is rejected as regression.
    let mut bad = V011Project::new();
    bad.env.push(("AGENT_MODE".into(), "disable-test".into()));
    success(bad.cmd("run", &[]));
    let rows = bad.log();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "reject", "{rows:?}");
    assert!(
        rows[0]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("ActiveCase"),
        "{rows:?}"
    );
}

#[test]
fn d2a_agent_timeout_streams_partial_log_and_tokens() {
    let mut p = V011Project::new();
    p.set("execution", "agent_timeout_seconds = 1");
    p.env.push(("AGENT_MODE".into(), "hang-partial".into()));

    // plan --check-execution reports agentTimeoutSeconds and drops "agent" from commandTimeoutAppliesTo.
    let plan_out = ok_stdout(p.cmd("plan", &["--format", "json", "--check-execution"]));
    let plan: Value = serde_json::from_str(&plan_out).unwrap();
    assert_eq!(plan["budgetScope"]["agentTimeoutSeconds"], 1, "{plan}");
    let applies: Vec<&str> = plan["budgetScope"]["commandTimeoutAppliesTo"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!applies.contains(&"agent"), "{applies:?}");

    success(p.cmd("run", &[]));
    let rows = p.log();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "reject", "{rows:?}");
    assert_eq!(rows[0]["tainted"], true, "{rows:?}");
    // Partial tokens parsed before timeout kill.
    assert_eq!(rows[0]["agentUsage"]["inputTokens"], 12, "{rows:?}");
    assert_eq!(rows[0]["agentUsage"]["outputTokens"], 34, "{rows:?}");
    assert_eq!(rows[0]["agentUsage"]["cacheReadTokens"], 56, "{rows:?}");
    assert!(rows[0]["agentUsage"].get("costUsd").is_none(), "{rows:?}");

    // Partial streamed stdout + stderr preserved in agent.log.
    let log_rel = rows[0]["agentLog"].as_str().unwrap();
    let agent_log = read(p.run_dir().join(log_rel));
    assert!(agent_log.starts_with("== stdout ==\n"), "{agent_log}");
    assert!(agent_log.contains("msg_p1"), "{agent_log}");
    assert!(
        agent_log.contains("\n== stderr ==\n") && agent_log.contains("agent stderr before hang"),
        "{agent_log}"
    );

    // Budget & status expose the partial tokens, and zero work/slot-* dirs remain.
    let budget = value(p.private().join("budget.json"));
    assert_eq!(budget["inputTokens"], 12, "{budget}");
    assert_eq!(budget["agentCalls"], 1, "{budget}");
    assert!(
        p.work_slots().is_empty(),
        "leftover slots: {:?}",
        p.work_slots()
    );
}

#[test]
fn d2b_max_cost_usd_promotes_verified_win_resumes_and_rejects_codex() {
    // 1. --agent codex + max_cost_usd fails fast at startup.
    let mut codex = V011Project::new();
    codex.set("rsi", "max_cost_usd = 1.0");
    let err = err_text(codex.cmd_raw("run", &["--agent", "codex"], false));
    assert!(
        err.contains("max_cost_usd is unsupported with --agent codex"),
        "{err}"
    );

    // 2. --baseline-only -> add agent_timeout_seconds & max_cost_usd -> --resume keeps s0 fingerprint,
    // promotes Round 1 ($0.40) and Round 2 ($0.35 -> cumulative $0.75 >= $0.60, still promotes!),
    // then stops cleanly with stopReason = "max_cost_usd" before Round 3.
    let mut p = V011Project::new();
    p.set("rsi", "max_rounds = 3");
    p.set("rsi", "candidates_per_round = 1");
    p.env.push(("AGENT_MODE".into(), "cost-two-rounds".into()));
    success(p.cmd("run", &["--baseline-only"]));

    p.set("execution", "agent_timeout_seconds = 30");
    p.set("rsi", "max_cost_usd = 0.60");
    let prog_path = p.dir.join("progress.jsonl");
    success(p.cmd(
        "run",
        &["--resume", "--progress-jsonl", prog_path.to_str().unwrap()],
    ));

    let report = value(p.private().join("report.json"));
    assert_eq!(report["stopReason"], "max_cost_usd", "{report}");
    assert_eq!(report["rows"].as_array().unwrap().len(), 3, "{report}"); // baseline + 2 commits
    assert_eq!(report["agentUsage"]["agentCalls"], 2, "{report}");
    let cost = report["agentUsage"]["costUsd"].as_f64().unwrap();
    assert!((cost - 0.75).abs() < 1e-6, "{report}");
    let per_win = report["agentUsage"]["costPerWinUsd"].as_f64().unwrap();
    assert!((per_win - 0.375).abs() < 1e-6, "{report}");

    let md = read(p.dir.join("state/export/report.md"));
    assert!(md.contains("- agentUsage: $0.7500 ($0.3750/win)"), "{md}");

    // status JSON & text surface agentUsage with zero holdout leakage.
    let st_json_out = ok_stdout(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "status",
                p.dir.join("state").to_str().unwrap(),
                "--format",
                "json",
            ])
            .output()
            .unwrap(),
    );
    assert!(
        !st_json_out.contains("secret_holdout_v011"),
        "{st_json_out}"
    );
    let st: Value = serde_json::from_str(&st_json_out).unwrap();
    assert_eq!(st["stopReason"], "max_cost_usd", "{st}");
    assert_eq!(st["agentUsage"]["agentCalls"], 2, "{st}");

    let st_txt = ok_stdout(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "status",
                p.dir.join("state").to_str().unwrap(),
                "--format",
                "text",
            ])
            .output()
            .unwrap(),
    );
    assert!(
        st_txt.contains("usage:") && st_txt.contains("$0.7500"),
        "{st_txt}"
    );
    assert!(!st_txt.contains("secret_holdout_v011"), "{st_txt}");

    // progress.jsonl attempt_done events carry costUsd & tokens and zero holdout strings.
    let prog = read(&prog_path);
    assert!(!prog.contains("secret_holdout_v011"), "{prog}");
    let done_events: Vec<Value> = prog
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["event"] == "attempt_done")
        .collect();
    assert_eq!(done_events.len(), 2, "{done_events:?}");
    assert!(
        done_events[0]["costUsd"].as_f64().is_some(),
        "{done_events:?}"
    );
    assert!(
        done_events[0]["tokens"].as_u64().unwrap() > 0,
        "{done_events:?}"
    );

    // 3. Resume preserves cumulative costUsd from budget.json and stops immediately without a 3rd call.
    let mut b = value(p.private().join("budget.json"));
    b["stopReason"] = Value::Null;
    b["round"] = json!(3);
    fs::write(p.private().join("budget.json"), b.to_string()).unwrap();
    success(p.cmd("run", &["--resume"]));
    assert!(
        !p.dir.join("prompt-3.txt").exists(),
        "should not invoke a 3rd agent after cost cap"
    );
    assert_eq!(
        value(p.private().join("budget.json"))["stopReason"],
        "max_cost_usd"
    );
}

#[test]
fn d5b_sweep_slots_leaves_zero_work_slots_after_carryover_and_cost_stop() {
    let mut p = V011Project::new();
    p.set("rsi", "carry_over_on_error = true");
    p.set("rsi", "max_attempts = 2");
    p.set("rsi", "max_rounds = 2");
    p.set("rsi", "max_cost_usd = 0.25");
    p.env.push(("AGENT_MODE".into(), "carry-cost".into()));
    success(p.cmd("run", &[]));

    let rows = p.log();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "reject", "{rows:?}");
    assert_eq!(rows[1]["outcome"], "commit", "{rows:?}");
    assert_eq!(
        value(p.private().join("report.json"))["stopReason"],
        "max_cost_usd"
    );
    // Zero work/slot-* left behind, while work-host prompt.md and reports/ remain intact.
    assert!(
        p.work_slots().is_empty(),
        "leftover slots: {:?}",
        p.work_slots()
    );
    let slot0 = rows[0]["slot"].as_str().unwrap();
    assert!(
        p.private()
            .join(format!("work-host/{slot0}/attempt-1/prompt.md"))
            .is_file()
    );
    assert!(
        p.run_dir()
            .join(rows[0]["agentLog"].as_str().unwrap())
            .is_file()
    );
}

#[test]
fn d6a_mcp_sidecars_auto_wired_and_coverage_immutable_mid_run() {
    let mut p = V011Project::new();
    let metrics_file = p.dir.join("in-metrics.json");
    let cov_file = p.dir.join("in-coverage.json");
    fs::write(
        &metrics_file,
        json!({
            "schema": "repo-atlas-metrics/1",
            "profile": { "core::hot0": { "selfPct": 42.0, "totalPct": 42.0, "samples": 10 } }
        })
        .to_string(),
    )
    .unwrap();
    let cov_json = json!({
        "schema": "repo-atlas-coverage/1",
        "symbols": ["core::hot0"],
        "tests": [{ "id": "t1", "name": "Suite.ActiveCase", "symbolIndices": [0] }]
    })
    .to_string();
    fs::write(&cov_file, &cov_json).unwrap();
    p.env.push((
        "MUTATE_COVERAGE_FILE".into(),
        cov_file.to_string_lossy().into_owned(),
    ));

    success(p.cmd_raw(
        "run",
        &[
            "--agent",
            "claude",
            "--metrics",
            metrics_file.to_str().unwrap(),
            "--coverage",
            cov_file.to_str().unwrap(),
        ],
        false,
    ));

    let rows = p.log();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "commit", "{rows:?}");
    let argv = read(p.dir.join("claude-argv.log"));
    assert!(
        argv.contains("--output-format stream-json --verbose"),
        "{argv}"
    );
    let mcp: Value = serde_json::from_str(&read(p.dir.join("claude-mcp.log"))).unwrap();
    let args: Vec<&str> = mcp["mcpServers"]["repo_atlas"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(args[0], "mcp", "{args:?}");
    let m_idx = args
        .iter()
        .position(|a| *a == "--metrics")
        .expect("missing --metrics");
    let c_idx = args
        .iter()
        .position(|a| *a == "--coverage")
        .expect("missing --coverage");
    assert!(args[m_idx + 1].ends_with("metrics-input.json"), "{args:?}");
    assert!(
        args[c_idx + 1].ends_with("coverage-sidecar.json"),
        "{args:?}"
    );
    // Original coverage file was corrupted mid-run, yet private snapshot stayed intact.
    assert_eq!(read(&cov_file), "corrupted-mid-run\n");
    assert_eq!(read(p.private().join("coverage-sidecar.json")), cov_json);
}

#[test]
fn d6b_init_scaffolds_v2_protects_existing_files_and_validates_plan() {
    let base = env::temp_dir().join(format!("atlas-v011-init-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo = base.join("sample-cpp");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/main.cpp"), "int main() { return 0; }\n").unwrap();
    fs::write(
        repo.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\nproject(sample)\nenable_testing()\nfind_package(GTest)\n",
    )
    .unwrap();

    // 1. Refuse --out inside <repo>.
    let inside = repo.join("rsi");
    let err = err_text(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "init",
                repo.to_str().unwrap(),
                "--out",
                inside.to_str().unwrap(),
            ])
            .output()
            .unwrap(),
    );
    assert!(!inside.exists(), "should not write inside repo: {err}");

    // 2. Fresh CMake repo without CDB emits cdb_cmd + path_map = ["{tmp}/cdb={build_dir}"].
    let out_dir = base.join("sample-rsi");
    let stdout = ok_stdout(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "init",
                repo.to_str().unwrap(),
                "--out",
                out_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap(),
    );
    assert!(stdout.contains("atlas-harness plan"), "{stdout}");
    let toml_text = read(out_dir.join("atlas-rsi.toml"));
    assert!(toml_text.contains("cdb_cmd"), "{toml_text}");
    assert!(toml_text.contains("{tmp}/cdb={build_dir}"), "{toml_text}");
    assert!(toml_text.contains("test_format = \"junit\""), "{toml_text}");
    assert!(out_dir.join("tools/build.sh").is_file());
    assert!(out_dir.join("tools/test.sh").is_file());
    assert!(out_dir.join("tools/measure.sh").is_file());

    // 3. Re-running init refuses overwrite; deleting only TOML still protects tools/build.sh.
    let _ = err_text(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "init",
                repo.to_str().unwrap(),
                "--out",
                out_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap(),
    );
    fs::remove_file(out_dir.join("atlas-rsi.toml")).unwrap();
    let err2 = err_text(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "init",
                repo.to_str().unwrap(),
                "--out",
                out_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap(),
    );
    assert!(
        err2.contains("build.sh") && !out_dir.join("atlas-rsi.toml").exists(),
        "{err2}"
    );

    // 4. Existing CDB branch emits absolute compile_commands + path_map = ["<abs_repo>={workspace}"].
    fs::create_dir_all(repo.join("build")).unwrap();
    fs::write(repo.join("build/compile_commands.json"), "[]").unwrap();
    let out_cdb = base.join("sample-cdb-rsi");
    success(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "init",
                repo.to_str().unwrap(),
                "--out",
                out_cdb.to_str().unwrap(),
            ])
            .output()
            .unwrap(),
    );
    let cdb_toml = read(out_cdb.join("atlas-rsi.toml"));
    assert!(cdb_toml.contains("compile_commands ="), "{cdb_toml}");
    assert!(cdb_toml.contains("={workspace}"), "{cdb_toml}");

    #[cfg(unix)]
    {
        let plan_out = Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .args([
                "plan",
                repo.to_str().unwrap(),
                "--config",
                out_cdb.join("atlas-rsi.toml").to_str().unwrap(),
                "--format",
                "json",
                "--check-execution",
            ])
            .output()
            .unwrap();
        let plan: Value = serde_json::from_slice(&plan_out.stdout)
            .unwrap_or_else(|_| panic!("{}", text(&plan_out)));
        assert_eq!(plan["readiness"]["cdb"]["status"], "pass", "{plan}");
        assert_eq!(plan["readiness"]["sandbox"]["status"], "pass", "{plan}");
    }

    let _ = fs::remove_dir_all(&base);
}
