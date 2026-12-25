//! End-to-end tests for v0.10.0 atlas-harness throughput and RSI yield improvements:
//! compiler_cache_dir (+ clean final_verify, redaction, preflight, real ccache on Unix),
//! fast_test ({selected_tests_file}/{selected_tests_regex}, empty skip, non-timeout taint,
//! baseline-only resume), build_concurrency + mpsc determinism, carry_over_on_error (build,
//! fast_test, exit-code tests, exclusions, cumulative max_changed_loc), reprofile_on_promote
//! (+ crash-before-budget-advance resume & no-profile no-op), and externalCallees end-to-end.
use super::v057_rsi::{exe, failure, read, success, text, value};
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
    log("control.log", &args.join(" "));
    let status = real().args(args).status().unwrap();
    exit(status.code().unwrap());
}
fn main() {
    let mut a: Vec<String> = env::args().collect();
    let stem = |p: &str| Path::new(p).file_stem().unwrap().to_str().unwrap().to_owned();
    if stem(&a[0]) == "repo-atlas" {
        return control(&a[1..]);
    }
    if a[1] == "launch" {
        if stem(&a[3]) != "fixture" {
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
            let (_, mut file) = next_numbered("prompt-", ".txt");
            file.write_all(prompt.as_bytes()).unwrap();
            let first = prompt.lines().next().unwrap_or("");
            let target = sources[usize::from(first.contains("other.cc") || first.contains("hot1"))];
            let mode = env::var("AGENT_MODE").unwrap_or_else(|_| "normal".into());
            match mode.as_str() {
                "normal" => {
                    let code = read(target) + " // gain\n";
                    fs::write(target, code).unwrap();
                }
                "delay-arm0" => {
                    if target == sources[0] {
                        thread::sleep(Duration::from_millis(450));
                    }
                    let code = read(target) + " // fail-test\n";
                    fs::write(target, code).unwrap();
                }
                "fix-build" => {
                    let code = read(target);
                    if prompt.contains("BROKEN_BUILD_MARKER") {
                        assert!(code.contains("// break-build"), "missing carried edit: {code}");
                        fs::write(target, code.replace("// break-build", "// gain")).unwrap();
                    } else {
                        fs::write(target, code + "\n// break-build\n").unwrap();
                    }
                }
                "fix-fast-test" => {
                    let code = read(target);
                    if prompt.contains("test_timed_out") {
                        assert!(code.contains("// break-fast"), "missing carried edit: {code}");
                        fs::write(target, code.replace("// break-fast", "// gain")).unwrap();
                    } else {
                        fs::write(target, code + "\n// break-fast\n").unwrap();
                    }
                }
                "fix-exit-test" => {
                    let code = read(target);
                    if prompt.contains("expected 42") {
                        assert!(code.contains("// break-test"), "missing carried edit: {code}");
                        fs::write(target, code.replace("// break-test", "")).unwrap();
                    } else {
                        fs::write(target, code + "\n// gain // break-test\n").unwrap();
                    }
                }
                "holdout-err" => {
                    let code = read(target);
                    assert!(
                        !prompt.contains("secretcase"),
                        "holdout leaked into prompt: {prompt}"
                    );
                    if fixture("holdout-attempt1").exists() {
                        assert!(
                            !code.contains("// break-holdout-msg"),
                            "scrubbed holdout error must start clean: {code}"
                        );
                        fs::write(target, code + "\n// gain\n").unwrap();
                    } else {
                        fs::write(fixture("holdout-attempt1"), "1").unwrap();
                        fs::write(target, code + "\n// break-holdout-msg\n").unwrap();
                    }
                }
                "freeze-ro" => {
                    if fixture("ro-attempt1").exists() {
                        let code = read(target);
                        assert!(
                            !code.contains("// temp-edit"),
                            "freeze violation must not carry over: {code}"
                        );
                        fs::write(target, code + "\n// gain\n").unwrap();
                    } else {
                        fs::write(fixture("ro-attempt1"), "1").unwrap();
                        let code = read(target);
                        fs::write(target, code + "\n// temp-edit\n").unwrap();
                        let ro = Path::new("product/ro.cc");
                        let mut perm = ro.metadata().unwrap().permissions();
                        perm.set_readonly(false);
                        fs::set_permissions(ro, perm).unwrap();
                        fs::write(ro, "int ro() { return 2; }\n").unwrap();
                    }
                }
                "timeout-build" => {
                    if fixture("to-attempt1").exists() {
                        let code = read(target);
                        assert!(
                            !code.contains("// slow-build"),
                            "timeout must start clean: {code}"
                        );
                        fs::write(target, code + "\n// gain\n").unwrap();
                    } else {
                        fs::write(fixture("to-attempt1"), "1").unwrap();
                        let code = read(target);
                        fs::write(target, code + "\n// slow-build\n").unwrap();
                    }
                }
                "cum-loc" => {
                    let code = read(target);
                    if prompt.contains("BROKEN_BUILD_MARKER") {
                        assert!(code.contains("// break-build"), "missing carried edit: {code}");
                        let extra = "\n// a1\n// a2\n// a3\n// a4\n";
                        fs::write(
                            target,
                            code.replace("// break-build", "// gain") + extra,
                        )
                        .unwrap();
                    } else {
                        let extra = "\n// b1\n// b2\n// b3\n// break-build\n";
                        fs::write(target, code + extra).unwrap();
                    }
                }
                "always-break-fast" => {
                    let code = read(target);
                    fs::write(target, code + "\n// break-fast\n").unwrap();
                }
                other => panic!("unknown AGENT_MODE={other}"),
            }
        }
        "build" => {
            let out_bin = Path::new(&a[2]);
            let work_dir = out_bin.parent().unwrap().parent().unwrap();
            let cdir = env::var("CCACHE_DIR").unwrap_or_default();
            let basedir = env::var("CCACHE_BASEDIR").unwrap_or_default();
            let nohash = env::var("CCACHE_NOHASHDIR").unwrap_or_default();
            let disable = env::var("CCACHE_DISABLE").unwrap_or_default();
            log(
                "build-env.log",
                &format!(
                    "work={} CCACHE_DIR={} CCACHE_BASEDIR={} CCACHE_NOHASHDIR={} CCACHE_DISABLE={}",
                    work_dir.display(),
                    cdir,
                    basedir,
                    nohash,
                    disable
                ),
            );
            if env::var("CONCURRENCY_TRACK").is_ok_and(|v| v == "1") {
                let lock = fixture(&format!("active-{}.lock", std::process::id()));
                fs::write(&lock, "1").unwrap();
                let count = fs::read_dir(fixture("."))
                    .unwrap()
                    .filter_map(Result::ok)
                    .filter(|e| {
                        let n = e.file_name();
                        let s = n.to_string_lossy();
                        s.starts_with("active-") && s.ends_with(".lock")
                    })
                    .count();
                log("active-builds.log", &count.to_string());
                thread::sleep(Duration::from_millis(250));
                let _ = fs::remove_file(&lock);
            }
            if sources.iter().any(|s| read(s).contains("// slow-build")) {
                thread::sleep(Duration::from_secs(10));
            }
            if sources.iter().any(|s| read(s).contains("// break-build")) {
                eprintln!("error: BROKEN_BUILD_MARKER in hot0");
                exit(4);
            }
            if sources
                .iter()
                .any(|s| read(s).contains("// break-holdout-msg"))
            {
                eprintln!("build error mentioning secretcase failed");
                exit(4);
            }
            let gains: usize = sources
                .iter()
                .map(|s| read(s).matches("// gain").count())
                .sum();
            fs::write(out_bin, (100 - 20 * gains).to_string()).unwrap();
        }
        "fast-test" => {
            let args = a[2..].join(" | ");
            let mut file_body = String::new();
            for arg in &a[2..] {
                if Path::new(arg).is_file() {
                    file_body = read(arg).replace('\n', ",");
                }
            }
            log("fast-test.log", &format!("args=[{args}] file=[{file_body}]"));
            if sources.iter().any(|s| read(s).contains("// break-fast")) {
                eprintln!("FAILED test_timed_out: assertion failed");
                exit(9);
            }
            exit(0);
        }
        "test" => {
            if sources.iter().any(|s| read(s).contains("// fail-test")) {
                if a[2] != "-" {
                    fs::write(&a[2], r#"{"tests":[{"name":"T","status":"fail"}]}"#).unwrap();
                }
                eprintln!("unit test T failed");
                exit(1);
            }
            if sources.iter().any(|s| read(s).contains("// break-test")) {
                eprintln!("assertion failed: expected 42");
                exit(7);
            }
            if a[2] != "-" {
                fs::write(&a[2], r#"{"tests":[{"name":"T","status":"pass"}]}"#).unwrap();
            }
            exit(0);
        }
        "oracle" => fs::write(&a[2], "ok").unwrap(),
        "measure" => {
            log("measure.log", &a[2..].join(" "));
            let cost = read(&a[2]);
            fs::write(&a[3], "ok").unwrap();
            let metrics = format!(r#"{{"time_wall_clock":{cost},"instructions":{cost}}}"#);
            fs::write(&a[4], metrics).unwrap();
        }
        "profile" => {
            let (n, _) = next_numbered("profile-call-", ".mark");
            log("profile.log", &format!("call={n} out={}", a[2]));
            if env::var("PROFILE_FAIL_ON")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                == Some(n)
            {
                eprintln!("simulated profile failure on call {n}");
                exit(8);
            }
            let src = fixture(&format!("profile-{n}.folded"));
            let chosen = if src.is_file() {
                src
            } else {
                fixture("profile-1.folded")
            };
            fs::copy(chosen, &a[2]).unwrap();
        }
        _ => panic!("unexpected fixture command: {a:?}"),
    }
}
"###;

const CONFIG: &str = r#"
version = 2
[vcs]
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
test = ["@T", "test", "{test_report}"]
test_format = "json"
benchmark = ["@T", "measure", "{bin}", "{out}", "{measure_out}"]
command_timeout_seconds = 60
[rsi]
max_rounds = 1
candidates_per_round = 1
[gate]
ab_pairs = 6
[output]
directory = "@D/export"
[[workloads]]
name = "train"
cmd = '"@T" oracle "{out}"'
oracle = "file-equal"
"#;

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

struct PerfProject {
    dir: PathBuf,
    config: String,
    env: Vec<(&'static str, String)>,
}

impl PerfProject {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        static TOOL_BIN: OnceLock<Vec<u8>> = OnceLock::new();
        let raw = env::temp_dir().join(format!(
            "v010-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for sub in ["bin", "home", "src/product/core"] {
            fs::create_dir_all(raw.join(sub)).unwrap();
        }
        let dir = PathBuf::from(
            raw.canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
                .trim_start_matches(r"\\?\"),
        );
        let tool = TOOL_BIN.get_or_init(|| {
            let (src, bin) = (dir.join("v010_tool.rs"), dir.join(exe("v010_tool")));
            fs::write(&src, TOOL).unwrap();
            let mut c = Command::new("rustc");
            success(
                c.arg("--edition=2024")
                    .arg(src)
                    .arg("-o")
                    .arg(&bin)
                    .output()
                    .unwrap(),
            );
            fs::read(bin).unwrap()
        });
        for name in ["fixture", "repo-atlas"] {
            let path = dir.join("bin").join(exe(name));
            fs::write(&path, tool).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let mut entries = vec![];
        for (i, name) in ["a.cc", "other.cc"].iter().enumerate() {
            let main = if i == 0 {
                "\nint main() { return hot0(3); }"
            } else {
                ""
            };
            let code = format!(
                "int sum{i}(int n) {{\n  int s=0;\n  for(int j=0;j<n;j++) s+=j;\n  return s;\n}}\n\
                 int hot{i}(int n) {{\n  int v=0;\n  for(int i=0;i<n;i++) v+=sum{i}(i);\n  return v;\n}}{main}\n"
            );
            let file = dir.join("src/product/core").join(name);
            fs::write(&file, code).unwrap();
            entries.push(json!({
                "directory": slash(&dir.join("src")),
                "file": slash(&file),
                "arguments": ["clang++", "-c", slash(&file)],
            }));
        }
        // Read-only sibling file outside editable `core/`.
        let ro = dir.join("src/product/ro.cc");
        fs::write(&ro, "int ro() { return 1; }\n").unwrap();
        entries.push(json!({
            "directory": slash(&dir.join("src")),
            "file": slash(&ro),
            "arguments": ["clang++", "-c", slash(&ro)],
        }));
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

    fn tool(&self, args: &str) -> String {
        let bin = slash(&self.dir.join("bin").join(exe("fixture")));
        let args = args.split(' ').map(|a| format!(", \"{a}\""));
        format!("[\"{bin}\"{}]", args.collect::<String>())
    }

    fn cmd(&self, action: &str, args: &[&str]) -> Output {
        let sep = if cfg!(windows) { r"}\\" } else { "}/" };
        fs::write(self.dir.join("cfg.toml"), self.config.replace("}/", sep)).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
        c.current_dir(&self.dir).arg(action).arg("src");
        c.args(["--config", "cfg.toml"]).args(args);
        if action == "run" {
            if !args.contains(&"--baseline-only") {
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

    fn plan(&self, args: &[&str]) -> Value {
        let out = self.cmd("plan", &[&["--format", "json"], args].concat());
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)))
    }

    fn run_dir(&self) -> PathBuf {
        let runs = fs::read_dir(self.dir.join("state/runs")).unwrap();
        runs.map(|e| e.unwrap().path()).max().unwrap()
    }

    fn private(&self) -> PathBuf {
        self.run_dir().join("private")
    }

    fn log(&self) -> Vec<Value> {
        let log = read(self.private().join("log.jsonl"));
        log.lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|r| r["outcome"] != "baseline")
            .collect()
    }

    fn prompts(&self) -> Vec<String> {
        let mut out = Vec::new();
        for n in 1.. {
            let p = self.dir.join(format!("prompt-{n}.txt"));
            if !p.is_file() {
                break;
            }
            out.push(read(p));
        }
        out
    }

    /// Runs `repo-atlas` (the real control binary) in `self.dir`.
    fn real_cli(&self, args: &[&str]) -> String {
        let mut c = Command::new(super::p4_rsi::control());
        if env::var("LIBCLANG_PATH").is_ok_and(|p| p.contains("bitefoundry")) {
            c.env_remove("LIBCLANG_PATH");
        }
        let out = c.current_dir(&self.dir).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    /// Generates a valid `repo-atlas-coverage/1` sidecar mapping `unit_hot0` and `unit_hot0_extra`
    /// to `hot0` using the S0 atlas.
    fn write_hot0_coverage(&self) -> PathBuf {
        let atlas = self.private().join("snapshots/s0/base.json");
        let raw = json!({
            "tests": [
                {"id": "unit_hot0", "functions": [{"file": "core/a.cc", "function": "hot0", "count": 1}]},
                {"id": "unit_hot0_extra", "functions": [{"file": "core/a.cc", "function": "hot0", "count": 1}]}
            ]
        });
        fs::write(self.dir.join("raw-cov.json"), raw.to_string()).unwrap();
        let cov_out = self.dir.join("cov.json");
        self.real_cli(&[
            "ingest-coverage",
            atlas.to_str().unwrap(),
            "--input",
            "raw-cov.json",
            "-o",
            cov_out.to_str().unwrap(),
        ]);
        cov_out
    }
}

#[test]
fn compiler_cache_dir_wires_env_override_clean_final_verify_redaction_and_preflight() {
    let mut p = PerfProject::new();
    // Relative path resolves against cfg.toml directory (`p.dir/ccache-store`).
    p.set("execution", "compiler_cache_dir = \"ccache-store\"");
    p.set(
        "execution",
        &format!(
            "fast_test = {}",
            p.tool("fast-test {selected_tests_file} {selected_tests_regex}")
        ),
    );
    p.set("execution.env", "CCACHE_NOHASHDIR = \"user_override\"");
    p.set("gate", "final_verify = true");

    // 1. plan --check-execution --redact exposes readiness.fastTest, masks compiler_cache_dir,
    //    and preserves {selected_tests_file}/{selected_tests_regex} placeholders.
    let plan = p.plan(&["--check-execution", "--redact"]);
    assert_eq!(plan["readiness"]["sandbox"]["status"], "pass", "{plan}");
    assert_eq!(plan["readiness"]["fastTest"]["status"], "pass", "{plan}");
    let plan_text = plan.to_string();
    assert!(!plan_text.contains("ccache-store"), "{plan_text}");
    assert!(plan_text.contains("{selected_tests_file}"), "{plan_text}");
    assert!(plan_text.contains("{selected_tests_regex}"), "{plan_text}");

    // 2. Full run with final_verify: S0 + candidate build get CCACHE_DIR, CCACHE_BASEDIR=s.work,
    //    and user CCACHE_NOHASHDIR override; final_verify builds cleanly WITHOUT CCACHE_DIR/BASEDIR.
    success(p.cmd("run", &[]));
    let cache_dir = p.dir.join("ccache-store");
    assert!(cache_dir.is_dir());
    let lines: Vec<String> = read(p.dir.join("build-env.log"))
        .lines()
        .map(str::to_owned)
        .collect();
    // S0 + 1 candidate + 2 final_verify clean builds (s0 & final) = 4 builds.
    assert_eq!(lines.len(), 4, "{lines:?}");
    let expected_cdir = format!("CCACHE_DIR={}", cache_dir.display());
    for cached in &lines[0..2] {
        assert!(cached.contains(&expected_cdir), "{cached}");
        assert!(
            cached.contains("CCACHE_NOHASHDIR=user_override"),
            "{cached}"
        );
        // CCACHE_BASEDIR must equal the slot work directory (`work=...`).
        let work = cached
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix("work="))
            .unwrap();
        assert!(
            cached.contains(&format!("CCACHE_BASEDIR={work}")),
            "{cached}"
        );
        assert!(cached.ends_with("CCACHE_DISABLE="), "{cached}");
    }
    for clean in &lines[2..4] {
        assert!(clean.contains("CCACHE_DIR= "), "{clean}");
        assert!(clean.contains("CCACHE_BASEDIR= "), "{clean}");
        assert!(clean.contains("CCACHE_NOHASHDIR=user_override"), "{clean}");
        assert!(clean.ends_with("CCACHE_DISABLE=1"), "{clean}");
    }
    // Streaming finish exported a valid report and non-empty accepted.patch.
    let patch = read(p.dir.join("export/accepted.patch"));
    assert!(
        patch.contains("product/core/a.cc") && patch.contains("// gain"),
        "{patch}"
    );
    let changes = value(p.dir.join("export/changes.json"));
    assert_eq!(changes.as_array().unwrap().len(), 1, "{changes}");

    // 3. Preflight refuses compiler_cache_dir pointing at $HOME or state/runs.
    for bad_rel in ["home", "state/runs"] {
        let mut bad = PerfProject::new();
        let bad_cache = slash(&bad.dir.join(bad_rel));
        bad.set(
            "execution",
            &format!("compiler_cache_dir = \"{bad_cache}\""),
        );
        let plan = bad.plan(&["--check-execution"]);
        assert_eq!(
            plan["readiness"]["sandbox"]["status"], "fail",
            "{bad_rel}: {plan}"
        );
        failure(bad.cmd("run", &[]), "compiler_cache_dir");
    }
}

#[test]
fn fast_test_rejects_before_benchmark_skips_when_empty_and_resumes_from_baseline_only() {
    // 1. --baseline-only with NO fast_test, then enable fast_test on --resume without re-running S0.
    let mut p = PerfProject::new();
    success(p.cmd("run", &["--baseline-only"]));
    let s0_builds_before = read(p.dir.join("build-env.log")).lines().count();
    assert_eq!(s0_builds_before, 1);

    // Build coverage sidecar for hot0 and pass it via --coverage (not in s0_config when added? Wait:
    // coverage sidecar is in fingerprint if set at S0, so test --baseline-only resume cleanly with
    // fast_test using static smoke OR verify coverage-backed fast_test in part 2 below).
    let cov = p.write_hot0_coverage();
    p.set(
        "execution",
        &format!("fast_test = {}", p.tool("fast-test {selected_tests_file}")),
    );
    p.set("rsi", "build_concurrency = 1");
    p.set("rsi", "carry_over_on_error = false");
    p.set("rsi", "reprofile_on_promote = false");
    // Empty selected_tests (no coverage sidecar on this run) -> fast_test with {selected_tests_file}
    // skips cleanly, S0 is NOT re-run, and candidate commits!
    success(p.cmd("run", &["--resume"]));
    let builds_after = read(p.dir.join("build-env.log")).lines().count();
    assert_eq!(
        builds_after, 2,
        "S0 must not re-run when enabling fast_test on --resume"
    );
    assert!(
        !p.dir.join("fast-test.log").exists(),
        "empty selected_tests must skip fast_test"
    );
    assert_eq!(p.log()[0]["outcome"], "commit");

    // 2. With coverage sidecar mapping hot0 -> unit_hot0, unit_hot0_extra:
    //    fast_test with BOTH {selected_tests_file} and {selected_tests_regex} runs BEFORE benchmark,
    //    rejects broken patch without benchmarking, and non-timeout output mentioning "timed out"
    //    does NOT falsely set tainted=true.
    let mut p2 = PerfProject::new();
    let cov_dst = p2.dir.join("cov.json");
    fs::copy(&cov, &cov_dst).unwrap();
    p2.set("rsi", &format!("coverage = \"{}\"", slash(&cov_dst)));
    p2.set(
        "execution",
        &format!(
            "fast_test = {}",
            p2.tool("fast-test {selected_tests_file} {selected_tests_regex}")
        ),
    );
    p2.env = vec![("AGENT_MODE", "always-break-fast".into())];
    let progress = p2.dir.join("progress.jsonl");
    success(p2.cmd("run", &["--progress-jsonl", progress.to_str().unwrap()]));
    let log = p2.log();
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["outcome"], "reject");
    assert!(
        log[0]["workloads"].is_null(),
        "benchmark must not run after fast_test fail: {}",
        log[0]
    );
    let reason = log[0]["reason"].as_str().unwrap();
    assert!(reason.starts_with("fast_test "), "{reason}");
    assert!(reason.contains("test_timed_out"), "{reason}");
    assert_eq!(
        log[0]["tainted"], false,
        "non-timeout fast_test mentioning 'timed out' must not taint slot: {}",
        log[0]
    );
    let ft_log = read(p2.dir.join("fast-test.log"));
    assert!(ft_log.contains("unit_hot0"), "{ft_log}");
    assert!(ft_log.contains("unit_hot0_extra"), "{ft_log}");
    assert!(
        ft_log.contains("^(unit_hot0|unit_hot0_extra)$")
            || ft_log.contains("^(unit_hot0_extra|unit_hot0)$"),
        "{ft_log}"
    );
    // Progress emitted attempt_stage = "fast_test".
    let prog = read(&progress);
    assert!(prog.contains("\"stage\":\"fast_test\""), "{prog}");
}

#[test]
fn build_concurrency_limits_parallel_builds_and_keeps_slot_log_order() {
    let mut p = PerfProject::new();
    p.set("rsi", "beam_width = 2");
    p.set("rsi", "build_concurrency = 1");
    p.set("rsi", "candidates_per_round = 2");
    p.env = vec![
        ("AGENT_MODE", "delay-arm0".into()),
        ("CONCURRENCY_TRACK", "1".into()),
    ];
    success(p.cmd("run", &[]));
    let max_active = read(p.dir.join("active-builds.log"))
        .lines()
        .map(|l| l.trim().parse::<usize>().unwrap())
        .max()
        .unwrap();
    assert_eq!(
        max_active, 1,
        "build_concurrency=1 must never run >1 build at once"
    );

    let log = p.log();
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(
        log[0]["slot"].as_str().unwrap().starts_with("slot-0-"),
        "slot-0 must flush before slot-1 even when arm 1 finishes first: {log:?}"
    );
    assert!(
        log[1]["slot"].as_str().unwrap().starts_with("slot-1-"),
        "{log:?}"
    );
}

#[test]
fn carry_over_on_error_recovers_build_fast_test_and_exit_code_tests() {
    // (a) Build failure -> carried into clean slot -> fixed and promoted on attempt 2.
    {
        let mut p = PerfProject::new();
        p.set("rsi", "max_attempts = 2");
        p.set("rsi", "carry_over_on_error = true");
        p.env = vec![("AGENT_MODE", "fix-build".into())];
        success(p.cmd("run", &[]));
        let log = p.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0]["outcome"], "reject");
        assert_eq!(log[1]["outcome"], "commit");
        let prompts = p.prompts();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].contains("BROKEN_BUILD_MARKER"), "{}", prompts[1]);
    }

    // (b) fast_test failure (even containing "timed out" in test name) -> carried over -> promoted.
    {
        let mut p = PerfProject::new();
        p.set("rsi", "max_attempts = 2");
        p.set("rsi", "carry_over_on_error = true");
        p.set(
            "execution",
            &format!("fast_test = {}", p.tool("fast-test smoke")),
        );
        p.env = vec![("AGENT_MODE", "fix-fast-test".into())];
        success(p.cmd("run", &[]));
        let log = p.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0]["outcome"], "reject");
        assert_eq!(log[0]["tainted"], false);
        assert_eq!(log[1]["outcome"], "commit");
        let prompts = p.prompts();
        assert!(prompts[1].contains("test_timed_out"), "{}", prompts[1]);
    }

    // (c) Full tests failure with test_format = "exit-code" -> stderr tail carried over -> promoted.
    {
        let mut p = PerfProject::new();
        p.config = p
            .config
            .replace("test_format = \"json\"", "test_format = \"exit-code\"")
            .replace("\"{test_report}\"", "\"-\"");
        p.set("rsi", "max_attempts = 2");
        p.set("rsi", "carry_over_on_error = true");
        p.env = vec![("AGENT_MODE", "fix-exit-test".into())];
        success(p.cmd("run", &[]));
        let log = p.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0]["outcome"], "reject");
        assert_eq!(log[1]["outcome"], "commit");
        let prompts = p.prompts();
        assert!(prompts[1].contains("expected 42"), "{}", prompts[1]);
    }
}

#[test]
fn carry_over_on_error_respects_exclusions_and_cumulative_loc_limit() {
    // (a) Timeout starts attempt 2 clean (agent asserts "// slow-build" is absent).
    {
        let mut p = PerfProject::new();
        p.config = p.config.replace(
            "command_timeout_seconds = 60",
            "command_timeout_seconds = 1",
        );
        p.set("rsi", "max_attempts = 2");
        p.set("rsi", "carry_over_on_error = true");
        p.env = vec![("AGENT_MODE", "timeout-build".into())];
        success(p.cmd("run", &[]));
        let log = p.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0]["outcome"], "reject");
        assert_eq!(log[0]["tainted"], true);
        assert_eq!(log[1]["outcome"], "commit");
    }

    // (b) freeze read-only violation starts attempt 2 clean.
    {
        let mut p = PerfProject::new();
        p.set("rsi", "max_attempts = 2");
        p.set("rsi", "carry_over_on_error = true");
        p.env = vec![("AGENT_MODE", "freeze-ro".into())];
        success(p.cmd("run", &[]));
        let log = p.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0]["outcome"], "reject");
        assert_eq!(log[1]["outcome"], "commit");
    }

    // (c) Error mentioning a holdout name is scrubbed and does NOT carry over or leak.
    {
        let mut p = PerfProject::new();
        let train = p.config[p.config.find("[[workloads]]").unwrap()..].to_owned();
        p.config += &train.replace("\"train\"", "\"secretcase\"\nholdout = true");
        p.set("rsi", "max_attempts = 2");
        p.set("rsi", "carry_over_on_error = true");
        p.env = vec![("AGENT_MODE", "holdout-err".into())];
        success(p.cmd("run", &[]));
        let log = p.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0]["outcome"], "reject");
        assert_eq!(log[1]["outcome"], "commit");
        for prompt in p.prompts() {
            assert!(!prompt.contains("secretcase"), "{prompt}");
        }
    }

    // (d) max_changed_loc counts cumulatively across carried-over attempts.
    {
        let mut p = PerfProject::new();
        p.set("rsi", "max_attempts = 2");
        p.set("rsi", "carry_over_on_error = true");
        p.set("gate.complexity", "max_changed_loc = 5");
        p.env = vec![("AGENT_MODE", "cum-loc".into())];
        success(p.cmd("run", &[]));
        let log = p.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0]["outcome"], "reject");
        assert_eq!(log[1]["outcome"], "reject");
        assert!(
            log[1]["reason"]
                .as_str()
                .unwrap()
                .contains("max_changed_loc"),
            "{}",
            log[1]
        );
    }
}

#[test]
fn reprofile_on_promote_advances_round_handles_crash_resume_and_noops_without_profile() {
    // (a) With profile.cpu_cmd + reprofile_on_promote = true:
    //     Round 1 promotes hot0, skips group 2 (hot1), and enters Round 2 with fresh profile + ProfileDiff.
    //     Also exercises crash-before-budget-advance --resume.
    {
        let mut p = PerfProject::new();
        fs::write(
            p.dir.join("profile-1.folded"),
            "main;hot0 80\nmain;hot1 20\n",
        )
        .unwrap();
        fs::write(
            p.dir.join("profile-2.folded"),
            "main;hot0 10\nmain;hot1 90\n",
        )
        .unwrap();
        p.set("rsi", "max_rounds = 2");
        p.set("rsi", "candidates_per_round = 2");
        p.set("rsi", "beam_width = 1");
        p.set("rsi", "reprofile_on_promote = true");
        p.set(
            "profile",
            &format!("cpu_cmd = [{}]", p.tool("profile {profile_out}")),
        );
        // Fail on round 2's profile call to stop cleanly right after round 1 promoted hot0.
        p.env = vec![("PROFILE_FAIL_ON", "2".into())];
        failure(p.cmd("run", &[]), "simulated profile failure");

        // Verify round 1 promoted hot0 and skipped hot1.
        let r1_log = p.log();
        assert_eq!(r1_log.len(), 1, "{r1_log:?}");
        assert_eq!(r1_log[0]["round"], 1);
        assert_eq!(r1_log[0]["outcome"], "commit");

        // Simulate crash right after round 1 promotion BEFORE budget.json advanced to round 2.
        let budget_path = p.private().join("budget.json");
        let mut budget = value(&budget_path);
        budget["round"] = json!(1);
        fs::write(&budget_path, budget.to_string()).unwrap();
        // Reset profile call counter to 1 so the resumed round 2 loads profile-2.folded.
        let _ = fs::remove_file(p.dir.join("profile-call-2.mark"));
        p.env.clear();

        success(p.cmd("run", &["--resume"]));
        let log = p.log();
        let r1_rows: Vec<&Value> = log.iter().filter(|r| r["round"] == 1).collect();
        let r2_rows: Vec<&Value> = log.iter().filter(|r| r["round"] == 2).collect();
        assert_eq!(
            r1_rows.len(),
            1,
            "stale round-1 group 2 must be skipped on resume: {log:?}"
        );
        assert!(
            r2_rows
                .iter()
                .any(|r| r["candidate"]["id"] == "core::hot1" && r["outcome"] == "commit"),
            "round 2 must promote hot1 from refreshed profile: {log:?}"
        );
        let prompts = p.prompts();
        assert!(prompts.len() >= 2);
        assert!(
            prompts[1].contains("## Profile shift since previous round"),
            "round 2 prompt must include ProfileDiff: {}",
            prompts[1]
        );
    }

    // (b) Without profile commands, reprofile_on_promote = true is a no-op:
    //     both groups run in round 1.
    {
        let mut p = PerfProject::new();
        p.set("rsi", "max_rounds = 2");
        p.set("rsi", "candidates_per_round = 2");
        p.set("rsi", "beam_width = 1");
        p.set("rsi", "reprofile_on_promote = true");
        success(p.cmd("run", &[]));
        let log = p.log();
        let r1_count = log.iter().filter(|r| r["round"] == 1).count();
        assert_eq!(
            r1_count, 2,
            "without profile config, reprofile_on_promote must not skip group 2: {log:?}"
        );
    }
}

#[test]
fn external_callees_flow_from_ingest_profile_through_triage_brief_and_context_prompt() {
    let mut p = PerfProject::new();
    // Profile has 4 external leaves under hot0 so Top-3 truncation & ordering are exercised end-to-end.
    fs::write(
        p.dir.join("profile-1.folded"),
        "main;hot0;std::vector<int>::push_back 40\n\
         main;hot0;memcpy 30\n\
         main;hot0;malloc 20\n\
         main;hot0;rare_fourth 5\n\
         main;hot0 5\n",
    )
    .unwrap();
    p.set(
        "profile",
        &format!("cpu_cmd = [{}]", p.tool("profile {profile_out}")),
    );
    success(p.cmd("run", &[]));

    // 1. Verify ingested metrics sidecar has Top-3 externalCallees on hot0 and drops the 4th.
    let metrics_path = p.private().join("metrics-1.json");
    let metrics = value(&metrics_path);
    let hot0 = metrics["profile"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(k, _)| k.contains("hot0"))
        .map(|(_, v)| v)
        .expect("hot0 profile entry");
    let callees = hot0["externalCallees"].as_array().unwrap();
    assert_eq!(callees.len(), 3, "{hot0}");
    let syms: Vec<&str> = callees
        .iter()
        .map(|c| c["symbol"].as_str().unwrap())
        .collect();
    assert_eq!(syms, ["std::vector::push_back", "memcpy", "malloc"]);

    // 2. Verify `atlas-harness triage --mode perf --metrics ... --brief` exposes `(via ...)` in evidence.
    let atlas = p.private().join("snapshots/s0/base.json");
    let out = Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
        .current_dir(&p.dir)
        .args([
            "triage",
            atlas.to_str().unwrap(),
            "--mode",
            "perf",
            "--metrics",
            metrics_path.to_str().unwrap(),
            "--brief",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let triage: Value = serde_json::from_slice(&out.stdout).unwrap();
    let cand = triage
        .as_array()
        .unwrap_or_else(|| panic!("expected triage array: {triage}"))
        .iter()
        .find(|c| c["id"].as_str().unwrap().contains("hot0"))
        .expect("hot0 candidate");
    let evidence = cand["brief"]["evidence"].to_string();
    assert!(evidence.contains("via "), "{evidence}");
    assert!(evidence.contains("std::vector::push_back"), "{evidence}");
    assert!(evidence.contains("memcpy"), "{evidence}");
    assert!(evidence.contains("malloc"), "{evidence}");
    assert!(!evidence.contains("rare_fourth"), "{evidence}");

    // 3. Verify the agent context prompt also exposes `(via ...)` with Top-3 symbols.
    let prompts = p.prompts();
    assert!(!prompts.is_empty());
    assert!(
        prompts[0].contains("(via `std::vector::push_back`"),
        "{}",
        prompts[0]
    );
    assert!(prompts[0].contains("`memcpy`"), "{}", prompts[0]);
    assert!(prompts[0].contains("`malloc`"), "{}", prompts[0]);
    assert!(!prompts[0].contains("rare_fourth"), "{}", prompts[0]);
}

#[cfg(unix)]
#[test]
fn compiler_cache_dir_real_ccache_hits_across_candidate_slots() {
    let has = |bin: &str| {
        Command::new(bin)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let compiler = ["cc", "gcc", "clang"].into_iter().find(|c| has(c));
    if !has("ccache") || compiler.is_none() {
        eprintln!("skipping real ccache E2E: ccache or C compiler unavailable");
        return;
    }
    let cc = compiler.unwrap();
    let mut p = PerfProject::new();
    // Create a shared C file that stays unmodified across two candidate slots, plus editable a.cc.
    let shared_c = p.dir.join("src/product/shared.c");
    fs::write(&shared_c, "int shared_val(int x) { return x * 3 + 1; }\n").unwrap();
    let mut cdb: Vec<Value> =
        serde_json::from_str(&read(p.dir.join("compile_commands.json"))).unwrap();
    cdb.push(json!({
        "directory": slash(&p.dir.join("src")),
        "file": slash(&shared_c),
        "arguments": ["clang", "-c", slash(&shared_c)],
    }));
    fs::write(p.dir.join("compile_commands.json"), json!(cdb).to_string()).unwrap();

    // Real ccache build script: compiles shared.c out-of-source from build_dir (`cd "$2"`),
    // exercising S0 -> candidate slot-1 cache reuse under CCACHE_BASEDIR = s.work.
    let build_sh = p.dir.join("bin/ccache-build.sh");
    fs::write(
        &build_sh,
        format!(
            "#!/bin/sh\nset -eu\n\
             cd \"$2\"\n\
             ccache {cc} -O2 -c \"$1/product/shared.c\" -o \"$2/shared.o\"\n\
             \"$3\" build \"$2/app\"\n"
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&build_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let cache_dir = p.dir.join("real-ccache");
    let fixture_bin = slash(&p.dir.join("bin/fixture"));
    p.config = p.config.replace(
        &format!("build = [\"{fixture_bin}\", \"build\", \"{{build_dir}}/app\"]"),
        &format!(
            "build = [\"{}\", \"{{workspace}}\", \"{{build_dir}}\", \"{fixture_bin}\"]\n\
             compiler_cache_dir = \"{}\"",
            slash(&build_sh),
            slash(&cache_dir)
        ),
    );
    p.set("rsi", "beam_width = 2");
    p.set("rsi", "candidates_per_round = 2");
    success(p.cmd("run", &[]));

    // Inspect ccache stats: S0 + 2 candidate slots compiled shared.c under different slot paths,
    // so slot 2 must have hit ccache from slot 1 via CCACHE_BASEDIR = s.work + CCACHE_NOHASHDIR=1.
    let stats = Command::new("ccache")
        .arg("--print-stats")
        .env("CCACHE_DIR", &cache_dir)
        .output()
        .unwrap();
    let out = if stats.status.success() {
        String::from_utf8_lossy(&stats.stdout).into_owned()
    } else {
        let s = Command::new("ccache")
            .arg("-s")
            .env("CCACHE_DIR", &cache_dir)
            .output()
            .unwrap();
        assert!(s.status.success(), "{}", text(&s));
        String::from_utf8_lossy(&s.stdout).into_owned()
    };
    let hits: u64 = out
        .lines()
        .filter_map(|line| {
            let (k, v) = line.split_once('\t')?;
            if k == "direct_cache_hit" || k == "preprocessed_cache_hit" {
                v.trim().parse::<u64>().ok()
            } else {
                None
            }
        })
        .sum();
    assert!(
        hits >= 2,
        "expected S0 -> slot1 AND slot2 ccache hits across slots:\n{out}"
    );
}
