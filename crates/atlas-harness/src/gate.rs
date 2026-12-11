//! The four gates a change passes before it is committed. Each one passes or returns the reason as
//! text, which is logged and goes into the agent's next prompt.
//!
//! What is specific to a cargo workspace is in [`Gate::check_build`], [`Gate::selected_tests`],
//! [`Gate::all_tests`], [`Gate::build_bin`] and [`Gate::snapshot`]; each has a branch for a C or C++
//! repository ([`Gate::cpp`]), whose commands are in [`crate::cpp`].

use crate::{RunArgs, cpp};
use atlas_engine::{GraphDiffOptions, TestMatch, graph_diff};
use atlas_model::Atlas;
use atlas_model::schema::Test;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Characters of a failed command's output that are kept: its end, where cargo names the failure.
const OUTPUT_TAIL: usize = 4000;
/// The longest test filter that is passed to cargo.
pub const COMMAND_LINE_MAX: usize = 24_000;

/// `cmd` as a shell runs it: `sh -c`, or `cmd /C` on Windows, where agents are `.cmd` wrappers.
pub fn shell(cmd: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        // /S: cmd takes off exactly the quotes added here and runs the rest as written
        c.raw_arg(format!("/S /C \"{cmd}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.args(["-c", cmd]);
        c
    }
}

/// The command's standard output, or the command, its exit status and the end of its output.
pub fn run(c: &mut Command) -> Result<String, String> {
    let out = c.output().map_err(|e| format!("{c:?}: {e}"))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    if out.status.success() {
        return Ok(text(&out.stdout));
    }
    let all = text(&out.stdout) + &text(&out.stderr);
    let from = (all.char_indices().rev().nth(OUTPUT_TAIL)).map_or(0, |(i, _)| i);
    Err(format!("{c:?}: {}\n{}", out.status, &all[from..]))
}

pub struct Gate<'a> {
    /// the worktree every command runs in
    pub wt: &'a Path,
    /// the harness's folder, for the files it keeps between steps
    pub state: &'a Path,
    /// `--target-dir` as an absolute path
    pub target_dir: Option<PathBuf>,
    pub args: &'a RunArgs,
    pub submodules: &'a [String],
    /// the atlas is of a C or C++ repository: cmake and ctest in place of cargo
    pub cpp: bool,
}

/// One measurement: the compared number (smaller is better) and the peak resident memory.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub metric: String,
    pub value: f64,
    pub rss: Option<f64>,
}

/// What stage 2 compares the changed code with, taken before the agent runs.
pub enum Before {
    /// `--bench-bin`: the binary's name and the copy of its build
    Binary(String, PathBuf),
    /// `--bench-cmd`: the command and its number
    Number(String, f64),
    /// `--gbench`: the command and the number of each repetition
    Gbench(String, Vec<f64>),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bench {
    pub metric: String,
    pub before: f64,
    pub after: f64,
    pub speedup_pct: f64,
    /// growth of the peak resident memory, when it was measured
    pub rss_pct: Option<f64>,
    /// `--gbench`: the Mann-Whitney U p-value of the repetitions before against those after
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p_value: Option<f64>,
}

impl Bench {
    pub fn new(before: &Sample, after: &Sample) -> Self {
        let rss = before.rss.zip(after.rss);
        Self {
            metric: before.metric.clone(),
            before: before.value,
            after: after.value,
            speedup_pct: (before.value - after.value) / before.value * 100.0,
            rss_pct: rss.map(|(b, a)| (a - b) / b * 100.0),
            p_value: None,
        }
    }

    pub fn verdict(&self, min_speedup_pct: f64, max_rss_pct: Option<f64>) -> Result<(), String> {
        let Self {
            metric,
            before,
            after,
            speedup_pct,
            rss_pct,
            p_value,
        } = self;
        if *speedup_pct < min_speedup_pct {
            return Err(format!(
                "{metric} went from {before} to {after}: {speedup_pct:.2}% faster, and {min_speedup_pct}% is needed"
            ));
        }
        if let Some(noise) = p_value.and_then(cpp::noise) {
            return Err(noise);
        }
        match (max_rss_pct, rss_pct) {
            (Some(max), Some(rss)) if *rss > max => Err(format!(
                "peak memory grew {rss:.2}%, more than --max-rss-pct {max}"
            )),
            (Some(_), None) => Err(
                "--max-rss-pct needs the peak memory, which only hyperfine on Linux and macOS measures"
                    .into(),
            ),
            _ => Ok(()),
        }
    }
}

/// The two commands (before, after) of a hyperfine 2 `--export-json` file by their medians:
/// `instructions` when both were counted, otherwise `time_wall_clock`.
pub fn parse_hyperfine(json: &str) -> Result<[Sample; 2], String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("hyperfine JSON: {e}"))?;
    let median = |i: usize, metric: &str| v["results"][i]["summary"][metric]["median"].as_f64();
    let metric = ["instructions", "time_wall_clock"]
        .into_iter()
        .find(|m| median(0, m).is_some() && median(1, m).is_some())
        .ok_or("hyperfine JSON: no instructions or time_wall_clock summary of two commands")?;
    Ok([0, 1].map(|i| Sample {
        metric: metric.to_string(),
        value: median(i, metric).unwrap_or_default(),
        rss: median(i, "memory_peak_resident"),
    }))
}

/// The last number in a bench command's output; a unit may follow it (`12.5ms`).
pub fn last_number(text: &str) -> Option<f64> {
    let number = |w: &str| w.trim_matches(|c: char| !c.is_ascii_digit()).parse().ok();
    text.split_whitespace().filter_map(number).next_back()
}

/// The nextest filter of the selected tests, in the form of `Diff::nextest`: `test(=name)`, and for
/// a name that several of the atlas's tests have, also the package and binary of the selected one.
pub fn nextest_filter(atlas: &Atlas, tests: &[TestMatch]) -> String {
    let all = || atlas.tests.iter().flatten();
    let mut parts: Vec<String> = Vec::new();
    for t in tests {
        let by_name = format!("test(={})", t.name);
        let binaries: Vec<String> = all()
            .filter(|r| r.name == t.name && r.krate == t.krate)
            .filter_map(binary_filter)
            .collect();
        if all().filter(|r| r.name == t.name).count() > 1 && !binaries.is_empty() {
            parts.extend(binaries.iter().map(|b| format!("({b} & {by_name})")));
        } else {
            parts.push(by_name);
        }
    }
    parts.dedup();
    parts.join(" | ")
}

/// The cargo arguments that run the selected tests: cargo nextest with [`nextest_filter`], or cargo
/// test with the same names where nextest is not installed. A selection whose names do not fit on
/// a command line (Windows takes 32,767 characters) runs every test instead.
pub fn test_args(atlas: &Atlas, tests: &[TestMatch], nextest: bool) -> Vec<String> {
    let filter = nextest_filter(atlas, tests);
    let runner: &[&str] = if nextest {
        &["nextest", "run"]
    } else {
        &["test"]
    };
    let mut args: Vec<String> = runner.iter().map(|s| s.to_string()).collect();
    args.push("--workspace".into());
    if filter.len() > COMMAND_LINE_MAX {
        return args;
    }
    if nextest {
        args.extend(["-E".to_string(), filter]);
    } else {
        args.extend(["--".to_string(), "--exact".to_string()]);
        args.extend(tests.iter().map(|t| t.name.clone()));
    }
    args
}

/// A test's package, target kind and binary from its id (`package::kind:binary::name`).
fn binary_filter(test: &Test) -> Option<String> {
    let (package, rest) = test.id.as_deref()?.split_once("::")?;
    let (target, _) = rest.split_once("::")?;
    let (kind, binary) = target.split_once(':')?;
    let kind = if kind == "proc-macro" { "lib" } else { kind };
    Some(format!(
        "package(={package}) & kind({kind}) & binary(={binary})"
    ))
}

/// The calls between kept functions that `head` lost or gained against `base`. `strict` (a
/// refactoring) fails on any; otherwise (an optimization may drop a call) they are only returned.
pub fn graph_gate(base: &Atlas, head: &Atlas, strict: bool) -> Result<Vec<Value>, String> {
    let options = GraphDiffOptions {
        expect_refactor: true,
        ..GraphDiffOptions::default()
    };
    let diff = graph_diff(base, head, &options);
    let violations = diff["refactorCheck"]["violations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if strict && !violations.is_empty() {
        let list: Vec<String> = violations.iter().map(Value::to_string).collect();
        return Err(format!(
            "a refactoring keeps the calls between the functions that stay, and these changed:\n{}",
            list.join("\n")
        ));
    }
    Ok(violations)
}

impl Gate<'_> {
    fn at(&self, mut c: Command) -> Command {
        c.current_dir(self.wt);
        if let Some(dir) = &self.target_dir {
            c.env("CARGO_TARGET_DIR", dir);
        }
        c
    }

    fn cargo(&self, args: &[&str]) -> Command {
        let mut c = Command::new("cargo");
        c.args(args);
        self.at(c)
    }

    pub fn git(&self, args: &[&str]) -> Result<String, String> {
        let mut c = Command::new("git");
        c.args(["-c", "core.quotepath=false"]).args(args);
        run(&mut self.at(c))
    }

    fn check_build(&self) -> Result<(), String> {
        if let (true, Some(cmd)) = (self.cpp, &self.args.build_cmd) {
            return run(&mut self.at(shell(cmd))).map(drop);
        }
        if self.cpp {
            if self.wt.join(".gitmodules").is_file()
                && self
                    .git(&["submodule", "status"])?
                    .lines()
                    .any(|s| s.starts_with('-'))
            {
                self.git(&["submodule", "update", "--init"])?;
            }
            let [configure, build] = cpp::cmake(&self.args.build_dir);
            run(&mut self.at(configure))?;
            return run(&mut self.at(build)).map(drop);
        }
        run(&mut self.cargo(&["check", "--workspace"]))?;
        run(&mut self.cargo(&["check", "--workspace", "--tests"])).map(drop)
    }

    fn selected_tests(&self, atlas: &Atlas, tests: &[TestMatch]) -> Result<bool, String> {
        if self.cpp {
            // names ctest does not know (a test binary registered as one test): every test
            let (command, all) = cpp::ctest(&self.args.build_dir, tests);
            return match run(&mut self.at(command)) {
                Err(e) if !all && e.contains(cpp::NO_TESTS) => self.all_tests().map(|()| true),
                result => result.map(|_| all),
            };
        }
        let version = self.cargo(&["nextest", "--version"]).output();
        let mut c = self.cargo(&[]);
        c.args(test_args(
            atlas,
            tests,
            version.is_ok_and(|o| o.status.success()),
        ));
        run(&mut c).map(|_| false)
    }

    fn all_tests(&self) -> Result<(), String> {
        if self.cpp {
            return run(&mut self.at(cpp::ctest(&self.args.build_dir, &[]).0)).map(drop);
        }
        run(&mut self.cargo(&["test", "--workspace"])).map(drop)
    }

    /// The release build of the binary, where cargo leaves it. C and C++: the build, and `bin` in
    /// the build folder.
    fn build_bin(&self, bin: &str) -> Result<PathBuf, String> {
        if self.cpp {
            self.check_build()?;
            return Ok(self.wt.join(&self.args.build_dir).join(bin));
        }
        run(&mut self.cargo(&["build", "--release", "--bin", bin]))?;
        let target = self
            .target_dir
            .clone()
            .unwrap_or_else(|| self.wt.join("target"));
        let file = format!("{bin}{}", std::env::consts::EXE_SUFFIX);
        Ok(target.join("release").join(file))
    }

    /// The worktree's atlas, made by `--atlas-cmd` into `out`.
    pub fn snapshot(&self, out: &Path) -> Result<Atlas, String> {
        let cmd = format!("{} --out \"{}\"", self.args.atlas_cmd, out.display());
        run(&mut self.at(shell(&cmd)))?;
        let text = std::fs::read_to_string(out).map_err(|e| format!("{}: {e}", out.display()))?;
        Atlas::from_json(&text).map_err(|e| format!("{}: {e}", out.display()))
    }

    /// The atlas of a C or C++ worktree: `repo-atlas update` against the harness's `base.json` (the
    /// file of `base`), its delta applied to `base` and written to `out`.
    fn updated(&self, base: &Atlas, out: &Path) -> Result<Atlas, String> {
        let delta = self.state.join("delta.json");
        let cdb = cpp::compile_commands(self.args);
        let cmd = cpp::update(&self.state.join("base.json"), &cdb, &delta);
        run(&mut self.at(shell(&cmd)))?;
        let read = std::fs::read_to_string(&delta).map_err(|e| format!("{}: {e}", delta.display()));
        let head = cpp::apply(base, &read?)?;
        let json = serde_json::to_string(&head).map_err(|e| e.to_string())?;
        std::fs::write(out, json).map_err(|e| format!("{}: {e}", out.display()))?;
        Ok(head)
    }

    /// Stage 0: something changed, nothing under a read-only prefix did (new files included), and
    /// the workspace compiles.
    pub fn stage0(&self) -> Result<(), String> {
        self.changed_paths()?;
        self.check_build()
    }

    fn changed_paths(&self) -> Result<(), String> {
        if !self.submodules.is_empty() {
            let status = self.git(&[
                "status",
                "--porcelain",
                "-z",
                "--no-renames",
                "--ignore-submodules=none",
            ])?;
            for path in status
                .split_terminator('\0')
                .filter_map(|entry| entry.get(3..))
            {
                if self.submodules.iter().any(|sub| sub == path) {
                    return Err(format!(
                        "submodule {path} has uncommitted changes; restore it before retrying"
                    ));
                }
            }
        }
        self.git(&["add", "-A"])?;
        let changed = self.git(&["diff", "--cached", "--name-only", "--no-renames", "-z"])?;
        if changed.trim().is_empty() {
            return Err("no file was changed".into());
        }
        for path in changed.split_terminator('\0') {
            if let Some(prefix) = self
                .args
                .readonly_prefix
                .iter()
                .find(|p| crate::triage::matches_readonly_prefix(path, p))
            {
                return Err(format!(
                    "{path} was changed or added, and nothing under {prefix} may be: put the change elsewhere"
                ));
            }
        }
        Ok(())
    }

    /// Stage 1: the tests that reach the function, then `--extra-check`.
    pub fn stage1(&self, atlas: &Atlas, tests: &[TestMatch]) -> Result<bool, String> {
        let ran_all_tests = if let Some(cmd) = &self.args.test_cmd {
            run(&mut self.at(shell(cmd)))?;
            true
        } else {
            !tests.is_empty() && self.selected_tests(atlas, tests)?
        };
        if let Some(cmd) = &self.args.extra_check {
            run(&mut self.at(shell(cmd)))?;
        }
        Ok(ran_all_tests)
    }

    /// What stage 2 will compare with: the built binary copied where the next build does not
    /// overwrite it, or the bench command's number.
    pub fn before(&self) -> Result<Before, String> {
        if let Some(cmd) = &self.args.gbench {
            self.check_build()?;
            return Ok(Before::Gbench(cmd.clone(), self.gbench(cmd)?));
        }
        match (&self.args.bench_bin, &self.args.bench_cmd) {
            (Some(bin), _) => {
                let built = self.build_bin(bin)?;
                let kept = self
                    .state
                    .join(format!("before-{bin}{}", std::env::consts::EXE_SUFFIX));
                std::fs::copy(&built, &kept).map_err(|e| format!("{}: {e}", built.display()))?;
                Ok(Before::Binary(bin.clone(), kept))
            }
            (None, Some(cmd)) => Ok(Before::Number(cmd.clone(), self.bench_number(cmd)?)),
            (None, None) => Err(NO_BENCH.into()),
        }
    }

    /// Stage 2: the changed code measured against `before`.
    pub fn stage2(&self, before: &Before) -> Result<Bench, String> {
        let [b, a] = match before {
            Before::Gbench(cmd, b) => return Ok(cpp::bench(b, &self.gbench(cmd)?)),
            Before::Binary(bin, kept) => self.hyperfine(kept, &self.build_bin(bin)?)?,
            Before::Number(cmd, n) => [*n, self.bench_number(cmd)?].map(|value| Sample {
                metric: "bench-cmd".into(),
                value,
                rss: None,
            }),
        };
        Ok(Bench::new(&b, &a))
    }

    /// Nine repetitions of the google/benchmark command, one number each.
    fn gbench(&self, cmd: &str) -> Result<Vec<f64>, String> {
        let out = self.state.join("gbench.json");
        let cmd = format!(
            "{cmd} --benchmark_repetitions=9 --benchmark_out=\"{}\" --benchmark_out_format=json",
            out.display()
        );
        run(&mut self.at(shell(&cmd)))?;
        let json = std::fs::read_to_string(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        cpp::gbench_samples(&json)
    }

    fn bench_number(&self, cmd: &str) -> Result<f64, String> {
        let out = run(&mut self.at(shell(cmd)))?;
        last_number(&out).ok_or_else(|| format!("--bench-cmd printed no number:\n{out}"))
    }

    /// Ten runs of each binary without a shell between (the instruction counter needs that). Peak
    /// memory and instructions are not measured on Windows.
    fn hyperfine(&self, before: &Path, after: &Path) -> Result<[Sample; 2], String> {
        let out = self.state.join("hyperfine.json");
        let metrics = if cfg!(windows) {
            "time_wall_clock"
        } else {
            "instructions,memory_peak_resident,time_wall_clock"
        };
        let command = |bin: &Path| {
            let bin = bin.display().to_string().replace('\\', "/");
            format!("\"{bin}\" {}", self.args.bench_args)
        };
        let mut c = Command::new("hyperfine");
        c.args([
            "--runs",
            "10",
            "--shell=none",
            "--metrics",
            metrics,
            "--export-json",
        ]);
        c.arg(&out).arg(command(before)).arg(command(after));
        run(&mut self.at(c))?;
        let json = std::fs::read_to_string(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        parse_hyperfine(&json)
    }

    /// Stage 3: every test, then the worktree's atlas against `base` ([`graph_gate`]). The new atlas
    /// and the changed calls.
    pub fn stage3(
        &self,
        base: &Atlas,
        out: &Path,
        strict: bool,
        skip_all_tests: bool,
    ) -> Result<(Atlas, Vec<Value>), String> {
        if !skip_all_tests {
            self.all_tests()?;
        }
        let head = if self.cpp {
            self.updated(base, out)?
        } else {
            self.snapshot(out)?
        };
        let violations = graph_gate(base, &head, strict)?;
        Ok((head, violations))
    }
}

pub const NO_BENCH: &str = "--mode perf needs --bench-bin or --bench-cmd (C and C++: or --gbench)";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{atlas, run_args, temp};

    #[test]
    fn stage0_refuses_changes_and_new_files_under_a_readonly_prefix() {
        let dir = temp("stage0");
        let args = run_args(&[
            "--readonly-prefix",
            "benches/",
            "--readonly-prefix",
            "policy/",
        ]);
        let gate = Gate {
            wt: &dir,
            state: &dir,
            target_dir: None,
            args: &args,
            submodules: &[],
            cpp: false,
        };
        gate.git(&["init", "-q"]).unwrap();
        assert_eq!(gate.changed_paths().unwrap_err(), "no file was changed");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/한글.rs"), "").unwrap();
        gate.changed_paths().unwrap();
        // a file git does not track yet
        std::fs::create_dir_all(dir.join("benches")).unwrap();
        std::fs::write(dir.join("benches/new.rs"), "").unwrap();
        let e = gate.changed_paths().unwrap_err();
        assert!(
            e.starts_with("benches/new.rs was changed or added, and nothing under benches/"),
            "{e}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_nextest_filter_names_the_binary_of_a_repeated_test_name() {
        let mut a = atlas(&[("f", 1, "fn f() {}")], &[], &[], &[]);
        let test = |id: &str, name: &str, krate: &str| {
            let v = serde_json::json!({"id": id, "name": name, "crate": krate, "entry": ["f"]});
            serde_json::from_value::<Test>(v).unwrap()
        };
        a.tests = Some(vec![
            test("core::lib:core::tests::one", "tests::one", "core"),
            test("core::test:store::round_trip", "round_trip", "core"),
            test("api::test:http::round_trip", "round_trip", "api"),
        ]);
        let engine = atlas_engine::Engine::new(&a).unwrap();
        let found = atlas_engine::tests_for(&a, &engine.view(0), &["f"], None).tests;
        assert_eq!(found.len(), 3);
        assert_eq!(
            nextest_filter(&a, &found),
            "(package(=core) & kind(test) & binary(=store) & test(=round_trip)) | \
             (package(=api) & kind(test) & binary(=http) & test(=round_trip)) | test(=tests::one)"
        );
        let one = &found[2..];
        assert_eq!(
            test_args(&a, one, true),
            ["nextest", "run", "--workspace", "-E", "test(=tests::one)"]
        );
        assert_eq!(
            test_args(&a, one, false),
            ["test", "--workspace", "--", "--exact", "tests::one"]
        );
        // more names than a command line holds: every test
        let many: Vec<TestMatch> = (0..2000)
            .map(|i| TestMatch {
                name: format!("tests::number_{i}"),
                ..found[2].clone()
            })
            .collect();
        assert_eq!(
            test_args(&a, &many, true),
            ["nextest", "run", "--workspace"]
        );
        assert_eq!(test_args(&a, &many, false), ["test", "--workspace"]);
    }

    const LINUX: &str = r#"{"schema_version": 2, "primary_metric": "instructions", "results": [
        {"command": "before", "summary": {
            "instructions": {"count": 10, "mean": 1010.0, "median": 1000.0, "min": 990.0, "max": 1100.0},
            "memory_peak_resident": {"unit": "byte", "count": 10, "mean": 2048.0, "median": 2000.0},
            "time_wall_clock": {"unit": "second", "count": 10, "mean": 0.5, "median": 0.5}}},
        {"command": "after", "summary": {
            "instructions": {"count": 10, "mean": 810.0, "median": 800.0, "min": 790.0, "max": 900.0},
            "memory_peak_resident": {"unit": "byte", "count": 10, "mean": 3100.0, "median": 3000.0},
            "time_wall_clock": {"unit": "second", "count": 10, "mean": 0.6, "median": 0.6}}}]}"#;
    const WINDOWS: &str = r#"{"schema_version": 2, "primary_metric": "time_wall_clock", "results": [
        {"command": "before", "summary": {"time_wall_clock": {"unit": "second", "median": 0.50}}},
        {"command": "after", "summary": {"time_wall_clock": {"unit": "second", "median": 0.49}}}]}"#;

    #[test]
    fn hyperfine_json_gives_instructions_or_wall_clock_and_the_peak_memory() {
        let [b, a] = parse_hyperfine(LINUX).unwrap();
        assert_eq!(
            (b.metric.as_str(), b.value, b.rss),
            ("instructions", 1000.0, Some(2000.0))
        );
        assert_eq!((a.value, a.rss), (800.0, Some(3000.0)));
        let [b, a] = parse_hyperfine(WINDOWS).unwrap();
        assert_eq!(
            (b.metric.as_str(), b.value, b.rss),
            ("time_wall_clock", 0.50, None)
        );
        assert_eq!(a.value, 0.49);
        assert!(parse_hyperfine(r#"{"results": [{"summary": {}}]}"#).is_err());
        assert!(parse_hyperfine("not json").is_err());
    }

    #[test]
    fn a_bench_command_is_read_at_its_last_number() {
        assert_eq!(last_number("warmup 3 runs\ntime: 12.5ms\n"), Some(12.5));
        assert_eq!(last_number("instructions 1e3 (total)"), Some(1000.0));
        assert_eq!(last_number("100\r\n"), Some(100.0));
        assert_eq!(last_number("no digits here"), None);
    }

    #[test]
    fn a_change_under_the_speedup_is_refused_and_memory_only_when_a_limit_is_given() {
        let [b, a] = parse_hyperfine(LINUX).unwrap();
        let bench = Bench::new(&b, &a);
        assert_eq!((bench.speedup_pct, bench.rss_pct), (20.0, Some(50.0)));
        // the memory growth is recorded and passes without a limit
        assert_eq!(bench.verdict(5.0, None), Ok(()));
        assert_eq!(bench.verdict(5.0, Some(60.0)), Ok(()));
        let e = bench.verdict(5.0, Some(10.0)).unwrap_err();
        assert_eq!(e, "peak memory grew 50.00%, more than --max-rss-pct 10");
        let e = bench.verdict(25.0, None).unwrap_err();
        assert_eq!(
            e,
            "instructions went from 1000 to 800: 20.00% faster, and 25% is needed"
        );

        let [b, a] = parse_hyperfine(WINDOWS).unwrap();
        let bench = Bench::new(&b, &a);
        assert!(
            bench
                .verdict(5.0, None)
                .unwrap_err()
                .contains("2.00% faster")
        );
        assert_eq!(bench.rss_pct, None);
        assert!(
            bench
                .verdict(1.0, Some(10.0))
                .unwrap_err()
                .starts_with("--max-rss-pct needs")
        );
        assert_eq!(
            serde_json::to_value(&bench).unwrap()["rssPct"],
            Value::Null,
            "the log says the memory was not measured"
        );
    }

    #[test]
    fn a_lost_call_fails_a_refactoring_and_is_only_listed_for_an_optimization() {
        let functions = [("a", 1, "fn a() {\n    b()\n}"), ("b", 4, "fn b() {}")];
        let base = atlas(&functions, &[("a", "b", 0)], &[], &[]);
        let head = atlas(&functions, &[], &[], &[]);
        assert_eq!(graph_gate(&base, &base, true), Ok(Vec::new()));
        let e = graph_gate(&base, &head, true).unwrap_err();
        assert!(
            e.contains(r#""from":"a""#) && e.contains(r#""to":"b""#),
            "{e}"
        );
        let listed = graph_gate(&base, &head, false).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["from"], "a");
    }
}
