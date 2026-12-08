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

        let case = Self { repo, side };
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
    fs::remove_dir_all(case.repo.parent().unwrap()).unwrap();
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
    assert!(case.prompt(1).contains("- profile: self 70%"));
    assert!(case.prompt(2).contains("1.00% faster, and 5% is needed"));

    let wt = case.worktree();
    assert_eq!(git(&wt, &["show", "HEAD:bench.txt"]), "80");
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%s"]),
        "atlas-harness(perf): demo::double"
    );
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    fs::remove_dir_all(case.repo.parent().unwrap()).unwrap();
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
