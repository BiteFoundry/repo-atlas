use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const LIB: &str = "pub fn double(x: i32) -> i32 {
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
pub(super) fn atlas(shift: u32, call: bool) -> String {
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

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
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
pub(super) enum Op {
    Write(&'static str, String),
    Remove(&'static str),
}

pub(super) struct Case {
    /// the repository
    pub(super) repo: PathBuf,
    /// the scripts, what they read and what the agent was sent (`prompt<N>.txt`)
    pub(super) side: PathBuf,
    /// what the harness's environment gets besides its own
    pub(super) env: Vec<(&'static str, std::ffi::OsString)>,
}

impl Case {
    /// A committed cargo package, and a fake agent whose N-th run does `steps[N - 1]`.
    pub(super) fn new(name: &str, steps: &[Vec<Op>]) -> Self {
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

    pub(super) fn script(&self, name: &str) -> PathBuf {
        self.side.join(format!(
            "{name}.{}",
            if cfg!(windows) { "cmd" } else { "sh" }
        ))
    }

    /// How a shell starts the script.
    pub(super) fn command(&self, name: &str) -> String {
        let script = self.script(name).display().to_string();
        if cfg!(windows) {
            format!("\"{script}\"")
        } else {
            format!("sh \"{script}\"")
        }
    }

    pub(super) fn run(&self, args: &[&str]) -> std::process::Output {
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

    pub(super) fn state(&self, file: &str) -> PathBuf {
        self.repo.join(".atlas-harness").join(file)
    }

    pub(super) fn worktree(&self) -> PathBuf {
        let mut dirs = fs::read_dir(self.state(""))
            .unwrap()
            .map(|e| e.unwrap().path());
        dirs.find(|p| p.file_name().unwrap().to_string_lossy().starts_with("wt-"))
            .unwrap()
    }

    pub(super) fn log(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.state("log.jsonl")).unwrap();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    pub(super) fn prompt(&self, n: usize) -> String {
        fs::read_to_string(self.side.join(format!("prompt{n}.txt"))).unwrap()
    }
}
