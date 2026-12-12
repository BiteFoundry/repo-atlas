//! The whole loop on a small cargo repository, with scripts in place of the agent and of
//! `repo-atlas build`: the worktree, the retries with feedback, the rollback, the commit, the atlas
//! handed on to the next candidate, and the log.

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LIB: &str = "pub fn double(x: i32) -> i32 {
    helper(x) + helper(x)
}

pub fn helper(x: i32) -> i32 {
    x
}

#[cfg(test)]
mod tests {
    #[test]
    fn doubles() {
        assert_eq!(super::double(2), 4);
    }
}
";

/// The atlas of [`LIB`] with `shift` lines above it, with or without the call from double to helper.
fn atlas(shift: u32, call: bool) -> String {
    let function = |name: &str, line: u32| {
        json!({"id": format!("demo::{name}"), "crate": "demo", "name": name, "file": "src/lib.rs",
            "line": line + shift, "endLine": line + shift + 2, "hash": format!("{name}{shift}"),
            "code": format!("pub fn {name}(x: i32) -> i32 {{\n    x\n}}")})
    };
    let edge = json!({"from": "demo::double", "to": "demo::helper", "kind": "call"});
    json!({
        "schema": "repo-atlas/1", "repo": {"name": "demo"},
        "crates": [{"id": "demo", "name": "demo"}],
        "base": {"commit": {"sha": "0"},
            "functions": [function("double", 1), function("helper", 5)],
            "edges": if call { vec![edge] } else { vec![] },
            "commands": [{"id": "demo", "group": "CLI", "verb": "run", "label": "demo",
                "root": "demo::double"}]},
        "tests": [{"id": "demo::lib:demo::tests::doubles", "name": "tests::doubles",
            "crate": "demo", "entry": ["demo::double"]}],
    })
    .to_string()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// What one run of the fake agent does in the worktree.
enum Op {
    Write(&'static str, String),
    Remove(&'static str),
}

struct Case {
    /// the repository
    repo: PathBuf,
    /// the scripts, what they read and what the agent was sent (`prompt<N>.txt`)
    side: PathBuf,
    /// what the harness's environment gets besides its own
    env: Vec<(&'static str, std::ffi::OsString)>,
}

impl Case {
    /// A committed cargo package, and a fake agent whose N-th run does `steps[N - 1]`.
    fn new(name: &str, steps: &[Vec<Op>]) -> Self {
        let root =
            std::env::temp_dir().join(format!("atlas-harness-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (repo, side) = (root.join("repo"), root.join("side"));
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::create_dir_all(&side).unwrap();
        let manifest = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
        fs::write(repo.join("Cargo.toml"), manifest).unwrap();
        fs::write(repo.join(".gitignore"), "/target\nCargo.lock\n").unwrap();
        fs::write(repo.join("src/lib.rs"), LIB).unwrap();
        fs::write(repo.join("bench.txt"), "100\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "t"),
            ("user.email", "t@example.com"),
            ("core.autocrlf", "false"),
            ("commit.gpgsign", "false"),
        ] {
            git(&repo, &["config", key, value]);
        }
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "start"]);

        let case = Self {
            repo,
            side,
            env: Vec::new(),
        };
        let at = |file: &str| case.side.join(file).display().to_string();
        fs::write(case.side.join("n.txt"), "0\n").unwrap();
        for (n, ops) in steps.iter().enumerate() {
            let mut lines = Vec::new();
            for (k, op) in ops.iter().enumerate() {
                // the file as this system's shell names it
                let native = |path: &str| path.replace('/', std::path::MAIN_SEPARATOR_STR);
                match op {
                    Op::Remove(path) if cfg!(windows) => {
                        lines.push(format!("del \"{}\"", native(path)))
                    }
                    Op::Remove(path) => lines.push(format!("rm \"{path}\"")),
                    Op::Write(path, content) => {
                        let from = format!("file{n}-{k}");
                        fs::write(case.side.join(&from), content).unwrap();
                        let parent = Path::new(path).parent().unwrap().display().to_string();
                        if cfg!(windows) && !parent.is_empty() {
                            lines.push(format!("if not exist \"{parent}\" mkdir \"{parent}\""));
                        } else if !parent.is_empty() {
                            lines.push(format!("mkdir -p \"{parent}\""));
                        }
                        // type, not copy: copy keeps the old modification time, and cargo would not rebuild
                        let (copy, to) = if cfg!(windows) {
                            ("type", ">")
                        } else {
                            ("cp", "")
                        };
                        lines.push(format!("{copy} \"{}\" {to}\"{}\"", at(&from), native(path)));
                    }
                }
            }
            let step = if cfg!(windows) {
                "@echo off\r\n".to_string()
            } else {
                String::new()
            };
            fs::write(
                case.script(&format!("step{}", n + 1)),
                step + &lines.join("\n") + "\n",
            )
            .unwrap();
        }
        // counts its runs, keeps what it was sent on standard input, then does that run's step
        let agent = if cfg!(windows) {
            format!(
                "@echo off\r\nset /p N=<\"{n}\"\r\nset /a N+=1\r\n>\"{n}\" echo %N%\r\n\
                 findstr \"^\" >\"{prompt}%N%.txt\"\r\ncall \"{step}%N%.cmd\"\r\n",
                n = at("n.txt"),
                prompt = at("prompt"),
                step = at("step")
            )
        } else {
            format!(
                "N=$(($(cat \"{n}\") + 1))\necho \"$N\" > \"{n}\"\ncat > \"{prompt}$N.txt\"\n\
                 sh \"{step}$N.sh\"\n",
                n = at("n.txt"),
                prompt = at("prompt"),
                step = at("step")
            )
        };
        fs::write(case.script("agent"), agent).unwrap();
        // stands for repo-atlas build: called with --out <file>, it copies head.json there
        let build = if cfg!(windows) {
            format!("@copy /y \"{}\" %2 >nul\r\n", at("head.json"))
        } else {
            format!("cp \"{}\" \"$2\"\n", at("head.json"))
        };
        fs::write(case.script("build"), build).unwrap();
        fs::write(case.side.join("base.json"), atlas(0, true)).unwrap();
        case
    }

    fn script(&self, name: &str) -> PathBuf {
        self.side.join(format!(
            "{name}.{}",
            if cfg!(windows) { "cmd" } else { "sh" }
        ))
    }

    /// How a shell starts the script.
    fn command(&self, name: &str) -> String {
        let script = self.script(name).display().to_string();
        if cfg!(windows) {
            format!("\"{script}\"")
        } else {
            format!("sh \"{script}\"")
        }
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
        c.arg("run")
            .arg(&self.repo)
            .arg("--atlas")
            .arg(self.side.join("base.json"));
        c.args([
            "--agent-cmd",
            &self.command("agent"),
            "--atlas-cmd",
            &self.command("build"),
        ]);
        c.args(args)
            .envs(self.env.iter().cloned())
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .unwrap()
    }

    fn state(&self, file: &str) -> PathBuf {
        self.repo.join(".atlas-harness").join(file)
    }

    fn worktree(&self) -> PathBuf {
        let mut dirs = fs::read_dir(self.state(""))
            .unwrap()
            .map(|e| e.unwrap().path());
        dirs.find(|p| p.file_name().unwrap().to_string_lossy().starts_with("wt-"))
            .unwrap()
    }

    fn log(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.state("log.jsonl")).unwrap();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn prompt(&self, n: usize) -> String {
        fs::read_to_string(self.side.join(format!("prompt{n}.txt"))).unwrap()
    }
}

#[test]
fn struct_mode_retries_with_feedback_commits_hands_on_the_atlas_and_rolls_back() {
    let good = format!("// tidy\n// tidy\n{LIB}");
    let case = Case::new(
        "struct",
        &[
            // candidate 1: a new file where none may be made; then without it
            vec![
                Op::Write("bench/new.rs", "// new\n".into()),
                Op::Write("src/lib.rs", good.clone()),
            ],
            vec![Op::Remove("bench/new.rs")],
            // candidate 2: code that does not compile and a stray file, twice
            vec![
                Op::Write("src/lib.rs", "pub fn broken( {\n".into()),
                Op::Write("junk.txt", "x".into()),
            ],
            vec![Op::Write("more/junk.txt", "x".into())],
        ],
    );
    // the atlas of the committed change: both functions two lines further down
    fs::write(case.side.join("head.json"), atlas(2, true)).unwrap();
    let start = git(&case.repo, &["rev-parse", "HEAD"]);
    let out = case.run(&[
        "--mode",
        "struct",
        "--limit",
        "2",
        "--max-attempts",
        "2",
        "--readonly-prefix",
        "bench/",
    ]);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("1 of 2 candidates committed on branch atlas-harness/"),
        "{stdout}"
    );

    let log = case.log();
    let seen: Vec<_> = (log.iter().map(|e| {
        (
            e["attempt"].as_u64(),
            e["outcome"].as_str(),
            e["stage"].as_u64(),
        )
    }))
    .collect();
    assert_eq!(
        seen,
        [
            (Some(1), Some("fail"), Some(0)),
            (Some(2), Some("commit"), None),
            (Some(1), Some("fail"), Some(0)),
            (Some(2), Some("fail"), Some(0)),
        ],
        "{log:#?}"
    );
    assert_eq!(log[0]["candidate"], log[1]["candidate"]);
    assert_ne!(log[1]["candidate"], log[2]["candidate"]);
    assert!(
        log.iter()
            .all(|e| e["mode"] == "struct" && e["selectedTests"] == 1 && e["seconds"].is_f64())
    );
    let refused = log[0]["reason"].as_str().unwrap();
    assert!(
        refused.starts_with("bench/new.rs was changed or added"),
        "{refused}"
    );
    assert!(
        log[2]["reason"].as_str().unwrap().contains("cargo"),
        "{}",
        log[2]["reason"]
    );
    assert_eq!(log[1]["violations"], json!([]));

    // the worktree: the one commit, and nothing left of the attempts that failed
    let wt = case.worktree();
    assert_eq!(
        git(&wt, &["rev-parse", "HEAD"]),
        log[1]["commit"].as_str().unwrap()
    );
    assert_eq!(git(&wt, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(wt.join("src/lib.rs")).unwrap(), good);
    for gone in ["junk.txt", "more", "bench"] {
        assert!(!wt.join(gone).exists(), "{gone} is still there");
    }
    // the repository itself: the same commit, the same files, a clean status
    assert_eq!(git(&case.repo, &["rev-parse", "HEAD"]), start);
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    assert_eq!(
        fs::read_to_string(case.repo.join("src/lib.rs")).unwrap(),
        LIB
    );

    // the agent was sent its task and the pack on standard input, then the reason of the failure
    let first = case.prompt(1);
    let id = log[0]["candidate"].as_str().unwrap();
    assert!(
        first.starts_with(&format!("Refactor the function `{id}` in src/lib.rs.")),
        "{first}"
    );
    assert!(
        first.contains(&format!("# {id}\n")) && first.contains("- tests::doubles (demo)"),
        "{first}"
    );
    assert!(!first.contains("The previous attempt failed"));
    let second = case.prompt(2);
    assert!(
        second.contains("## The previous attempt failed") && second.contains(refused),
        "{second}"
    );
    // the second candidate is read at the lines of the atlas made for the commit
    assert_eq!(
        fs::read_to_string(case.state("base.json")).unwrap(),
        atlas(2, true)
    );
    let third = case.prompt(3);
    let (name, line) = if log[2]["candidate"] == "demo::double" {
        ("double", 3)
    } else {
        ("helper", 7)
    };
    let heading = format!(
        "### demo::{name} (src/lib.rs:{line}-{})\n\n```\npub fn {name}(x: i32) -> i32 {{",
        line + 2
    );
    assert!(
        third.contains(&heading),
        "{heading:?} is missing from\n{third}"
    );
    assert!(!third.contains("The previous attempt failed"));
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn resume_continues_the_last_run_past_its_commit_and_report_prints_the_table() {
    let once = format!("// tidy\n// tidy\n{LIB}");
    let twice = format!("// tidy\n// tidy\n{once}");
    let steps = [
        vec![Op::Write("src/lib.rs", once)],
        vec![Op::Write("src/lib.rs", twice.clone())],
    ];
    let case = Case::new("resume", &steps);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let out = case.run(&["--mode", "struct", "--resume"]);
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success() && stderr.contains("재개할 이전 실행이 없습니다"),
        "{stderr}"
    );

    // the run stops after its first candidate, and an attempt at the second left a file behind
    fs::write(case.side.join("head.json"), atlas(2, true)).unwrap();
    let out = case.run(&["--mode", "struct", "--limit", "1"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let wt = case.worktree();
    fs::write(wt.join("junk.txt"), "x").unwrap();

    fs::write(case.side.join("head.json"), atlas(4, true)).unwrap();
    let out = case.run(&["--mode", "struct", "--limit", "2", "--resume"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}\n{}", text(&out.stderr));
    let log = case.log();
    let run = log[0]["run"].as_str().unwrap();
    assert!(
        stdout.starts_with(&format!("1 of 1 candidates committed on branch {run} ")),
        "{stdout}"
    );
    assert_eq!(log.len(), 2, "{log:#?}");
    assert!(
        (log.iter()).all(|e| e["run"] == run && e["outcome"] == "commit" && e["attempt"] == 1),
        "{log:#?}"
    );
    assert_ne!(log[0]["candidate"], log[1]["candidate"]);
    // the same worktree, with both commits and without the file
    let worktrees = fs::read_dir(case.state("")).unwrap().filter(|e| {
        let name = e.as_ref().unwrap().file_name();
        name.to_string_lossy().starts_with("wt-")
    });
    assert_eq!(worktrees.count(), 1);
    assert_eq!(git(&wt, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(wt.join("src/lib.rs")).unwrap(), twice);
    assert_eq!(
        fs::read_to_string(case.state("base.json")).unwrap(),
        atlas(4, true)
    );

    let mut report = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    let out = report.arg("report").arg(&case.repo).output().unwrap();
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let head = format!(
        "# atlas-harness run {run}\n\n- mode: struct\n- candidates: 2 (2 committed, 0 failed)\n\
         - failed at stage 0: 0, stage 1: 0, stage 2: 0, stage 3: 0\n"
    );
    assert!(stdout.starts_with(&head), "{stdout}");
    for e in &log {
        let row = format!(
            "\n| {} | {} | 1 | commit | {} | - | - | 0 | ",
            e["candidate"].as_str().unwrap(),
            e["kind"].as_str().unwrap(),
            &e["commit"].as_str().unwrap()[..7]
        );
        assert!(stdout.contains(&row), "{row:?} is missing from\n{stdout}");
    }
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn perf_mode_drops_a_small_gain_and_commits_a_large_one_listing_the_lost_call() {
    let case = Case::new(
        "perf",
        &[
            vec![Op::Write("bench.txt", "99\n".into())],
            vec![Op::Write("bench.txt", "80\n".into())],
        ],
    );
    // the optimization dropped the call from double to helper
    fs::write(case.side.join("head.json"), atlas(0, false)).unwrap();
    let metrics = case.side.join("metrics.json");
    let profile =
        r#"{"schema": "repo-atlas-metrics/1", "profile": {"demo::double": {"selfPct": 70.0}}}"#;
    fs::write(&metrics, profile).unwrap();
    let common = [
        "--mode",
        "perf",
        "--limit",
        "1",
        "--max-attempts",
        "2",
        "--metrics",
        metrics.to_str().unwrap(),
    ];

    let out = case.run(&common);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--mode perf needs --bench-bin or --bench-cmd"),
        "{stderr}"
    );
    assert!(
        !case.state("").exists(),
        "nothing is made before the options are known to be usable"
    );

    let bench = if cfg!(windows) {
        "type bench.txt"
    } else {
        "cat bench.txt"
    };
    let out = case.run(&[&common[..], &["--bench-cmd", bench]].concat());
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("1 of 1 candidates committed"),
        "{stdout}"
    );

    let log = case.log();
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(
        (&log[0]["candidate"], &log[0]["kind"]),
        (&json!("demo::double"), &json!("profile"))
    );
    assert_eq!(
        (&log[0]["outcome"], &log[0]["stage"]),
        (&json!("fail"), &json!(2))
    );
    let small = json!({"metric": "bench-cmd", "before": 100.0, "after": 99.0, "speedupPct": 1.0, "rssPct": null});
    assert_eq!(log[0]["bench"], small);
    assert_eq!(
        log[0]["reason"],
        "bench-cmd went from 100 to 99: 1.00% faster, and 5% is needed"
    );
    assert_eq!(log[1]["outcome"], "commit");
    assert_eq!(log[1]["bench"]["speedupPct"], 20.0);
    assert_eq!(
        log[1]["violations"].as_array().unwrap().len(),
        2,
        "{}",
        log[1]
    );
    assert_eq!(log[1]["violations"][0]["from"], "demo::double");
    assert!(
        case.prompt(1)
            .starts_with("Make the function `demo::double` in src/lib.rs faster.")
    );
    assert!(case.prompt(1).contains(&format!("Benchmark: {bench}\n")));
    assert!(case.prompt(1).contains("- profile: self 70%"));
    assert!(case.prompt(2).contains("1.00% faster, and 5% is needed"));

    let wt = case.worktree();
    assert_eq!(git(&wt, &["show", "HEAD:bench.txt"]), "80");
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%s"]),
        "atlas-harness(perf): demo::double"
    );
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn bin_only_target_runs_custom_tests_then_extra_check_on_each_attempt() {
    let case = Case::new(
        "bin",
        &[
            vec![Op::Write("bench.txt", "99".into())],
            vec![Op::Write("ready.txt", "ready".into())],
        ],
    );
    fs::remove_file(case.repo.join("src/lib.rs")).unwrap();
    fs::write(
        case.repo.join("src/main.rs"),
        format!("{LIB}\nfn main() {{}}\n#[test] fn uses_custom_suite() {{ panic!() }}"),
    )
    .unwrap();
    fs::create_dir(case.repo.join("benches")).unwrap();
    fs::write(
        case.repo.join("benches/nightly.rs"),
        "compile_error!(\"bench-only\");",
    )
    .unwrap();
    git(&case.repo, &["add", "-A"]);
    git(&case.repo, &["commit", "-qm", "bin only"]);
    let mut base: Value = serde_json::from_str(&atlas(0, true)).unwrap();
    base["tests"] = json!([]);
    for f in base["base"]["functions"].as_array_mut().unwrap() {
        f["file"] = json!("src/main.rs");
    }
    for file in ["base.json", "head.json"] {
        fs::write(case.side.join(file), base.to_string()).unwrap();
    }
    let checks = case.side.join("checks.txt");
    let target_dir = case.side.join("target");
    let (custom, extra) = if cfg!(windows) {
        (
            format!(
                "@>>\"{}\" echo %CD%\r\n@>>\"{}\" echo %CARGO_TARGET_DIR%\r\n",
                checks.display(),
                checks.display()
            ),
            format!(
                "@>>\"{}\" echo extra\r\n@if not exist ready.txt exit /b 1\r\n",
                checks.display()
            ),
        )
    } else {
        (
            format!(
                "printf '%s\\n' \"$PWD\" \"$CARGO_TARGET_DIR\" >> \"{}\"\n",
                checks.display()
            ),
            format!(
                "echo extra >> \"{}\"\ntest -f ready.txt\n",
                checks.display()
            ),
        )
    };
    fs::write(case.script("custom"), custom).unwrap();
    fs::write(case.script("extra"), extra).unwrap();
    let out = case.run(&[
        "--mode",
        "struct",
        "--target",
        "demo::helper",
        "--limit",
        "0",
        "--target-dir",
        target_dir.to_str().unwrap(),
        "--test-cmd",
        &case.command("custom"),
        "--extra-check",
        &case.command("extra"),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = case.log();
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(log[0]["stage"], 1, "{log:#?}");
    assert_eq!(log[1]["outcome"], "commit", "{log:#?}");
    assert!(log.iter().all(|e| e["candidate"] == "demo::helper"
        && e["kind"] == "target"
        && e["selectedTests"] == 0));
    let wt = case.worktree();
    let checks = fs::read_to_string(checks).unwrap();
    assert_eq!(
        checks.lines().collect::<Vec<_>>(),
        [wt.to_str().unwrap(), target_dir.to_str().unwrap(), "extra"].repeat(2)
    );
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn missing_or_excluded_target_fails_before_the_agent_runs() {
    for (name, id, flags, error) in [
        (
            "missing",
            "demo::typo",
            None,
            "target not found in atlas: demo::typo",
        ),
        (
            "excluded",
            "demo::double",
            Some(("--exclude-prefix", r"src\")),
            "target demo::double is in excluded/read-only path src/lib.rs",
        ),
        (
            "readonly",
            "demo::double",
            Some(("--readonly-prefix", r"src\li")),
            "target demo::double is in excluded/read-only path src/lib.rs",
        ),
    ] {
        let case = Case::new(name, &[]);
        let mut args = vec!["--mode", "struct", "--target", id];
        if let Some((flag, prefix)) = flags {
            args.extend([flag, prefix]);
        }
        let out = case.run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains(error), "{stderr}");
        assert_eq!(
            fs::read_to_string(case.side.join("n.txt")).unwrap().trim(),
            "0"
        );
        let _ = fs::remove_dir_all(case.repo.parent().unwrap());
    }
}

#[test]
fn triage_prints_the_queue_as_json() {
    let data = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/extract-mini/atlas-data.json"
    );
    let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    let out = c
        .args(["triage", data, "--mode", "struct", "--limit", "3"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let queue: Value = serde_json::from_slice(&out.stdout).unwrap();
    let queue = queue.as_array().unwrap();
    assert_eq!(queue.len(), 3);
    for c in queue {
        assert_eq!(c["kind"], "hotspot");
        assert!(
            c["id"].is_string() && c["file"].is_string() && c["line"].is_u64(),
            "{c}"
        );
        assert!(
            c["commands"].as_u64().unwrap() > 0,
            "functions a command reaches come first: {c}"
        );
    }
}

/// A cmake project without a compiler: its one ctest test, Demo.doubles, compares two files.
const CMAKE: &str = "cmake_minimum_required(VERSION 3.20)\nproject(demo NONE)\nenable_testing()\n\
    add_test(NAME Demo.doubles COMMAND ${CMAKE_COMMAND} -E compare_files \
    ${CMAKE_SOURCE_DIR}/got.txt ${CMAKE_SOURCE_DIR}/want.txt)\n";

fn runs(tool: &str) -> bool {
    let out = Command::new(tool).arg("--version").output();
    out.is_ok_and(|o| o.status.success())
}

/// [`Case::new`] made a C++ case: the repository is the cmake project of [`CMAKE`] with `files`, the
/// atlas says `repo.lang` cpp and has `test` as the one test of demo::double, and `repo-atlas` on the
/// PATH is a script that keeps its arguments (update-args.txt) and answers `update` with `delta`.
/// None where cmake (on Windows also ninja, for a build folder of one configuration) is missing.
fn cpp_case(
    name: &str,
    steps: &[Vec<Op>],
    files: &[(&str, &str)],
    test: &str,
    delta: Value,
) -> Option<Case> {
    if !runs("cmake") || (cfg!(windows) && !runs("ninja")) {
        eprintln!("SKIP: cmake(Windows는 ninja도)가 없어 C++ 하네스 사례 {name}을 건너뜀");
        return None;
    }
    let mut case = Case::new(name, steps);
    let common = [
        ("CMakeLists.txt", CMAKE),
        ("want.txt", "ok\n"),
        ("got.txt", "ok\n"),
    ];
    for (file, content) in common.iter().chain(files) {
        fs::write(case.repo.join(file), content).unwrap();
    }
    fs::write(case.repo.join(".gitignore"), "/build\n").unwrap();
    git(&case.repo, &["add", "-A"]);
    git(&case.repo, &["commit", "-q", "-m", "cmake"]);

    let mut base: Value = serde_json::from_str(&atlas(0, true)).unwrap();
    base["repo"]["lang"] = json!("cpp");
    base["tests"] = json!([{"name": test, "crate": "demo", "entry": ["demo::double"]}]);
    fs::write(case.side.join("base.json"), base.to_string()).unwrap();
    fs::write(case.side.join("delta.json"), delta.to_string()).unwrap();
    let at = |file: &str| case.side.join(file).display().to_string();
    let (file, script) = if cfg!(windows) {
        let script = format!(
            "@echo off\r\nset \"dest=%~7\"\r\n:args\r\nif \"%~1\"==\"\" goto done\r\n\
             >>\"{}\" echo(%~1\r\nshift\r\ngoto args\r\n:done\r\ncopy /y \"{}\" \"%dest%\" >nul\r\n",
            at("update-args.txt"),
            at("delta.json")
        );
        ("repo-atlas.cmd", script)
    } else {
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"{}\"\ncp \"{}\" \"$7\"\n",
            at("update-args.txt"),
            at("delta.json")
        );
        ("repo-atlas", script)
    };
    fs::write(case.side.join(file), script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(case.side.join(file), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut path = vec![case.side.clone()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    case.env.push(("PATH", std::env::join_paths(path).unwrap()));
    if cfg!(windows) {
        case.env.push(("CMAKE_GENERATOR", "Ninja".into()));
    }
    Some(case)
}

#[test]
fn cpp_struct_mode_builds_with_cmake_falls_back_to_every_ctest_test_and_applies_the_update_delta() {
    let good = format!("// tidy\n// tidy\n{LIB}");
    // the atlas after the change: both functions two lines further down, the call kept
    let moved: Value = serde_json::from_str(&atlas(2, true)).unwrap();
    let delta = json!({"schema": "repo-atlas-delta/1", "base": {"functions": 2, "edges": 1},
        "functions": moved["base"]["functions"]});
    let steps = [
        // candidate 1: a change that breaks the test, then the test's file put right
        vec![
            Op::Write("src/lib.rs", good.clone()),
            Op::Write("got.txt", "bad\n".into()),
        ],
        vec![Op::Write("got.txt", "ok\n".into())],
        // candidate 2
        vec![Op::Write("notes.txt", "x\n".into())],
    ];
    // the atlas names a test ctest does not have, as when a test binary is registered whole
    // CTest reads the include on every invocation. Only a full run executes FullMarker.
    let cmake = format!(
        "{CMAKE}set_property(DIRECTORY PROPERTY TEST_INCLUDE_FILES \
        \"${{CMAKE_SOURCE_DIR}}/invoked.cmake\")\n\
        add_test(NAME FullMarker COMMAND ${{CMAKE_COMMAND}} -P ${{CMAKE_SOURCE_DIR}}/full.cmake)\n"
    );
    let files = [
        ("CMakeLists.txt", cmake.as_str()),
        (
            "invoked.cmake",
            r#"file(APPEND "${CMAKE_CURRENT_LIST_DIR}/build/ctest.log" "ctest\n")"#,
        ),
        (
            "full.cmake",
            r#"file(APPEND "${CMAKE_CURRENT_LIST_DIR}/build/ctest.log" "full\n")"#,
        ),
    ];
    let Some(case) = cpp_case("cpp struct", &steps, &files, "Gone.test", delta) else {
        return;
    };
    let out = case.run(&["--mode", "struct", "--limit", "2", "--max-attempts", "2"]);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("2 of 2 candidates committed"),
        "{stdout}"
    );

    let log = case.log();
    let seen: Vec<_> = (log.iter())
        .map(|e| (e["outcome"].as_str(), e["stage"].as_u64()))
        .collect();
    assert_eq!(
        seen,
        [
            (Some("fail"), Some(1)),
            (Some("commit"), None),
            (Some("commit"), None)
        ],
        "{log:#?}"
    );
    assert!(log.iter().all(|e| e["selectedTests"] == 1), "{log:#?}");
    // -R found no Gone.test, so every test ran, and Demo.doubles is the one that failed
    let reason = log[0]["reason"].as_str().unwrap();
    assert!(
        reason.contains("Demo.doubles") && !reason.contains("No tests were found"),
        "{reason}"
    );
    assert_eq!(log[1]["violations"], json!([]));

    // repo-atlas update ran once for each commit, against the harness's base.json
    let args = fs::read_to_string(case.side.join("update-args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    let base_path = case.state("base.json");
    let delta_path = case.state("delta.json");
    let cdb = Path::new("build").join("compile_commands.json");
    let want = [
        "update",
        base_path.to_str().unwrap(),
        ".",
        "--compile-commands",
        cdb.to_str().unwrap(),
        "--out",
        delta_path.to_str().unwrap(),
    ];
    assert_eq!(args, want.repeat(2));
    let calls = fs::read_to_string(case.worktree().join("build/ctest.log")).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        ["ctest", "ctest", "full"].repeat(3)
    );
    // the applied delta is the base of the second candidate: its lines are the moved ones
    let base: Value =
        serde_json::from_str(&fs::read_to_string(case.state("base.json")).unwrap()).unwrap();
    assert_eq!(base["repo"]["lang"], "cpp");
    assert_eq!(base["base"]["functions"], moved["base"]["functions"]);
    let third = case.prompt(3);
    let (name, line) = if log[2]["candidate"] == "demo::double" {
        ("double", 3)
    } else {
        ("helper", 7)
    };
    let heading = format!("### demo::{name} (src/lib.rs:{line}-{})", line + 2);
    assert!(
        third.contains(&heading),
        "{heading:?} is missing from\n{third}"
    );

    let wt = case.worktree();
    assert_eq!(git(&wt, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(wt.join("src/lib.rs")).unwrap(), good);
    assert!(wt.join("build/CMakeCache.txt").exists());
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn cpp_excludes_submodule_candidates_and_restores_dirty_files_after_rejection() {
    let steps = [
        vec![Op::Write("note.txt", "build the first candidate".into())],
        vec![
            Op::Write("vendor lib/src/lib.rs", "changed".into()),
            Op::Write("vendor lib/stray.txt", "new".into()),
            Op::Write("product.txt", "uses changed dependency".into()),
        ],
    ];
    let delta = json!({"schema": "repo-atlas-delta/1", "base": {"functions": 3, "edges": 1}});
    let Some(mut case) = cpp_case("cpp-submodule", &steps, &[], "Demo.doubles", delta) else {
        return;
    };
    let dependency = Case::new("dependency", &[]);
    git(
        &dependency.repo,
        &["commit", "--allow-empty", "-qm", "pinned revision"],
    );
    // The final retry also moves the submodule HEAD. Rollback must restore the parent's gitlink.
    let moved_head = case.side.join("moved-head.txt");
    fs::write(
        case.script("step3"),
        format!("git -C \"vendor lib\" checkout -q HEAD~1\ngit -C \"vendor lib\" rev-parse HEAD > \"{}\"\n", moved_head.display()),
    )
    .unwrap();
    git(
        &case.repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            dependency.repo.to_str().unwrap(),
            "vendor lib",
        ],
    );
    let cmake = format!(
        "{CMAKE}if(NOT EXISTS \"${{CMAKE_SOURCE_DIR}}/vendor lib/src/lib.rs\")\n\
        message(FATAL_ERROR \"missing submodule\")\nendif()\n"
    );
    fs::write(case.repo.join("CMakeLists.txt"), cmake).unwrap();
    git(&case.repo, &["add", "-A"]);
    git(&case.repo, &["commit", "-qm", "add dependency"]);
    case.env.push(("GIT_ALLOW_PROTOCOL", "file".into()));
    let path = case.side.join("base.json");
    let mut base: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let mut vendor = base["base"]["functions"][0].clone();
    vendor["id"] = json!("vendor::big");
    vendor["file"] = json!("vendor lib/src/lib.rs");
    vendor["endLine"] = json!(500);
    base["base"]["functions"]
        .as_array_mut()
        .unwrap()
        .push(vendor);
    fs::write(path, base.to_string()).unwrap();

    let out = case.run(&["--mode", "struct", "--max-attempts", "2"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = case.log();
    assert_eq!(log.len(), 3, "{log:#?}");
    assert!(log.iter().all(|e| e["candidate"] != "vendor::big"));
    assert_eq!(log[0]["outcome"], "commit", "{log:#?}");
    for entry in &log[1..] {
        assert_eq!(entry["stage"], 0, "{entry}");
        assert!(
            entry["reason"]
                .as_str()
                .unwrap()
                .contains("submodule vendor lib has uncommitted changes")
        );
    }
    let wt = case.worktree();
    assert_eq!(
        git(&wt, &["status", "--porcelain", "--ignore-submodules=none"]),
        ""
    );
    assert_eq!(
        fs::read_to_string(wt.join("vendor lib/src/lib.rs")).unwrap(),
        fs::read_to_string(case.repo.join("vendor lib/src/lib.rs")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(moved_head).unwrap().trim(),
        git(&dependency.repo, &["rev-parse", "HEAD~1"])
    );
    assert!(!wt.join("vendor lib/stray.txt").exists());
    assert!(!wt.join("product.txt").exists());
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
    let _ = fs::remove_dir_all(dependency.repo.parent().unwrap());
}

/// A google/benchmark JSON file of these repetitions, with the aggregate rows it adds.
fn gbench(times: &[f64]) -> String {
    let mut rows: Vec<Value> = (times.iter().enumerate())
        .map(|(i, t)| {
            json!({"name": "BM_Double", "run_type": "iteration", "repetitions": times.len(),
                "repetition_index": i, "real_time": t, "cpu_time": t, "time_unit": "ns"})
        })
        .collect();
    for aggregate in ["mean", "median", "stddev"] {
        rows.push(
            json!({"name": format!("BM_Double_{aggregate}"), "run_type": "aggregate",
            "aggregate_name": aggregate, "real_time": 1e9, "cpu_time": 1e9}),
        );
    }
    json!({"context": {"num_cpus": 8}, "benchmarks": rows}).to_string()
}

#[test]
fn cpp_perf_mode_reads_google_benchmark_and_drops_a_gain_within_the_noise() {
    let before = gbench(&[80.0, 120.0, 90.0, 130.0, 100.0, 140.0, 85.0, 125.0, 110.0]);
    let noisy = gbench(&[78.0, 118.0, 88.0, 128.0, 98.0, 95.0, 83.0, 123.0, 104.0]);
    let fast = gbench(&[50.0, 51.0, 52.0, 53.0, 54.0, 55.0, 56.0, 57.0, 58.0]);
    let steps = [
        vec![Op::Write("gbench.json", noisy)],
        vec![Op::Write("gbench.json", fast)],
    ];
    // the optimization dropped the call from double to helper
    let delta = json!({"schema": "repo-atlas-delta/1", "base": {"functions": 2, "edges": 1},
        "edges": {"demo::double": []}});
    let files = [("gbench.json", before.as_str())];
    let Some(case) = cpp_case("cpp-perf", &steps, &files, "Demo.doubles", delta) else {
        return;
    };
    // stands for a google/benchmark binary: whatever its arguments, it writes the worktree's
    // gbench.json where the harness asked for the output
    let out = case.state("gbench.json").display().to_string();
    let script = if cfg!(windows) {
        format!("@type gbench.json >\"{out}\"\r\n")
    } else {
        format!("cat gbench.json > \"{out}\"\n")
    };
    fs::write(case.script("gbench"), script).unwrap();
    let metrics = case.side.join("metrics.json");
    let profile =
        r#"{"schema": "repo-atlas-metrics/1", "profile": {"demo::double": {"selfPct": 70.0}}}"#;
    fs::write(&metrics, profile).unwrap();
    let out = case.run(&[
        "--mode",
        "perf",
        "--limit",
        "1",
        "--max-attempts",
        "2",
        "--metrics",
        metrics.to_str().unwrap(),
        "--gbench",
        &case.command("gbench"),
    ]);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("1 of 1 candidates committed"),
        "{stdout}"
    );

    let log = case.log();
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(
        (&log[0]["outcome"], &log[0]["stage"]),
        (&json!("fail"), &json!(2)),
        "{log:#?}"
    );
    // the medians of the nine iteration rows: the aggregate rows are not read
    let bench = &log[0]["bench"];
    assert_eq!(
        (&bench["metric"], &bench["before"], &bench["after"]),
        (&json!("gbench real_time"), &json!(110.0), &json!(98.0))
    );
    assert_eq!(
        log[0]["reason"],
        "the benchmark's change is within its noise: Mann-Whitney U p=0.402, and under 0.05 is needed"
    );
    assert_eq!(log[1]["outcome"], "commit", "{log:#?}");
    assert_eq!(log[1]["bench"]["after"], 54.0);
    assert!(log[1]["bench"]["pValue"].as_f64().unwrap() < 0.001);
    // the lost call is listed, and does not fail an optimization
    assert_eq!(
        log[1]["violations"][0]["from"], "demo::double",
        "{}",
        log[1]
    );
    assert!(case.prompt(2).contains(&format!(
        "Benchmark: {} --benchmark_repetitions=9",
        case.command("gbench")
    )));
    assert!(case.prompt(2).contains("within its noise"));
    let wt = case.worktree();
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%s"]),
        "atlas-harness(perf): demo::double"
    );
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}
