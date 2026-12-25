//! The four gates a change passes before it is committed. Each one passes or returns the reason as
//! text, which is logged and goes into the agent's next prompt.
//!
//! What is specific to a cargo workspace is in [`Gate::check_build`], [`Gate::selected_tests`],
//! [`Gate::all_tests`], [`Gate::build_bin`] and [`Gate::snapshot`]; each has a branch for a C or C++
//! repository ([`Gate::cpp`]), whose commands are in [`crate::cpp`].

use crate::config::{
    self, Build, ComplexityGate, Config, Objective, Oracle, TemplateVars, TimeMetric, Workload,
};
use crate::measure::{
    self, MeasureObjective, MeasureTimeMetric, ParetoThresholds, Stage2Verdict, WorkloadBench,
};
use crate::{
    RunArgs,
    cdb_remap::{self, Coverage},
    cpp,
};
use anyhow::Context as _;
use atlas_engine::{
    Engine, GraphDiffOptions, MetricsSidecar, TestMatch, compute_static_metrics, graph_diff,
};
use atlas_model::Atlas;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::{Function, Test};
use serde::Serialize;
use serde_json::Value;
use std::io::Read as _;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

#[derive(Debug, Clone)]
pub struct Stage2Bench {
    pub workloads: Vec<WorkloadBench>,
    pub holdouts: Vec<WorkloadBench>,
    pub verdict: Stage2Verdict,
}

fn bench_limits(cfg: &Config) -> (MeasureObjective, ParetoThresholds) {
    thresholds(cfg.target.objective, &cfg.gate)
}
pub fn thresholds(
    objective: Objective,
    g: &crate::config::Gate,
) -> (MeasureObjective, ParetoThresholds) {
    (
        objective,
        ParetoThresholds {
            min_speedup_pct: g.min_speedup_pct,
            min_rss_reduction_pct: g.min_rss_reduction_pct,
            max_rss_regression_pct: g.max_rss_regression_pct,
            max_speed_regression_pct: g.max_speed_regression_pct,
        },
    )
}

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

/// The build report of a C or C++ run's first commit.
const S0_REPORT: &str = "s0-report.json";
/// The report of the commit that base.json describes.
const PARENT_REPORT: &str = "parent-report.json";
/// The report of the tree that head.json in the same folder describes.
pub const CANDIDATE_REPORT: &str = "candidate-report.json";

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    fs::copy(from, to)
        .map(drop)
        .map_err(|e| format!("copy {} to {}: {e}", from.display(), to.display()))
}

/// The CLI requires a fresh output name. Publish only after the child succeeds.
pub(crate) struct Pending<'a> {
    pub path: PathBuf,
    dest: &'a Path,
}

impl<'a> Pending<'a> {
    pub fn new(dest: &'a Path) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        loop {
            let mut name = dest.as_os_str().to_owned();
            name.push(format!(
                ".pending.{}.{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let path = PathBuf::from(name);
            if path.symlink_metadata().is_err() {
                return Self { path, dest };
            }
        }
    }
    pub fn publish(self) -> Result<(), String> {
        fs::rename(&self.path, self.dest).map_err(|e| format!("{}: {e}", self.dest.display()))
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub struct Gate<'a> {
    /// the worktree every command runs in
    pub wt: &'a Path,
    /// Shared baselines, control binary, and metrics for this run.
    pub run_state: &'a Path,
    /// Writable arm directory, equal to run_state for sequential runs.
    pub state: &'a Path,
    /// `--target-dir` as an absolute path
    pub target_dir: Option<PathBuf>,
    /// Frozen repo-atlas for this RSI run, including on resume.
    pub control_bin_dir: Option<PathBuf>,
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
            rss_pct: rss.map(|(b, a)| {
                if positive(b) && positive(a) {
                    (a - b) / b * 100.0
                } else {
                    f64::NAN
                }
            }),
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
        // 0 to 0 is NaN, which no comparison refuses.
        let measured = positive(*before)
            && positive(*after)
            && speedup_pct.is_finite()
            && rss_pct.is_none_or(f64::is_finite);
        if !measured {
            return Err(format!(
                "{metric} went from {before} to {after}: not a positive measurement"
            ));
        }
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
    let samples = [0, 1].map(|i| Sample {
        metric: metric.to_string(),
        value: median(i, metric).unwrap_or_default(),
        rss: median(i, "memory_peak_resident"),
    });
    for s in &samples {
        if !positive(s.value) {
            return Err(format!("hyperfine JSON: {metric} median {}", s.value));
        }
        if let Some(rss) = s.rss
            && !positive(rss)
        {
            return Err(format!("hyperfine JSON: memory_peak_resident median {rss}"));
        }
    }
    Ok(samples)
}

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

/// The last number in a bench command's output; a unit may follow it (`12.5ms`).
pub fn last_number(text: &str) -> Option<f64> {
    let number = |w: &str| {
        let mut start = w.find(|c: char| c.is_ascii_digit())?;
        let end = w.rfind(|c: char| c.is_ascii_digit())? + 1;
        for c in ['.', '-'] {
            // Not the hyphen or the dot of a name (`run-5`, `v.5`) or of `--5` and `...5`.
            if let Some(rest) = w[..start].strip_suffix(c)
                && !rest.ends_with(|p: char| p.is_alphanumeric() || p == c)
            {
                start = rest.len();
            }
        }
        w[start..end].parse().ok()
    };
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

/// Match graph_diff's two tiers, retaining even unchanged hashes for line-count checks.
fn base_matches(bf: &[Function], hf: &[Function]) -> Vec<Option<usize>> {
    let mut of_base = vec![None; bf.len()];
    let mut of_head = vec![None; hf.len()];
    for same_crate in [true, false] {
        let mut groups: FxHashMap<_, [Vec<usize>; 2]> = FxHashMap::default();
        for (side, functions, pairs) in [(0, bf, &of_base), (1, hf, &of_head)] {
            for (i, f) in functions.iter().enumerate() {
                if pairs[i].is_some() || (!same_crate && f.symbol.is_none()) {
                    continue;
                }
                let key = (
                    f.symbol.as_ref().unwrap_or(&f.id),
                    &f.file,
                    same_crate.then_some(&f.krate),
                );
                groups.entry(key).or_default()[side].push(i);
            }
        }
        for [bs, hs] in groups.values_mut() {
            bs.sort_by_key(|&i| bf[i].line);
            hs.sort_by_key(|&j| hf[j].line);
            for (&i, &j) in bs.iter().zip(hs.iter()) {
                (of_base[i], of_head[j]) = (Some(j), Some(i));
            }
        }
    }

    of_head
}

pub fn complexity_gate(base: &Atlas, head: &Atlas, limits: &ComplexityGate) -> Result<(), String> {
    let metrics = |a: &Atlas| {
        let engine = Engine::new(a).map_err(|e| e.to_string())?;
        Ok::<_, String>(compute_static_metrics(a, &engine.view(0)).by_id)
    };
    let (before, after) = (metrics(base)?, metrics(head)?);
    let (bf, hf) = (&base.base.functions, &head.base.functions);
    let mut errors = Vec::new();
    for (f, partner) in hf.iter().zip(base_matches(bf, hf)) {
        let b = partner.map(|i| before[&bf[i].id]).unwrap_or_default();
        let h = after[&f.id];
        for (name, limit, old, new) in [
            ("max_fn_lines", limits.max_fn_lines, b.lines, h.lines),
            (
                "max_fn_cyclomatic",
                limits.max_fn_cyclomatic,
                b.cyclomatic,
                h.cyclomatic,
            ),
            (
                "max_fn_nesting",
                limits.max_fn_nesting,
                b.max_nesting,
                h.max_nesting,
            ),
        ] {
            if let Some(max) = limit
                && new > max
                && new > old
            {
                let prior = if partner.is_some() {
                    format!("was {old}")
                } else {
                    "new function".into()
                };
                errors.push(format!(
                    "{}:{} {}: {new} exceeds {name} {max} ({prior})",
                    f.file, f.line, f.id
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

impl Gate<'_> {
    fn update_help(&self) -> anyhow::Result<String> {
        if self.control_bin_dir.is_some() {
            return cpp::update_help(&Self::control_bin_exe(self.run_state));
        }
        run(&mut self.at(shell("repo-atlas update --help"))).map_err(anyhow::Error::msg)
    }

    pub fn check_base(&self, base: &Atlas) -> anyhow::Result<()> {
        if cpp::is_cpp(base) {
            cpp::check_cpp_base_compat(base, cpp::supports_compile_units(&self.update_help()?))?;
        }
        Ok(())
    }

    fn at(&self, mut c: Command) -> Command {
        c.current_dir(self.wt);
        if let Some(dir) = &self.target_dir {
            c.env("CARGO_TARGET_DIR", dir);
        }
        if let Some(dir) = &self.control_bin_dir {
            let path = env::var_os("PATH").unwrap_or_default();
            let paths = std::iter::once(dir.clone()).chain(env::split_paths(&path));
            c.env(
                "PATH",
                env::join_paths(paths).expect("control-bin must fit in PATH"),
            );
            if let Some(lib) = frozen_libclang(dir) {
                c.env("LIBCLANG_PATH", lib);
            }
            // cmd.exe otherwise searches the candidate worktree before PATH.
            #[cfg(windows)]
            c.env("NoDefaultCurrentDirectoryInExePath", "1");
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

    pub fn ensure_submodules(&self) -> Result<(), String> {
        if self.wt.join(".gitmodules").is_file()
            && self
                .git(&["submodule", "status"])?
                .lines()
                .any(|s| s.starts_with('-'))
        {
            self.git(&["submodule", "update", "--init", "--recursive"])?;
        }
        Ok(())
    }

    fn resolve_path(&self, path: &Path) -> PathBuf {
        if self.args.config.is_none() {
            return path.to_owned();
        }
        config::render_path(
            self.wt,
            self.state,
            self.target_dir.as_deref(),
            &path.to_string_lossy(),
        )
    }

    pub fn resolved_build_dir(&self) -> PathBuf {
        self.resolve_path(&self.args.build_dir)
    }

    pub fn resolved_compile_commands(&self) -> PathBuf {
        self.resolve_path(&cpp::compile_commands(self.args))
    }

    pub fn check_build(&self) -> Result<(), String> {
        if self.cpp {
            let rsi = self.args.config.is_some();
            if !rsi {
                self.ensure_submodules()?;
            }
            if let Some(cmd) = &self.args.build_cmd {
                return self.run_cmd(cmd, None);
            }
            let cmake = if rsi { cpp::cmake_release } else { cpp::cmake };
            for cmd in cmake(&self.resolved_build_dir()) {
                run(&mut self.at(cmd))?;
            }
            return Ok(());
        }
        run(&mut self.cargo(&["check", "--workspace"]))?;
        run(&mut self.cargo(&["check", "--workspace", "--tests"])).map(drop)
    }

    fn selected_tests(&self, atlas: &Atlas, tests: &[TestMatch]) -> Result<bool, String> {
        if self.cpp {
            // names ctest does not know (a test binary registered as one test): every test
            let (command, all) = cpp::ctest(&self.resolved_build_dir(), tests);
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
            return run(&mut self.at(cpp::ctest(&self.resolved_build_dir(), &[]).0)).map(drop);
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

    /// The worktree's atlas, made by `--atlas-cmd` into `out`. C and C++: also its report, into
    /// [`CANDIDATE_REPORT`].
    pub fn snapshot(&self, out: &Path) -> Result<Atlas, String> {
        let mut cmd = self.render_cmd(&self.args.atlas_cmd, Default::default());
        if self.cpp && self.args.atlas_cmd == crate::DEFAULT_ATLAS_CMD {
            cmd.push_str(&format!(
                " --lang cpp --compile-commands \"{}\"",
                self.resolved_compile_commands().display()
            ));
        }
        let tmp = Pending::new(out);
        let report = self.state.join(CANDIDATE_REPORT);
        let report = Pending::new(&report);
        // The first atlas of a run without --config decides whether the repository is C or C++.
        let detects = self.args.atlas_cmd == crate::DEFAULT_ATLAS_CMD
            && !self.wt.join("Cargo.toml").is_file();
        if self.cpp || detects {
            cmd.push_str(&format!(" --report \"{}\"", report.path.display()));
        }
        cmd.push_str(&format!(" --out \"{}\"", tmp.path.display()));
        run(&mut self.at(shell(&cmd)))?;
        let atlas = crate::load_atlas(&tmp.path).map_err(|e| format!("{e:#}"))?;
        self.check_base(&atlas).map_err(|e| e.to_string())?;
        if cpp::is_cpp(&atlas) {
            // A custom --atlas-cmd can ignore --report.
            if !report.path.is_file() {
                self.assume_report(&atlas, &report.path)?;
            }
            report.publish()?;
        }
        tmp.publish()?;
        Ok(atlas)
    }

    fn assume_report(&self, atlas: &Atlas, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec(&cpp::assumed_coverage(atlas)).map_err(|e| e.to_string())?;
        crate::export::atomic(path, &json).map_err(|e| format!("{e:#}"))
    }

    /// Sets the reports that candidates are compared with, for the `base` a run starts from.
    /// `built` says that [`Gate::snapshot`] just made it. --resume keeps the report of S0.
    pub fn start_reports(&self, base: &Atlas, built: bool) -> Result<(), String> {
        if !cpp::is_cpp(base) {
            return Ok(());
        }
        let resume = self.args.resume;
        let [s0, parent] = [S0_REPORT, PARENT_REPORT].map(|name| self.run_state.join(name));
        if built {
            copy(&self.state.join(CANDIDATE_REPORT), &parent)?;
        } else if !resume || !parent.exists() {
            self.assume_report(base, &parent)?;
        }
        if !resume || !s0.exists() {
            copy(&parent, &s0)?;
        }
        Ok(())
    }

    /// The report of the candidate in `state` becomes the parent's. Only for a promoted one.
    pub fn promote_report(&self, state: &Path) -> anyhow::Result<()> {
        if self.cpp {
            let parent = self.run_state.join(PARENT_REPORT);
            copy(&state.join(CANDIDATE_REPORT), &parent).map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }

    /// Refuses a C or C++ candidate that made a TU worse or whose index lacks what `changed` affects.
    pub fn check_coverage(&self, changed: &[String]) -> Result<(), String> {
        if !self.cpp {
            return Ok(());
        }
        let load = |path: PathBuf| -> Result<Coverage, String> {
            let shown = |e: String| format!("{}: {e}", path.display());
            let data = fs::read(&path).map_err(|e| shown(e.to_string()))?;
            serde_json::from_slice(&data).map_err(|e| shown(e.to_string()))
        };
        // An agent can also change scripts and data, and a deleted source has no TU left.
        let sources: Vec<String> = (changed.iter())
            .filter(|f| cpp::is_c_file(f) && self.wt.join(f).is_file())
            .cloned()
            .collect();
        cdb_remap::check_coverage_v2(
            &load(self.run_state.join(S0_REPORT))?,
            &load(self.run_state.join(PARENT_REPORT))?,
            &load(self.state.join(CANDIDATE_REPORT))?,
            &sources,
        )
        .map_err(|e| e.to_string())
    }

    /// The atlas of a C or C++ worktree: `repo-atlas update` against the harness's `base.json` (the
    /// file of `base`), its delta applied to `base` and written to `out`.
    fn updated(&self, base: &Atlas, out: &Path) -> Result<Atlas, String> {
        let delta = self.state.join("delta.json");
        let cdb = self.resolved_compile_commands();
        let no_ir = self
            .args
            .atlas_cmd
            .split_whitespace()
            .any(|t| t == "--no-ir");
        let report = self.state.join(CANDIDATE_REPORT);
        let parent = self.run_state.join(PARENT_REPORT);
        let help = self.update_help().map_err(|e| e.to_string())?;
        let base_report = cpp::supports_v060_update(&help) && parent.exists();
        let delta = Pending::new(&delta);
        let report = Pending::new(&report);
        let cmd = cpp::update(
            &self.state.join("base.json"),
            &cdb,
            &delta.path,
            &report.path,
            base_report.then_some(parent.as_path()),
            no_ir,
        );
        run(&mut self.at(shell(&cmd)))?;
        let read = |p: &Path| fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
        let coverage = serde_json::from_str(&read(&report.path)?).map_err(|e| e.to_string())?;
        let head = cpp::apply_update(base, &read(&delta.path)?, &coverage)?;
        report.publish()?;
        delta.publish()?;
        let json = serde_json::to_vec(&head).map_err(|e| e.to_string())?;
        crate::export::atomic(out, &json).map_err(|e| e.to_string())?;
        Ok(head)
    }

    /// Stage 0: something changed, nothing under a read-only prefix did (new files included), and
    /// the workspace compiles. Returns the changed paths.
    pub fn stage0(&self) -> Result<Vec<String>, String> {
        let changed = self.changed_paths()?;
        self.check_build()?;
        Ok(changed)
    }

    /// Stages every change and returns the paths.
    pub fn changed_paths(&self) -> Result<Vec<String>, String> {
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
        Ok(changed.split_terminator('\0').map(str::to_owned).collect())
    }

    /// Count the changes staged by changed_paths. Binary files and pure renames add zero.
    pub fn check_changed_loc(&self, limit: Option<usize>) -> Result<usize, String> {
        let diff = self.git(&["diff", "--cached", "--numstat", "-M"])?;
        let mut files = Vec::new();
        let mut total = 0;
        for line in diff.lines() {
            let mut fields = line.splitn(3, '\t');
            let count = |s: &str| s.parse::<usize>().unwrap_or(0);
            if let (Some(add), Some(del), Some(path)) =
                (fields.next(), fields.next(), fields.next())
            {
                let loc = count(add) + count(del);
                total += loc;
                if loc > 0 {
                    files.push((loc, path));
                }
            }
        }
        if let Some(max) = limit
            && total > max
        {
            files.sort_by_key(|&(loc, _)| std::cmp::Reverse(loc));
            let top = files
                .iter()
                .take(5)
                .map(|(loc, path)| format!("{path} ({loc})"))
                .collect::<Vec<_>>();
            return Err(format!(
                "{total} changed lines exceed limit {max}: {}",
                top.join(", ")
            ));
        }
        Ok(total)
    }

    /// Stage 1: the tests that reach the function, then `--extra-check`.
    pub fn stage1(&self, atlas: &Atlas, tests: &[TestMatch]) -> Result<bool, String> {
        let ran_all_tests = self.stage1_rsi(atlas, tests, None)?;
        self.run_extra_check(None)?;
        Ok(ran_all_tests)
    }

    pub fn stage1_rsi(
        &self,
        atlas: &Atlas,
        tests: &[TestMatch],
        build: Option<&Build>,
    ) -> Result<bool, String> {
        if let Some(cmd) = &self.args.test_cmd {
            let bin = build.filter(|_| self.cpp).map(|b| self.release_bin(b));
            self.run_cmd(cmd, bin.as_deref())?;
            return Ok(true);
        }
        Ok(!tests.is_empty() && self.selected_tests(atlas, tests)?)
    }

    pub fn run_extra_check(&self, bin: Option<&Path>) -> Result<(), String> {
        if let Some(cmd) = &self.args.extra_check {
            self.run_cmd(cmd, bin)?;
        }
        Ok(())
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
        let n =
            last_number(&out).ok_or_else(|| format!("--bench-cmd printed no number:\n{out}"))?;
        if positive(n) {
            Ok(n)
        } else {
            Err(format!(
                "--bench-cmd printed {n}, not a positive number:\n{out}"
            ))
        }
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
    /// and the changed calls. `changed` is what [`Gate::changed_paths`] staged.
    pub fn stage3(
        &self,
        base: &Atlas,
        out: &Path,
        changed: &[String],
        strict: bool,
        skip_all_tests: bool,
    ) -> Result<(Atlas, Vec<Value>), String> {
        if !skip_all_tests {
            self.all_tests()?;
        }
        let head = if self.cpp {
            let head = self.updated(base, out)?;
            self.check_coverage(changed)?;
            head
        } else {
            self.snapshot(out)?
        };
        let violations = graph_gate(base, &head, strict)?;
        Ok((head, violations))
    }
}

pub const NO_BENCH: &str = "--mode perf needs --bench-bin or --bench-cmd (C and C++: or --gbench)";

fn clear_scratch(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("remove {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

#[derive(Debug)]
pub struct ResolvedControl {
    pub bin: PathBuf,
    /// The libclang package npm installed next to the native one.
    pub libclang_path: Option<PathBuf>,
}

/// The native repo-atlas behind `input`: a path, or a bare name to look up on PATH. The scripts npm
/// installs break when copied away from node_modules, so they are followed to the platform package.
pub fn resolve_control_bin(input: &Path) -> anyhow::Result<ResolvedControl> {
    if input.components().count() > 1 {
        return resolve_control_file(input);
    }
    find_control_bin(input, &env::var_os("PATH").unwrap_or_default())
}

fn find_control_bin(name: &Path, path: &std::ffi::OsStr) -> anyhow::Result<ResolvedControl> {
    let mut names = vec![name.as_os_str().to_owned()];
    if cfg!(windows) && name.extension().is_none() {
        let exts = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        names = exts
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| {
                let mut file = names[0].clone();
                file.push(ext.to_ascii_lowercase());
                file
            })
            .collect();
    }
    let mut skipped = String::new();
    for bin in env::split_paths(path).flat_map(|dir| names.iter().map(move |n| dir.join(n))) {
        let Ok(meta) = bin.metadata() else { continue };
        #[cfg(unix)]
        let runs = meta.permissions().mode() & 0o111 != 0;
        #[cfg(not(unix))]
        let runs = true;
        if meta.is_file() && runs {
            match resolve_control_file(&bin) {
                Ok(found) => return Ok(found),
                Err(e) => skipped.push_str(&format!("\nskipped {e:#}")),
            }
        }
    }
    anyhow::bail!(
        "native {} not found on PATH, pass --control-bin with the native executable{skipped}",
        name.display()
    )
}

fn resolve_control_file(input: &Path) -> anyhow::Result<ResolvedControl> {
    let shown = || input.display().to_string();
    let mut magic = Vec::new();
    fs::File::open(input)
        .and_then(|f| f.take(2).read_to_end(&mut magic))
        .with_context(shown)?;
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("");
    let ext = ext.to_ascii_lowercase();
    if magic != b"#!" && !matches!(ext.as_str(), "js" | "cmd" | "bat" | "ps1") {
        return Ok(ResolvedControl {
            bin: std::path::absolute(input)?,
            libclang_path: None,
        });
    }
    let text = String::from_utf8_lossy(&fs::read(input)?).into_owned();
    let mut js = std::path::absolute(input)?;
    if ext != "js" && !text.contains("require('./run')") {
        js.set_file_name(
            shim_target(&text)
                .with_context(|| format!("{} is not an npm repo-atlas wrapper", shown()))?,
        );
    }
    let js = js
        .canonicalize()
        .with_context(|| format!("{}: {}", shown(), js.display()))?;
    // Windows puts \\?\ on a canonical path, which the libclang loader does not find.
    let js = match js.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => js,
    };
    let os = match env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        os => os,
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        arch => arch,
    };
    let package = format!("repo-atlas-{os}-{arch}");
    let exe = format!("repo-atlas{}", env::consts::EXE_SUFFIX);
    let bin = npm_file(&js, &package, "bin", |name| name == exe).with_context(|| {
        format!(
            "{}: missing platform package @bitefoundry/{package}. Reinstall without --omit=optional or pass --control-bin with the native executable",
            shown()
        )
    })?;
    let (dir, lib) = match os {
        "win32" => ("bin", "libclang.dll"),
        "darwin" => ("lib", "libclang.dylib"),
        _ => ("lib", "libclang.so"),
    };
    let clang = format!("repo-atlas-clang-{os}-{arch}");
    Ok(ResolvedControl {
        bin,
        libclang_path: npm_file(&js, &clang, dir, |name| {
            name == lib || os == "linux" && name.starts_with("libclang.so.")
        }),
    })
}

/// The path of repo-atlas.js in a shim, relative to the shim's folder. npm and pnpm write it in
/// quotes after `%dp0%\`, `%~dp0\` or `$basedir/`.
fn shim_target(text: &str) -> Option<String> {
    let end = text.find("repo-atlas.js")? + "repo-atlas.js".len();
    let start = text[..end].rfind('"')? + 1;
    let path = text[start..end].replace('\\', "/");
    ["%dp0%", "%~dp0", "$basedir"]
        .iter()
        .find_map(|base| path.strip_prefix(base))
        .map(|rest| rest.trim_start_matches('/').to_owned())
}

/// A file of an @bitefoundry package, found as node resolves it from `js`: the nearest
/// node_modules above, then the folder beside the wrapper's own package.
fn npm_file(js: &Path, package: &str, dir: &str, named: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let above = js.ancestors().skip(1);
    above
        .map(|p| p.join("node_modules").join("@bitefoundry"))
        .chain(js.ancestors().nth(3).map(Path::to_owned))
        .find_map(|scope| {
            fs::read_dir(scope.join(package).join(dir))
                .ok()?
                .flatten()
                .filter(|e| e.file_name().to_str().is_some_and(&named))
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .min()
        })
}

/// The libclang frozen with a control binary, unless the user set LIBCLANG_PATH.
pub fn frozen_libclang(control_bin_dir: &Path) -> Option<String> {
    if env::var_os("LIBCLANG_PATH").is_none_or(|v| v.is_empty()) {
        fs::read_to_string(control_bin_dir.join("libclang.path")).ok()
    } else {
        None
    }
}

/// Several profile roots need a control binary that takes them. Call before profiling.
pub(crate) fn check_multi_root(control_bin: &Path, roots: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(
        roots.len() < 2 || Gate::control_bin_supports_multi_root(control_bin)?,
        "upgrade --control-bin to 0.8.0+ for several profile.roots"
    );
    Ok(())
}

impl Gate<'_> {
    pub fn control_bin_exe(state: &Path) -> PathBuf {
        state
            .join("control-bin")
            .join(format!("repo-atlas{}", env::consts::EXE_SUFFIX))
    }

    /// Whether `ingest-profile` of a frozen binary takes several roots. It has since v0.8.0,
    /// with `--root-if-stacks`.
    pub(crate) fn control_bin_supports_multi_root(control_bin: &Path) -> anyhow::Result<bool> {
        run(Command::new(control_bin).args(["ingest-profile", "--help"]))
            .map(|help| help.contains("--root-if-stacks"))
            .map_err(anyhow::Error::msg)
    }

    pub fn freeze_control_bin(state: &Path, control_bin: Option<&Path>) -> Result<PathBuf, String> {
        let dest = Self::control_bin_exe(state);
        let dir = state.join("control-bin");
        env::join_paths([&dir]).map_err(|e| format!("{}: {e}", dir.display()))?;
        let control = resolve_control_bin(control_bin.unwrap_or(Path::new("repo-atlas")))
            .map_err(|e| format!("{e:#}"))?;
        let source = control.bin;
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if let Some(lib) = control.libclang_path {
            fs::write(dir.join("libclang.path"), lib.to_string_lossy().as_bytes())
                .map_err(|e| format!("libclang.path: {e}"))?;
        }
        fs::copy(&source, &dest)
            .map_err(|e| format!("copy {} to {}: {e}", source.display(), dest.display()))?;
        #[cfg(unix)]
        {
            let mode = fs::metadata(&dest)
                .map_err(|e| e.to_string())?
                .permissions()
                .mode();
            fs::set_permissions(&dest, fs::Permissions::from_mode(mode | 0o100))
                .map_err(|e| format!("{}: {e}", dest.display()))?;
        }
        Ok(dir)
    }

    fn profile_bin(&self, build: &Build) -> PathBuf {
        config::resolve_profile_bin(self.wt, self.state, self.target_dir.as_deref(), build)
    }

    pub fn release_bin(&self, build: &Build) -> PathBuf {
        config::resolve_release_bin(
            self.wt,
            self.state,
            self.target_dir.as_deref(),
            build,
            self.cpp,
        )
    }

    pub fn build_rsi_release(&self, build: &Build) -> Result<PathBuf, String> {
        if self.cpp {
            self.check_build()?;
        } else if let Some(cmd) = &build.build_cmd {
            self.run_cmd(cmd, None)?;
        } else {
            run(&mut self.cargo(&["build", "--release", "--bin", &build.release_bin]))?;
        }
        self.verify_rsi_release(build)
    }

    pub fn verify_rsi_release(&self, build: &Build) -> Result<PathBuf, String> {
        let bin = self.release_bin(build);
        if !bin.is_file() {
            return Err(format!("release build did not create {}", bin.display()));
        }
        self.check_static_baseline(&bin)?;
        Ok(bin)
    }

    #[cfg(not(target_os = "linux"))]
    fn check_static_baseline(&self, _bin: &Path) -> Result<(), String> {
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn check_static_baseline(&self, bin: &Path) -> Result<(), String> {
        if let Ok(libs) = run(Command::new("ldd").arg(bin)) {
            self.check_libraries(bin, &libs)?;
        }
        Ok(())
    }

    #[cfg(any(test, target_os = "linux"))]
    fn check_libraries(&self, bin: &Path, libs: &str) -> Result<(), String> {
        let roots: Vec<_> = [
            Some(self.wt),
            self.target_dir.as_deref(),
            Some(&self.resolved_build_dir()),
        ]
        .into_iter()
        .flatten()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
        for line in libs.lines() {
            let path = line.split_once("=>").map_or(line, |(_, path)| path).trim();
            let path = Path::new(path.rsplit_once(" (").map_or(path, |(p, _)| p));
            if path.is_absolute()
                && let Ok(lib) = path.canonicalize()
                && roots.iter().any(|root| lib.starts_with(root))
            {
                return Err(format!(
                    "{} dynamically links {} inside the build/worktree directory; overwriting it invalidates before/after A/B measurements. Link statically (e.g. -DBUILD_SHARED_LIBS=OFF).",
                    bin.display(),
                    lib.display()
                ));
            }
        }
        Ok(())
    }

    pub fn staged_diff_shortstat(&self) -> Result<String, String> {
        Ok(self
            .git(&["diff", "--cached", "--shortstat"])?
            .trim()
            .to_owned())
    }

    /// What the staged change adds, as a learning row and a prompt show it.
    pub fn staged_diff_digest(&self) -> Result<String, String> {
        let mut c = Command::new("git");
        c.args([
            "-c",
            "core.quotepath=false",
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-color",
            "-U0",
        ]);
        let out = self.at(c).output().map_err(|e| e.to_string())?;
        Ok(crate::patch::digest(&out.stdout))
    }

    fn run_cmd(&self, cmd: &str, bin: Option<&Path>) -> Result<(), String> {
        let vars = TemplateVars {
            bin,
            ..Default::default()
        };
        run(&mut self.at(shell(&self.render_cmd(cmd, vars)))).map(drop)
    }

    fn render_cmd(&self, cmd: &str, vars: TemplateVars<'_>) -> String {
        if self.args.config.is_none() {
            return cmd.to_owned();
        }
        self.render_vars(cmd, vars)
    }

    fn render_vars(&self, cmd: &str, vars: TemplateVars<'_>) -> String {
        config::render_template(
            cmd,
            &TemplateVars {
                worktree: Some(self.wt),
                state: Some(self.state),
                target_dir: Some(
                    self.target_dir
                        .as_deref()
                        .unwrap_or(&self.wt.join("target")),
                ),
                corpus: vars.corpus.or(self.args.corpus.as_deref()),
                ..vars
            },
        )
    }

    fn render(
        &self,
        cmd: &str,
        corpus: &Path,
        bin: &Path,
        profile_bin: &Path,
        out: &Path,
    ) -> String {
        self.render_vars(
            cmd,
            TemplateVars {
                bin: Some(bin),
                profile_bin: Some(profile_bin),
                out: Some(out),
                corpus: Some(corpus),
                ..Default::default()
            },
        )
    }

    fn render_argv(
        &self,
        w: &Workload,
        corpus: &Path,
        bin: &Path,
        profile: &Path,
        out: &Path,
    ) -> Result<Vec<String>, String> {
        Ok(measure::parse_direct_cmd(&w.cmd)?
            .iter()
            .map(|tok| self.render(tok, corpus, bin, profile, out))
            .collect())
    }

    fn capture(
        &self,
        w: &Workload,
        corpus: &Path,
        bin: &Path,
        profile_bin: &Path,
        out: &Path,
    ) -> Result<Vec<u8>, String> {
        let argv = self.render_argv(w, corpus, bin, profile_bin, out)?;
        let file = (w.oracle == Oracle::FileEqual).then_some(out);
        if file.is_none() && w.cmd.contains("{out}") {
            clear_scratch(out)?;
        }
        measure::run_oracle_capture_argv(self.wt, &argv, file, self.control_bin_dir.as_deref())
            .map_err(|e| format!("{}: {e}", w.name))
    }

    pub fn capture_rsi_baselines(
        &self,
        cfg: &Config,
        corpus: &Path,
        bin: &Path,
    ) -> Result<(), String> {
        let baseline = self.run_state.join("baseline");
        let scratch = self.state.join("scratch");
        for dir in [&baseline, &scratch] {
            fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let profile = self.profile_bin(&cfg.build);
        for w in &cfg.workloads {
            let out = scratch.join(format!("baseline-{}.out", w.name));
            let bytes = self.capture(w, corpus, bin, &profile, &out)?;
            let golden = baseline.join(format!("{}.out", w.name));
            fs::write(&golden, bytes).map_err(|e| format!("{}: {e}", golden.display()))?;
        }
        Ok(())
    }

    /// An oracle or execution error aborts the stage. A Pareto rejection retains the measurements for the log.
    #[cfg(test)]
    pub fn verify_rsi_stage2(
        &self,
        cfg: &Config,
        corpus: &Path,
        before_bin: &Path,
        after_bin: &Path,
    ) -> Result<(Vec<WorkloadBench>, Result<(), String>), String> {
        measure::check_rss_platform(cfg!(windows), cfg.target.objective, &cfg.workloads)?;
        self.verify_rsi_stage2a_oracle(cfg, corpus, after_bin)?;
        self.verify_rsi_stage2b_bench(cfg, corpus, before_bin, after_bin)
    }

    pub fn verify_rsi_stage2a_oracle(
        &self,
        cfg: &Config,
        corpus: &Path,
        after_bin: &Path,
    ) -> Result<(), String> {
        let scratch = self.state.join("scratch");
        fs::create_dir_all(&scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
        let profile = self.profile_bin(&cfg.build);
        // Check every golden output before starting even the first warmup.
        let check = |w: &Workload| {
            let golden = self
                .run_state
                .join("baseline")
                .join(format!("{}.out", w.name));
            let expected = fs::read(&golden).map_err(|e| format!("{}: {e}", golden.display()))?;
            let out = scratch.join(format!("oracle-{}.out", w.name));
            let actual = self.capture(w, corpus, after_bin, &profile, &out)?;
            measure::compare_oracle_bytes(&w.name, &expected, &actual)
        };
        cfg.workloads
            .iter()
            .filter(|w| !w.holdout)
            .try_for_each(check)?;
        cfg.workloads
            .iter()
            .filter(|w| w.holdout)
            .try_for_each(check)
            .map_err(|_| measure::HOLDOUT_FAILED.into())
    }

    pub fn verify_rsi_stage2b_bench(
        &self,
        cfg: &Config,
        corpus: &Path,
        before_bin: &Path,
        after_bin: &Path,
    ) -> Result<(Vec<WorkloadBench>, Result<(), String>), String> {
        let benches = self.bench_group(cfg, corpus, before_bin, after_bin, false)?;
        let (objective, thresholds) = bench_limits(cfg);
        let own = config::workload_objectives(&cfg.workloads);
        let verdict = measure::pareto_verdict_per_workload(objective, &own, &thresholds, &benches);
        Ok((benches, verdict))
    }

    fn bench_group(
        &self,
        cfg: &Config,
        corpus: &Path,
        before_bin: &Path,
        after_bin: &Path,
        holdout: bool,
    ) -> Result<Vec<WorkloadBench>, String> {
        let scratch = self.state.join("scratch");
        let profile = self.profile_bin(&cfg.build);
        let g = &cfg.gate;
        let metric = match g.time_metric {
            TimeMetric::Instructions => MeasureTimeMetric::Instructions,
            TimeMetric::Wall => MeasureTimeMetric::Wall,
        };
        let json = scratch.join("hf.json");
        let mut benches = Vec::new();
        for w in cfg.workloads.iter().filter(|w| w.holdout == holdout) {
            let out = scratch.join(format!("bench-{}.out", w.name));
            let file =
                (w.oracle == Oracle::FileEqual || w.cmd.contains("{out}")).then_some(out.as_path());
            let command = |bin: &Path| {
                self.render_argv(w, corpus, bin, &profile, &out)
                    .map(|argv| measure::quote_for_hyperfine(&argv))
            };
            let (before, after) = (command(before_bin)?, command(after_bin)?);
            let run_one = |is_after| {
                let cmd = if is_after { &after } else { &before };
                measure::run_once_hyperfine_with_metric(
                    self.wt,
                    &json,
                    cmd,
                    file,
                    self.control_bin_dir.as_deref(),
                    metric,
                )
            };
            benches.push(measure::measure_pairs(
                &w.name, metric, g.ab_pairs,
                false, // Classify missing RSS after measuring every pair.
                run_one,
            )?);
        }
        Ok(benches)
    }

    pub fn verify_rsi_stage2b_with_holdouts(
        &self,
        cfg: &Config,
        corpus: &Path,
        before_bin: &Path,
        after_bin: &Path,
    ) -> Result<Stage2Bench, String> {
        self.bench_with_holdouts(cfg, corpus, before_bin, after_bin, false)
    }

    pub fn verify_rsi_final(
        &self,
        cfg: &Config,
        corpus: &Path,
        round0_bin: &Path,
        final_bin: &Path,
    ) -> Result<Stage2Bench, String> {
        let profile = self.profile_bin(&cfg.build);
        for w in &cfg.workloads {
            let out = self
                .state
                .join("scratch")
                .join(format!("bench-{}.out", w.name));
            let argv = |bin: &Path| self.render_argv(w, corpus, bin, &profile, &out);
            if argv(round0_bin)? == argv(final_bin)? {
                return Err(format!(
                    "final_verify: workload {} rendered identical argv for Round-0 and final binaries",
                    w.name
                ));
            }
        }
        if let Err(reason) = self.verify_rsi_stage2a_oracle(cfg, corpus, final_bin) {
            let verdict = if reason == measure::HOLDOUT_FAILED {
                Stage2Verdict::Holdout
            } else {
                Stage2Verdict::Oracle(reason)
            };
            return Ok(Stage2Bench {
                workloads: vec![],
                holdouts: vec![],
                verdict,
            });
        }
        self.bench_with_holdouts(cfg, corpus, round0_bin, final_bin, true)
    }

    fn bench_with_holdouts(
        &self,
        cfg: &Config,
        corpus: &Path,
        before_bin: &Path,
        after_bin: &Path,
        final_verify: bool,
    ) -> Result<Stage2Bench, String> {
        let (workloads, train) =
            self.verify_rsi_stage2b_bench(cfg, corpus, before_bin, after_bin)?;
        let (objective, thresholds) = bench_limits(cfg);
        let own = config::workload_objectives(&cfg.workloads);
        let verdict = match train {
            Ok(()) => Stage2Verdict::Pass,
            Err(_) => measure::classify_train_verdict_per_workload(
                objective,
                &own,
                &thresholds,
                &workloads,
            ),
        };
        let mut result = Stage2Bench {
            workloads,
            holdouts: vec![],
            verdict,
        };
        if final_verify || result.verdict == Stage2Verdict::Pass {
            match self.bench_group(cfg, corpus, before_bin, after_bin, true) {
                Err(_) if final_verify => return Err(measure::HOLDOUT_FAILED.into()),
                Err(_) => result.verdict = Stage2Verdict::Holdout,
                Ok(holdouts) => {
                    if !matches!(result.verdict, Stage2Verdict::TrainRegression(_))
                        && measure::check_regressions_per_workload(
                            objective,
                            &own,
                            &thresholds,
                            &holdouts,
                        )
                        .is_err()
                    {
                        result.verdict = Stage2Verdict::Holdout;
                    }
                    result.holdouts = holdouts;
                }
            }
        }
        Ok(result)
    }

    pub fn run_rsi_profile(
        &self,
        cfg: &Config,
        corpus: &Path,
        release_bin: &Path,
    ) -> Result<bool, String> {
        let p = &cfg.profile;
        if p.cpu_cmd.is_empty() && p.mem_cmd.is_empty() {
            return Ok(false);
        }
        let roots = p.effective_roots();
        let control = format!("repo-atlas{}", env::consts::EXE_SUFFIX);
        let dir = self.control_bin_dir.as_deref().unwrap_or(Path::new(""));
        check_multi_root(&dir.join(control), &roots).map_err(|e| format!("{e:#}"))?;
        let scratch = self.state.join("scratch");
        fs::create_dir_all(&scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
        let tmp = scratch.join("metrics.next.json");
        clear_scratch(&tmp)?;
        let mut merge = false;
        let mut built = None;
        for (label, cmds) in [("cpu", &p.cpu_cmd), ("mem", &p.mem_cmd)] {
            if cmds.is_empty() {
                continue;
            }
            let cpu = label == "cpu";
            let profile_bin = config::resolve_channel_profile_bin(
                self.wt,
                self.state,
                self.target_dir.as_deref(),
                &cfg.build,
                cpu,
            );
            let build = config::channel_profile_build_cmd(&cfg.build, cpu);
            if let Some(cmd) = build {
                let rendered = self.render_cmd(
                    cmd,
                    TemplateVars {
                        bin: Some(release_bin),
                        profile_bin: Some(&profile_bin),
                        corpus: Some(corpus),
                        ..Default::default()
                    },
                );
                if built.as_deref() != Some(rendered.as_str()) {
                    run(&mut self.at(shell(&rendered)))?;
                    built = Some(rendered);
                }
            }
            // A standalone collector can profile the release binary without a profile build.
            if !profile_bin.is_file()
                && (build.is_some()
                    || config::channel_profile_bin(&cfg.build, cpu).is_some()
                    || cmds.iter().any(|cmd| cmd.contains("{profile_bin}")))
            {
                return Err(format!(
                    "{label} profile build did not create {}",
                    profile_bin.display()
                ));
            }
            let mut ingest = Command::new("repo-atlas");
            ingest
                .arg("ingest-profile")
                .arg(self.run_state.join("base.json"));
            for (k, cmd) in cmds.iter().enumerate() {
                let raw = scratch.join(format!("profile-{label}-{k}.json"));
                clear_scratch(&raw)?;
                clear_scratch(&raw.with_extension("syms.json"))?;
                let rendered = self.render(cmd, corpus, release_bin, &profile_bin, &raw);
                run(&mut self.at(shell(&rendered)))?;
                if !raw.is_file() {
                    return Err(format!("{label} profile did not create {}", raw.display()));
                }
                ingest.arg("--input").arg(raw);
            }
            for prefix in &p.strip_prefix {
                ingest
                    .arg("--strip-prefix")
                    .arg(self.render_cmd(prefix, Default::default()));
            }
            ingest.arg("--strip-prefix").arg(self.wt);
            if let Ok(source) = fs::read_to_string(self.run_state.join("before.wt"))
                && !source.trim().is_empty()
                && Path::new(source.trim()) != self.wt
            {
                ingest.arg("--strip-prefix").arg(source.trim());
            }
            for root in &roots {
                ingest.arg("--root").arg(root);
            }
            if merge {
                ingest.arg("--merge").arg(&tmp);
            }
            ingest.arg("--out").arg(&tmp);
            run(&mut self.at(ingest))?;
            // Check before the next channel merges: DHAT input also fills an empty CPU profile.
            let text = fs::read_to_string(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
            let sidecar = MetricsSidecar::from_json(&text)?;
            let empty = if cpu {
                sidecar.profile.is_empty()
            } else {
                sidecar.memory.is_empty()
            };
            if empty {
                return Err(format!(
                    "{label} profile maps to no atlas function, check profile.{label}_cmd, strip_prefix and root"
                ));
            }
            merge = true;
        }
        let head = self.git(&["rev-parse", "HEAD"])?;
        fs::rename(&tmp, self.run_state.join("metrics.json"))
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        fs::write(self.run_state.join("metrics.head"), head.trim())
            .map_err(|e| format!("metrics.head: {e}"))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{atlas, run_args, temp};
    use serde_json::json;

    fn test_gate<'a>(dir: &'a Path, args: &'a RunArgs) -> Gate<'a> {
        Gate {
            wt: dir,
            run_state: dir,
            state: dir,
            control_bin_dir: None,
            target_dir: None,
            args,
            submodules: &[],
            cpp: false,
        }
    }

    fn runtime_config() -> Config {
        let mut cfg: Config = toml::from_str(
            r#"
            version = 1
            [target]
            objective = "runtime"
            [build]
            release_bin = "app"
            [gate]
            ab_pairs = 6
            [[workloads]]
            name = "stdout"
            cmd = "rustc --version"
            oracle = "stdout-equal"
            [[workloads]]
            name = "file"
            cmd = 'cp "{bin}" "{out}"'
            oracle = "file-equal"
        "#,
        )
        .unwrap();
        if cfg!(windows) {
            cfg.workloads[1].cmd = "cmd /C copy /b {bin} {out}".into();
        }
        cfg
    }

    // A native executable lets Command exercise the same PATH lookup on Windows and Unix.
    fn mock_tool(dir: &Path, name: &str, source: &str) -> PathBuf {
        let bin = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        fs::write(dir.join("mock.rs"), source).unwrap();
        run(Command::new("rustc")
            .current_dir(dir)
            .args(["mock.rs", "-o"])
            .arg(&bin))
        .unwrap();
        bin
    }

    #[test]
    fn multi_root_support_is_read_from_the_help() {
        let dir = temp("multi-root-probe");
        let probe = |help: &str| {
            let source = format!(
                r#"fn main() {{
                    assert!(std::env::args().skip(1).eq(["ingest-profile", "--help"]));
                    println!("{help}");
                }}"#
            );
            Gate::control_bin_supports_multi_root(&mock_tool(&dir, "control", &source)).unwrap()
        };
        assert!(!probe("--root <ID>"));
        assert!(probe("--root <ID> --root-if-stacks <ID>"));
        assert!(Gate::control_bin_supports_multi_root(&dir.join("absent")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn path_lookup_skips_npm_shims() {
        let dir = temp("npm-shim");
        let find_control_bin = |path: &std::ffi::OsStr| {
            super::find_control_bin(Path::new("repo-atlas"), path)
                .ok()
                .map(|c| c.bin)
        };
        let shim = dir.join("repo-atlas");
        fs::write(&shim, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_control_bin(dir.as_os_str()), None);
        let native = Gate::freeze_control_bin(&dir, Some(Path::new("/bin/sh"))).unwrap();
        let path = env::join_paths([&dir, &native]).unwrap();
        assert_eq!(find_control_bin(&path), Some(Gate::control_bin_exe(&dir)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn npm_wrappers_resolve_to_the_platform_packages() {
        let dir = temp("npm-control");
        let os = match env::consts::OS {
            "windows" => "win32",
            "macos" => "darwin",
            os => os,
        };
        let arch = if cfg!(target_arch = "x86_64") {
            "x64"
        } else {
            "arm64"
        };
        let lib = match os {
            "win32" => "bin/libclang.dll",
            "darwin" => "lib/libclang.dylib",
            _ => "lib/libclang.so",
        };
        let put = |path: PathBuf, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            #[cfg(unix)]
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let same = |a: &Path, b: &Path| {
            assert_eq!(a.canonicalize().unwrap(), b.canonicalize().unwrap());
        };
        let modules = dir.join("node_modules");
        let scope = modules.join("@bitefoundry");
        let js = put(
            scope.join("repo-atlas/bin/repo-atlas.js"),
            "#!/usr/bin/env node\n'use strict';\nrequire('./run')('repo-atlas');\n",
        );
        let shims = [
            js.clone(),
            put(
                dir.join("repo-atlas.cmd"),
                "@ECHO off\r\n\"%_prog%\"  \"%dp0%\\node_modules\\@bitefoundry\\repo-atlas\\bin\\repo-atlas.js\" %*\r\n",
            ),
            put(
                modules.join(".bin/pnpm.cmd"),
                "@node  \"%~dp0\\..\\@bitefoundry\\repo-atlas\\bin\\repo-atlas.js\" %*\r\n",
            ),
            put(
                dir.join("repo-atlas.ps1"),
                "& \"node$exe\"  \"$basedir/node_modules/@bitefoundry/repo-atlas/bin/repo-atlas.js\" $args\n",
            ),
            put(
                modules.join(".bin/repo-atlas"),
                "#!/bin/sh\nexec node  \"$basedir/../@bitefoundry/repo-atlas/bin/repo-atlas.js\" \"$@\"\n",
            ),
        ];
        for shim in &shims {
            let err = resolve_control_bin(shim).unwrap_err().to_string();
            assert!(err.contains(&format!("repo-atlas-{os}-{arch}")), "{err}");
        }
        let native = put(
            scope.join(format!(
                "repo-atlas-{os}-{arch}/bin/repo-atlas{}",
                env::consts::EXE_SUFFIX
            )),
            "native",
        );
        assert_eq!(resolve_control_bin(&js).unwrap().libclang_path, None);
        let lib = put(
            scope
                .join(format!("repo-atlas-clang-{os}-{arch}"))
                .join(lib),
            "lib",
        );
        for shim in &shims {
            let found = resolve_control_bin(shim).unwrap();
            same(&found.bin, &native);
            same(&found.libclang_path.unwrap(), &lib);
        }
        #[cfg(unix)]
        {
            let link = dir.join("linked");
            std::os::unix::fs::symlink(&js, &link).unwrap();
            same(&resolve_control_bin(&link).unwrap().bin, &native);
        }
        let other = put(dir.join("other.cmd"), "@echo off\r\n");
        assert!(resolve_control_bin(&other).is_err());
        // PATH lookup goes past a script it cannot follow.
        let name = if cfg!(windows) {
            "repo-atlas.cmd"
        } else {
            "repo-atlas"
        };
        let early = put(dir.join("early").join(name), "#!/bin/sh\nexit 1\n");
        let path = env::join_paths([early.parent().unwrap()]).unwrap();
        let err = find_control_bin(Path::new("repo-atlas"), &path).unwrap_err();
        assert!(err.to_string().contains("--control-bin"), "{err}");
        let shim_dir = if cfg!(windows) {
            dir.clone()
        } else {
            modules.join(".bin")
        };
        let path = env::join_paths([early.parent().unwrap(), &shim_dir]).unwrap();
        same(
            &find_control_bin(Path::new("repo-atlas"), &path)
                .unwrap()
                .bin,
            &native,
        );

        let args = run_args(&[]);
        let mut gate = test_gate(&dir, &args);
        let frozen = Gate::freeze_control_bin(&dir, Some(&js)).unwrap();
        assert_eq!(fs::read(Gate::control_bin_exe(&dir)).unwrap(), b"native");
        same(
            Path::new(&fs::read_to_string(frozen.join("libclang.path")).unwrap()),
            &lib,
        );
        gate.control_bin_dir = Some(frozen);
        let cmd = gate.at(shell("echo test"));
        let given = cmd.get_envs().find(|(k, _)| *k == "LIBCLANG_PATH");
        if env::var_os("LIBCLANG_PATH").is_none_or(|v| v.is_empty()) {
            same(Path::new(given.unwrap().1.unwrap()), &lib);
        } else {
            assert!(given.is_none());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn control_copy_is_independent_and_first_on_child_path() {
        let dir = temp("freeze");
        let args = run_args(&[]);
        let mut gate = test_gate(&dir, &args);
        let source = dir.join("original");
        fs::write(&source, "original").unwrap();
        let control = Gate::freeze_control_bin(&dir, Some(&source)).unwrap();
        fs::write(source, "changed").unwrap();
        let exe = Gate::control_bin_exe(&dir);
        assert_eq!(fs::read(&exe).unwrap(), b"original");
        #[cfg(unix)]
        {
            assert_ne!(fs::metadata(&exe).unwrap().permissions().mode() & 0o100, 0);
        }
        gate.control_bin_dir = Some(control.clone());
        let cmd = gate.at(shell("echo test"));
        let path = cmd
            .get_envs()
            .find(|(k, _)| *k == "PATH")
            .unwrap()
            .1
            .unwrap();
        let mut paths = env::split_paths(path);
        assert_eq!(paths.next(), Some(control));
        assert!(paths.eq(env::split_paths(&env::var_os("PATH").unwrap())));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rsi_defers_extra_check_and_reports_full_test_runs() {
        fn assert_sync<T: Sync>() {}
        assert_sync::<Gate<'_>>();
        let dir = temp("stage1-rsi");
        let args = run_args(&[
            "--test-cmd",
            "echo tests >> trace",
            "--extra-check",
            "echo extra >> trace",
        ]);
        let gate = test_gate(&dir, &args);
        let a = atlas(&[("f", 1, "fn f() {}")], &[], &[], &[]);
        let trace = || {
            fs::read_to_string(dir.join("trace"))
                .unwrap()
                .split_whitespace()
                .collect::<String>()
        };
        assert!(gate.stage1_rsi(&a, &[], None).unwrap());
        assert_eq!(trace(), "tests");
        gate.run_extra_check(None).unwrap();
        assert_eq!(trace(), "testsextra");
        assert!(gate.stage1(&a, &[]).unwrap());
        assert_eq!(trace(), "testsextratestsextra");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stage2_checks_every_golden_before_timing_and_rejects_stale_files() {
        let dir = temp("golden");
        let args = run_args(&[]);
        let gate = test_gate(&dir, &args);
        let mut cfg = runtime_config();
        let before = dir.join("before");
        let after = dir.join("after");
        fs::write(&before, [0xff, 0xfe]).unwrap();
        fs::write(&after, [0xff, 0xfd]).unwrap();
        gate.capture_rsi_baselines(&cfg, &dir, &before).unwrap();
        let golden = dir.join("baseline/file.out");
        assert_eq!(fs::read(&golden).unwrap(), [0xff, 0xfe]);
        let verify = |cfg: &Config| {
            gate.verify_rsi_stage2(cfg, &dir, &before, &after)
                .unwrap_err()
        };
        assert_eq!(
            verify(&cfg),
            "file: expected 2 bytes, got 2 bytes, first difference at byte offset 1"
        );
        let stale = dir.join("scratch/oracle-file.out");
        fs::copy(&golden, &stale).unwrap();
        cfg.workloads[1].cmd = "rustc --version".into();
        assert!(verify(&cfg).contains("did not create"));
        assert!(!stale.exists());
        assert_eq!(fs::read(golden).unwrap(), [0xff, 0xfe]);
        if cfg!(windows) {
            for objective in [Objective::Memory, Objective::Pareto] {
                cfg.target.objective = objective;
                assert!(verify(&cfg).contains("peak RSS requires Linux/macOS or WSL2"));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn matching_oracle_runs_pairs_and_keeps_benches_on_pareto_rejection() {
        let dir = temp("pairs");
        let args = run_args(&[]);
        let mut gate = test_gate(&dir, &args);
        let mut cfg = runtime_config();
        cfg.workloads.remove(0);
        let tools = dir.join("control-bin");
        fs::create_dir(&tools).unwrap();
        mock_tool(
            &tools,
            "hyperfine",
            r##"
            fn main() {
                let args: Vec<_> = std::env::args().collect();
                let json = r#"{"results":[{"measurements":[{"time_wall_clock":{"value":2}}]}]}"#;
                let after = args[8].contains("after");
                std::fs::write(&args[7], if after {json.replace('2', "1")} else {json.into()}).unwrap();
            }
        "##,
        );
        gate.control_bin_dir = Some(tools);
        let before = dir.join("before");
        let after = dir.join("after");
        fs::write(&before, "data").unwrap();
        fs::write(&after, "data").unwrap();
        gate.capture_rsi_baselines(&cfg, &dir, &before).unwrap();
        let arm = dir.join("arm");
        gate.state = &arm;
        for min in [5.0, 60.0] {
            cfg.gate.min_speedup_pct = min;
            let (benches, verdict) = gate.verify_rsi_stage2(&cfg, &dir, &before, &after).unwrap();
            assert_eq!(benches[0].pairs, 6);
            assert_eq!(benches[0].speedup_pct, 50.0);
            assert_eq!(verdict.is_ok(), min == 5.0);
        }
        assert!(arm.join("scratch/oracle-file.out").is_file());
        assert!(arm.join("scratch/hf.json").is_file());
        assert!(!dir.join("scratch/hf.json").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn holdout_and_final_verdicts_keep_private_failures_out_of_reasons() {
        let dir = temp("stage2 holdouts");
        let args = run_args(&[]);
        let mut gate = test_gate(&dir, &args);
        let mut cfg = runtime_config();
        let before = dir.join("before");
        let after = dir.join("after");
        fs::write(&before, "data").unwrap();
        fs::write(&after, "data").unwrap();
        let verify = |cfg: &Config| gate.verify_rsi_final(cfg, &dir, &before, &after);
        cfg.workloads.swap(0, 1);
        assert_eq!(
            verify(&cfg).unwrap_err(),
            "final_verify: workload stdout rendered identical argv for Round-0 and final binaries"
        );
        cfg.workloads.swap(0, 1);
        cfg.workloads[0] = Workload {
            name: "private".into(),
            holdout: true,
            oracle: Oracle::FileEqual,
            cmd: cfg.workloads[1].cmd.clone(),
            weight: 1.0,
            objective: None,
        };
        assert!(
            matches!(verify(&cfg).unwrap().verdict, Stage2Verdict::Oracle(r) if r.contains("file.out"))
        );
        gate.capture_rsi_baselines(&cfg, &dir, &before).unwrap();
        let golden = dir.join("baseline/private.out");
        fs::write(&golden, "different").unwrap();
        assert_eq!(
            gate.verify_rsi_stage2a_oracle(&cfg, &dir, &after)
                .unwrap_err(),
            measure::HOLDOUT_FAILED
        );
        fs::remove_file(&golden).unwrap();
        let failed = verify(&cfg).unwrap();
        assert_eq!(failed.verdict, Stage2Verdict::Holdout);
        assert!(failed.workloads.is_empty() && failed.holdouts.is_empty());
        fs::write(golden, "data").unwrap();

        let tools = dir.join("tools");
        fs::create_dir(&tools).unwrap();
        mock_tool(
            &tools,
            "hyperfine",
            r##"
            fn main() {
                let args: Vec<_> = std::env::args().collect();
                let private = args[8].contains("bench-private");
                let role = if private { "private" } else { "train" };
                let time = std::fs::read_to_string(role).unwrap();
                if time == "error" { panic!("private measurement error"); }
                let json = r#"{"results":[{"measurements":[{"time_wall_clock":{"value":TIME}}]}]}"#;
                let json = if private { json.to_owned() } else {
                    json.replace(r#""time_wall_clock""#, r#""memory_peak_resident":{"value":100},"time_wall_clock""#)
                };
                let time = if args[8].contains("after") { &time[..] } else { "100" };
                std::fs::write(&args[7], json.replace("TIME", time)).unwrap();
            }
        "##,
        );
        gate.control_bin_dir = Some(tools);
        let verify = || gate.verify_rsi_final(&cfg, &dir, &before, &after);
        let candidate = || {
            gate.verify_rsi_stage2b_with_holdouts(&cfg, &dir, &before, &after)
                .unwrap()
        };
        let times = |train: &str, private: &str| {
            fs::write(dir.join("train"), train).unwrap();
            fs::write(dir.join("private"), private).unwrap();
        };
        times("99", "error");
        let rejected = candidate();
        assert!(matches!(rejected.verdict, Stage2Verdict::TrainThreshold(_)));
        assert!(rejected.holdouts.is_empty());
        times("90", "error");
        assert_eq!(candidate().verdict, Stage2Verdict::Holdout);
        assert_eq!(verify().unwrap_err(), measure::HOLDOUT_FAILED);
        times("90", "100");
        assert_eq!(candidate().verdict, Stage2Verdict::Pass);
        assert_eq!(verify().unwrap().verdict, Stage2Verdict::Pass);
        times("99", "50");
        assert!(matches!(
            verify().unwrap().verdict,
            Stage2Verdict::TrainThreshold(_)
        ));
        times("99", "110");
        let result = verify().unwrap();
        assert_eq!(result.verdict, Stage2Verdict::Holdout);
        assert_eq!(result.workloads[0].name, "file");
        assert_eq!(result.holdouts[0].speedup_pct, -10.);
        times("110", "110");
        assert!(matches!(
            verify().unwrap().verdict,
            Stage2Verdict::TrainRegression(_)
        ));
        times("90", "100");
        cfg.target.objective = Objective::Pareto;
        let missing_rss = gate.verify_rsi_final(&cfg, &dir, &before, &after).unwrap();
        assert_eq!(missing_rss.verdict, Stage2Verdict::Holdout);
        // The holdout has no RSS, which its own objective does not need.
        cfg.workloads[0].objective = Some(Objective::Runtime);
        let own = gate.verify_rsi_final(&cfg, &dir, &before, &after).unwrap();
        assert_eq!(own.verdict, Stage2Verdict::Pass);
        assert_eq!(missing_rss.holdouts[0].rss_reduction_pct, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cpp_paths_snapshot_and_test_binary_slots() {
        let dir = temp("cpp-snapshot");
        let mut args = run_args(&[
            "--build-dir",
            "{target_dir}/rel",
            "--test-cmd",
            "echo {bin} > trace",
        ]);
        args.config = Some("rsi.toml".into());
        let mut gate = test_gate(&dir, &args);
        let mut build = runtime_config().build;
        build.build_dir = Some("{target_dir}/rel".into());
        let atlas = atlas(&[], &[], &[], &[]);
        gate.stage1_rsi(&atlas, &[], Some(&build)).unwrap();
        let trace = || {
            fs::read_to_string(dir.join("trace"))
                .unwrap()
                .trim()
                .to_owned()
        };
        assert_eq!(trace(), "{bin}");
        gate.cpp = true;
        gate.stage1_rsi(&atlas, &[], Some(&build)).unwrap();
        assert_eq!(Path::new(&trace()), gate.release_bin(&build));
        assert_eq!(gate.resolved_build_dir(), dir.join("target/rel"));
        assert_eq!(
            gate.resolved_compile_commands(),
            dir.join("target/rel/compile_commands.json")
        );
        fs::write(
            dir.join("source.json"),
            serde_json::to_string(&atlas).unwrap(),
        )
        .unwrap();
        let mock = mock_tool(
            &dir,
            "snapshot",
            r#"
            fn main() {
                let a: Vec<_> = std::env::args().collect();
                assert_eq!(a[1..6], ["build", ".", "--lang", "cpp", "--compile-commands"]);
                assert_eq!(std::path::Path::new(&a[6]), std::env::current_dir().unwrap().join("target/rel/compile_commands.json"));
                assert_eq!((&*a[7], &*a[9]), ("--report", "--out"));
                std::fs::copy("source.json",&a[10]).unwrap();
                if std::path::Path::new("fail").exists() { std::process::exit(9); }
            }
        "#,
        );
        gate.control_bin_dir = Some(Gate::freeze_control_bin(&dir, Some(&mock)).unwrap());
        let out = dir.join("snapshot.json");
        fs::write(&out, "previous").unwrap();
        fs::write(dir.join("fail"), "").unwrap();
        assert!(gate.snapshot(&out).is_err());
        assert_eq!(fs::read_to_string(&out).unwrap(), "previous");
        assert!(fs::read_dir(&dir).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".pending.")
        }));
        fs::remove_file(dir.join("fail")).unwrap();
        gate.snapshot(&out).unwrap();
        args.compile_commands = Some("{state}/other.json".into());
        assert_eq!(
            test_gate(&dir, &args).resolved_compile_commands(),
            dir.join("other.json")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn coverage_reports_change_on_promotion_only_and_s0_survives_a_resume() {
        let dir = temp("coverage-reports");
        let arm = dir.join("arm");
        fs::create_dir(&arm).unwrap();
        fs::write(dir.join("a.cpp"), "").unwrap();
        let mut base = atlas(&[], &[], &[], &[]);
        base.repo.lang = Some("cpp".into());
        let units = ["a.cpp", "a.cpp", "b.cpp"].map(String::from);
        base.compile_config.get_or_insert_default().units = units.into();
        let mut args = run_args(&[]);
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        // the statuses of a.cpp, a.cpp and b.cpp
        let report = |state: &Path, statuses: [&str; 3]| {
            let units = ["a.cpp", "a.cpp", "b.cpp"].iter().zip(statuses);
            let units = units.map(|(u, s)| json!({"unit": u, "status": s, "includes": []}));
            let report = json!({"unitCoverage": units.collect::<Vec<_>>()});
            fs::write(state.join(CANDIDATE_REPORT), report.to_string()).unwrap();
        };
        let first;
        {
            let mut gate = test_gate(&dir, &args);
            gate.cpp = true;
            fs::write(dir.join(S0_REPORT), "an earlier run").unwrap();
            gate.start_reports(&base, false).unwrap();
            first = read(S0_REPORT);
            assert_eq!(first.matches("a.cpp").count(), 2);
            assert_eq!(read(PARENT_REPORT), first);

            gate.state = &arm;
            let changed = ["a.cpp", "gone.cpp", "notes.txt"].map(String::from);
            report(&arm, ["ok", "error", "ok"]);
            let e = gate.check_coverage(&changed).unwrap_err();
            assert!(e.contains("regression") && e.contains("a.cpp"), "{e}");
            report(&arm, ["ok", "skipped", "ok"]);
            let e = gate.check_coverage(&changed).unwrap_err();
            assert!(e.contains("1 of 2 configurations"), "{e}");
            assert_eq!(read(PARENT_REPORT), first);
            report(&arm, ["ok"; 3]);
            gate.check_coverage(&changed).unwrap();
            gate.promote_report(&arm).unwrap();
            assert_ne!(read(PARENT_REPORT), first);
            assert_eq!(read(S0_REPORT), first);
        }
        args.resume = true;
        let mut gate = test_gate(&dir, &args);
        gate.cpp = true;
        let parent = read(PARENT_REPORT);
        gate.start_reports(&base, false).unwrap();
        assert_eq!(read(PARENT_REPORT), parent);
        report(&dir, ["ok", "ok", "failed"]);
        gate.start_reports(&base, true).unwrap();
        assert!(read(PARENT_REPORT).contains("failed"));
        assert_eq!(read(S0_REPORT), first);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn static_baseline_rejects_both_local_ldd_formats() {
        let dir = temp("local-libs");
        let args = run_args(&[]);
        let gate = test_gate(&dir, &args);
        let bin = dir.join("app");
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        gate.check_static_baseline(&bin).unwrap();
        gate.check_libraries(&bin, "statically linked").unwrap();
        let lib = dir.join("lib code.so");
        fs::write(&lib, "").unwrap();
        for prefix in ["\tlib.so => ", "  "] {
            let err = gate
                .check_libraries(&bin, &format!("{prefix}{} (0x123)", lib.display()))
                .unwrap_err();
            assert!(err.contains("lib code.so") && err.contains("-DBUILD_SHARED_LIBS=OFF"));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_merges_fresh_outputs_and_records_only_a_successful_head() {
        let dir = temp("profile");
        let mut args = run_args(&[]);
        args.config = Some("rsi.toml".into());
        fs::write(dir.join("before.wt"), " gone-arm\n").unwrap();
        let mut gate = test_gate(&dir, &args);
        let mut cfg = runtime_config();
        gate.git(&["init", "-q"]).unwrap();
        gate.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-qm",
            "base",
            "--allow-empty",
        ])
        .unwrap();
        assert!(!gate.run_rsi_profile(&cfg, &dir, &dir).unwrap());
        cfg.build.build_cmd = Some("echo built > app".into());
        let release = gate.build_rsi_release(&cfg.build).unwrap();
        let scratch = dir.join("scratch");
        fs::create_dir(&scratch).unwrap();
        fs::write(scratch.join("profile-cpu-0.json"), "stale").unwrap();
        cfg.profile.cpu_cmd = vec!["echo skip".into()];
        let error = gate.run_rsi_profile(&cfg, &dir, &release).unwrap_err();
        assert!(error.contains("cpu profile did not create"), "{error}");
        assert!(!dir.join("metrics.head").exists());
        cfg.build.cpu_profile_bin = Some("missing".into());
        let error = gate.run_rsi_profile(&cfg, &dir, &release).unwrap_err();
        assert!(error.contains("missing"), "{error}");
        cfg.build.cpu_profile_bin = None;

        let mock = mock_tool(
            &dir,
            "control",
            r#"
            fn main() {
                let a: Vec<_> = std::env::args().collect();
                assert_eq!(a[1], "ingest-profile");
                if a[2] == "--help" {
                    let help = std::env::current_exe().unwrap().with_file_name("help");
                    println!("{}", std::fs::read_to_string(help).unwrap());
                    return;
                }
                assert_eq!(std::path::Path::new(&a[2]), std::env::current_dir().unwrap().join("base.json"));
                assert_eq!(a[3], "--input");
                let mut i = 3;
                let mut raw = String::new();
                while a[i] == "--input" {
                    let path = std::path::Path::new(&a[i + 1]);
                    assert!(!path.with_extension("syms.json").exists());
                    raw.push_str(std::fs::read_to_string(path).unwrap().trim());
                    i += 2;
                }
                assert_eq!(a[i..i+2], ["--strip-prefix", "src root"]);
                i += 2;
                assert_eq!(a[i], "--strip-prefix");
                assert_eq!(std::path::Path::new(&a[i+1]), std::env::current_dir().unwrap());
                assert_eq!(a[i+2..i+4], ["--strip-prefix", "gone-arm"]);
                i += 4;
                for root in std::fs::read_to_string("root").unwrap_or_default().lines() {
                    assert_eq!(a[i..i+2], ["--root", root]);
                    i += 2;
                }
                let out = a.last().unwrap();
                let mut data = "{\"schema\":\"repo-atlas-metrics/1\",\"profile\":{},\"memory\":{}}".to_owned();
                let mut channel = "profile";
                if raw.starts_with("mem") {
                    assert_eq!(a[i], "--merge");
                    assert_eq!(&a[i+1], out);
                    data = std::fs::read_to_string(out).unwrap();
                    channel = "memory";
                } else {
                    assert_eq!(a[i], "--out");
                    assert!(!std::path::Path::new(out).exists());
                }
                if !raw.ends_with("unmapped") {
                    data = data.replace(&format!("\"{channel}\":{{}}"), &format!("\"{channel}\":{{\"{raw}\":{{}}}}"));
                }
                std::fs::write(out, data).unwrap();
            }
        "#,
        );
        gate.control_bin_dir = Some(Gate::freeze_control_bin(&dir, Some(&mock)).unwrap());
        gate.target_dir = Some(scratch.clone());
        cfg.build.profile_bin = Some("{target_dir}/profiler".into());
        cfg.build.profile_build_cmd = Some(
            if cfg!(windows) {
                r#"echo built > "%CARGO_TARGET_DIR%\profiler""#
            } else {
                r#"echo built > "$CARGO_TARGET_DIR/profiler""#
            }
            .into(),
        );
        cfg.profile.cpu_cmd = vec![r#"echo cpu > "{out}""#.into()];
        cfg.profile.mem_cmd = vec![r#"echo mem > "{out}""#.into()];
        cfg.build
            .profile_build_cmd
            .as_mut()
            .unwrap()
            .push_str(" && echo built >> builds");
        cfg.profile.strip_prefix.push("src root".into());
        fs::write(scratch.join("metrics.next.json"), "stale").unwrap();
        fs::write(dir.join("metrics.json"), "old").unwrap();
        let mapped = |cpu: &str, mem: &str| {
            let text = fs::read_to_string(dir.join("metrics.json")).unwrap();
            let found = MetricsSidecar::from_json(&text).unwrap();
            assert_eq!(found.profile.keys().collect::<Vec<_>>(), [cpu]);
            assert_eq!(found.memory.keys().collect::<Vec<_>>(), [mem]);
        };
        assert!(gate.run_rsi_profile(&cfg, &dir, &release).unwrap());
        mapped("cpu", "mem");
        assert_eq!(
            fs::read_to_string(dir.join("metrics.head")).unwrap(),
            gate.git(&["rev-parse", "HEAD"]).unwrap().trim()
        );
        assert_eq!(
            fs::read_to_string(dir.join("builds")).unwrap().trim(),
            "built"
        );

        let arm = dir.join("arm");
        gate.state = &arm;
        let scratch = arm.join("scratch");
        fs::create_dir_all(&scratch).unwrap();
        for label in ["cpu", "mem"] {
            for k in 0..2 {
                let raw = scratch.join(format!("profile-{label}-{k}.json"));
                fs::write(&raw, "stale").unwrap();
                fs::write(raw.with_extension("syms.json"), "stale").unwrap();
            }
        }
        cfg.build.cpu_profile_bin = Some("cpu-tool".into());
        cfg.build.cpu_profile_build_cmd = Some("echo cpu > cpu-tool".into());
        cfg.build.mem_profile_bin = Some("mem-tool".into());
        cfg.build.mem_profile_build_cmd = Some("echo mem > mem-tool".into());
        let read = if cfg!(windows) { "type" } else { "cat" };
        let collect = format!(r#"{read} "{{profile_bin}}" > "{{out}}""#);
        cfg.profile.cpu_cmd.push(collect.clone());
        cfg.profile.mem_cmd.push(collect);
        assert!(gate.run_rsi_profile(&cfg, &dir, &release).unwrap());
        mapped("cpucpu", "memmem");
        assert!(!arm.join("metrics.json").exists());
        for label in ["cpu", "mem"] {
            for k in 0..2 {
                let raw = scratch.join(format!("profile-{label}-{k}.json"));
                assert_eq!(fs::read_to_string(raw).unwrap().trim(), label);
            }
        }
        cfg.build.cpu_profile_build_cmd = None;
        cfg.build.mem_profile_build_cmd = None;
        cfg.build.profile_build_cmd =
            Some(r#"echo shared > "{profile_bin}" && echo built >> builds"#.into());
        assert!(gate.run_rsi_profile(&cfg, &dir, &release).unwrap());
        assert_eq!(
            fs::read_to_string(dir.join("builds"))
                .unwrap()
                .lines()
                .count(),
            3
        );
        mapped("cpushared", "memshared");

        // Each channel must map a function by itself. An empty CPU channel stops before mem_cmd.
        fs::write(dir.join("root"), "handler\nother\n").unwrap();
        cfg.profile.roots = vec!["handler".into(), "other".into()];
        cfg.profile.mem_cmd = vec![r#"echo ran > mem-ran && echo mem unmapped> "{out}""#.into()];
        assert!(!dir.join("mem-ran").exists());
        // A control binary with one root only is found out before anything is profiled.
        cfg.profile.cpu_cmd = vec!["echo ran > cpu-ran".into()];
        let help = dir.join("control-bin/help");
        fs::write(&help, "--root <ID>").unwrap();
        let err = gate.run_rsi_profile(&cfg, &dir, &release).unwrap_err();
        assert!(err.contains("0.8.0+ for several profile.roots"), "{err}");
        assert!(!dir.join("cpu-ran").exists());
        fs::write(&help, "--root <ID> --root-if-stacks <ID>").unwrap();
        for (cpu, channel) in [("cpu unmapped", "cpu"), ("cpu", "mem")] {
            cfg.profile.cpu_cmd = vec![format!(r#"echo {cpu}> "{{out}}""#)];
            let err = gate.run_rsi_profile(&cfg, &dir, &release).unwrap_err();
            assert!(
                err.contains(&format!("{channel} profile maps to no atlas function")),
                "{err}"
            );
            assert_eq!(dir.join("mem-ran").exists(), channel == "mem");
        }
        mapped("cpushared", "memshared");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changed_loc_counts_both_sides_but_skips_renames_and_binary_changes() {
        let dir = temp("loc");
        let args = run_args(&[]);
        let gate = test_gate(&dir, &args);
        gate.git(&["init", "-q"]).unwrap();
        fs::write(dir.join("old"), "rename me\n").unwrap();
        fs::write(dir.join("edited"), "remove\n").unwrap();
        gate.changed_paths().unwrap();
        gate.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-qm",
            "base",
        ])
        .unwrap();
        fs::rename(dir.join("old"), dir.join("new")).unwrap();
        fs::write(dir.join("binary"), [0, 1, 2]).unwrap();
        gate.changed_paths().unwrap();
        assert_eq!(gate.check_changed_loc(None), Ok(0));
        fs::write(dir.join("edited"), "one\ntwo\n").unwrap();
        fs::write(dir.join("added"), "new\n").unwrap();
        gate.changed_paths().unwrap();
        assert_eq!(gate.check_changed_loc(Some(4)), Ok(4));
        let error = gate.check_changed_loc(Some(3)).unwrap_err();
        assert!(error.contains("4 changed lines exceed limit 3"), "{error}");
        assert!(error.contains("edited (3), added (1)"), "{error}");
        // The digest of the same staged change: the rename and the binary file add no line.
        assert_eq!(
            gate.staged_diff_digest().unwrap(),
            "added (+1 -0)\n  + new\nedited (+2 -1)\n  + one\n  + two"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn complexity_checks_all_head_functions_and_collects_all_regressions() {
        let limits = ComplexityGate {
            max_fn_lines: Some(2),
            max_fn_cyclomatic: Some(1),
            max_fn_nesting: Some(0),
            ..Default::default()
        };
        let base = atlas(
            &[
                ("small", 1, "fn small() {}"),
                ("large", 5, "fn large() {\n\n\n}"),
                ("same_hash", 10, "fn f() {}"),
            ],
            &[],
            &[],
            &[],
        );
        let mut head = atlas(
            &[
                ("small", 1, "fn small() {\n}"),
                ("large", 5, "fn large() {\n\n}"),
                ("same_hash", 10, "fn f() {\n\n}"),
                ("added", 20, "fn added() {\n if a {}\n}"),
            ],
            &[],
            &[],
            &[],
        );
        for f in &mut head.base.functions[..2] {
            f.hash = "changed".into();
        }
        let err = complexity_gate(&base, &head, &limits).unwrap_err();
        assert!(err.contains("same_hash") && err.contains("added"), "{err}");
        assert!(!err.contains("large") && !err.contains("small"), "{err}");
        for name in ["max_fn_lines", "max_fn_cyclomatic", "max_fn_nesting"] {
            assert!(err.contains(name), "{err}");
        }
        head.base.functions.truncate(2);
        complexity_gate(&base, &head, &limits).unwrap();
        head.base.functions[1].end_line = Some(9);
        assert!(
            complexity_gate(&base, &head, &limits)
                .unwrap_err()
                .contains("large")
        );
    }

    #[test]
    fn complexity_pairs_variants_by_line_then_matches_leftover_symbols_across_crates() {
        let mut base = atlas(
            &[
                ("old2", 10, "a\nb\nc"),
                ("old1", 1, "a\nb"),
                ("old3", 20, "a\nb\nc\nd"),
            ],
            &[],
            &[],
            &[],
        );
        let mut head = atlas(
            &[
                ("new3", 1, "a\nb\nc\nd"),
                ("new2", 20, "a\nb\nc"),
                ("new1", 10, "a\nb"),
                ("added", 30, "a\nb"),
            ],
            &[],
            &[],
            &[],
        );
        for f in base
            .base
            .functions
            .iter_mut()
            .chain(&mut head.base.functions)
        {
            f.symbol = Some("shared".into());
        }
        head.base.functions[0].krate = "other".into();
        head.base.functions[3].krate = "other".into();
        let limits = ComplexityGate {
            max_fn_lines: Some(1),
            ..Default::default()
        };
        let err = complexity_gate(&base, &head, &limits).unwrap_err();
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(err.contains("added"), "{err}");
    }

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
            run_state: &dir,
            state: &dir,
            control_bin_dir: None,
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
        let stat = gate.staged_diff_shortstat().unwrap();
        assert!(!stat.is_empty() && stat.trim() == stat && stat.lines().count() == 1);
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
        for (text, want) in [
            (".5ms", 0.5),
            ("-5", -5.0),
            ("time:-.5ms", -0.5),
            ("1e3", 1000.0),
            ("2.5e-3s", 0.0025),
            ("run-5", 5.0),
            ("took...5", 5.0),
        ] {
            assert_eq!(last_number(text), Some(want), "{text}");
        }
    }

    #[test]
    fn only_positive_finite_measurements_pass() {
        let sample = |value, rss| Sample {
            metric: "m".into(),
            value,
            rss,
        };
        let verdict = |b, a, rss: Option<(f64, f64)>, max| {
            let (rb, ra) = rss.unzip();
            Bench::new(&sample(b, rb), &sample(a, ra)).verdict(5.0, max)
        };
        for (b, a) in [
            (0.0, 0.0),
            (10.0, 0.0),
            (-10.0, -20.0),
            (10.0, -5.0),
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
        ] {
            let e = verdict(b, a, None, None).unwrap_err();
            assert!(e.ends_with("not a positive measurement"), "{b} {a}: {e}");
        }
        assert!(
            verdict(10.0, 10.0, None, None)
                .unwrap_err()
                .contains("0.00% faster")
        );
        assert!(verdict(10.0, 5.0, Some((0.0, 0.0)), Some(1.0)).is_err());
        // Non-positive after RSS (200 -> 0) must not pass as -100% reduction.
        assert!(verdict(100.0, 80.0, Some((200.0, 0.0)), Some(1.0)).is_err());
        assert!(verdict(100.0, 80.0, Some((200.0, -5.0)), Some(1.0)).is_err());
        // Less memory is no growth.
        assert_eq!(verdict(10.0, 5.0, Some((200.0, 100.0)), Some(1.0)), Ok(()));
        let negative = WINDOWS.replace("0.49", "-0.49");
        assert!(parse_hyperfine(&negative).unwrap_err().contains("-0.49"));
        let zero_rss = LINUX.replace("3000", "0");
        assert!(
            parse_hyperfine(&zero_rss)
                .unwrap_err()
                .contains("memory_peak_resident")
        );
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
