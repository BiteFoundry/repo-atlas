//! Stage 2 checks output bytes before spending time on paired measurements.

use crate::config::WorkloadSpec;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{env, fs, io};

pub use crate::config::Objective as MeasureObjective;

/// The objective of one workload: its own, else that of the run.
pub fn effective_objective(
    global: MeasureObjective,
    own: Option<MeasureObjective>,
) -> MeasureObjective {
    own.unwrap_or(global)
}

/// Objectives of the workloads that set their own, by name.
pub type WorkloadObjectives = BTreeMap<String, MeasureObjective>;

pub fn requires_rss(objective: MeasureObjective) -> bool {
    objective != MeasureObjective::Runtime
}

/// Windows measures no peak RSS, which any selected workload can need.
pub(crate) fn check_rss_platform<W: WorkloadSpec>(
    windows: bool,
    global: MeasureObjective,
    workloads: &[W],
) -> Result<(), String> {
    let needs = |w: &W| requires_rss(effective_objective(global, w.objective()));
    if windows && workloads.iter().any(needs) {
        return Err("peak RSS requires Linux/macOS or WSL2".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasureTimeMetric {
    Instructions,
    Wall,
}

impl MeasureTimeMetric {
    pub fn name(self) -> &'static str {
        match self {
            Self::Instructions => "instructions",
            Self::Wall => "wall",
        }
    }
}

pub struct ParetoThresholds {
    pub min_speedup_pct: f64,
    pub min_rss_reduction_pct: f64,
    pub max_rss_regression_pct: f64,
    pub max_speed_regression_pct: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct RunMetrics {
    pub time_wall: f64,
    pub instructions: Option<f64>,
    pub rss_bytes: Option<f64>,
}

impl RunMetrics {
    fn validate(self) -> Result<Self, String> {
        for (metric, value) in [
            ("time_wall_clock", Some(self.time_wall)),
            ("instructions", self.instructions),
            ("memory_peak_resident", self.rss_bytes),
        ] {
            if let Some(x) = value
                && (!x.is_finite() || x <= 0.0)
            {
                return Err(format!("invalid {metric}: {x}"));
            }
        }
        Ok(self)
    }

    fn require(self, locked: Option<MeasureTimeMetric>, require_rss: bool) -> Result<Self, String> {
        if locked == Some(MeasureTimeMetric::Instructions) && self.instructions.is_none() {
            return Err("missing locked instructions".into());
        }
        if require_rss && self.rss_bytes.is_none() {
            return Err("missing peak RSS, use Linux/WSL2 or macOS".into());
        }
        Ok(self)
    }
}

pub use v2::*;

// The v2 driver supplies sandbox invocations with the trial's mounts and rendered paths.
mod v2 {
    use super::*;
    use crate::config::{CmdSpec, OracleV2, WorkloadV2};
    use crate::sandbox::{RunOutput, format_output_tail};
    use anyhow::{Context, Error, Result, anyhow, ensure};

    /// Decide once from S0. Pass this value to every strict summary for the workload.
    pub fn locked_metric(
        requested: MeasureTimeMetric,
        preflight: RunMetrics,
    ) -> Result<MeasureTimeMetric> {
        preflight.validate().map_err(Error::msg)?;
        Ok(if preflight.instructions.is_none() {
            MeasureTimeMetric::Wall
        } else {
            requested
        })
    }

    pub fn parse_custom_measure_json(json: &str) -> Result<RunMetrics> {
        let data: serde_json::Value = serde_json::from_str(json)?;
        let value = |key: &str| {
            data.get(key)
                .map(|v| {
                    v.as_f64()
                        .with_context(|| format!("expected numeric {key}"))
                })
                .transpose()
        };
        RunMetrics {
            time_wall: value("time_wall_clock")?.context("missing time_wall_clock")?,
            instructions: value("instructions")?,
            rss_bytes: value("memory_peak_resident")?,
        }
        .validate()
        .map_err(Error::msg)
    }

    fn success(out: &RunOutput) -> bool {
        out.exit_code == Some(0) && !out.timed_out
    }

    pub(super) fn regular_output(path: &Path) -> Result<(), String> {
        if path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            Ok(())
        } else {
            Err(format!("expected fresh regular file {}", path.display()))
        }
    }

    pub fn run_custom_measure_trial(
        measure_out: &Path,
        out: Option<&Path>,
        locked: Option<MeasureTimeMetric>,
        require_rss: bool,
        run: impl FnOnce() -> Result<RunOutput>,
    ) -> Result<RunMetrics> {
        run_trial(measure_out, out, run, parse_custom_measure_json)?
            .require(locked, require_rss)
            .map_err(Error::msg)
    }

    pub fn run_hyperfine_trial(
        measure_out: &Path,
        out: Option<&Path>,
        locked: Option<MeasureTimeMetric>,
        require_rss: bool,
        run: impl FnOnce() -> Result<RunOutput>,
    ) -> Result<RunMetrics> {
        run_trial(measure_out, out, run, |data| {
            parse_single_hyperfine(data).map_err(Error::msg)
        })?
        .require(locked, require_rss)
        .map_err(Error::msg)
    }

    fn run_trial(
        measure_out: &Path,
        out: Option<&Path>,
        run: impl FnOnce() -> Result<RunOutput>,
        parse: impl FnOnce(&str) -> Result<RunMetrics>,
    ) -> Result<RunMetrics> {
        let outputs = std::iter::once(measure_out).chain(out);
        for path in outputs.clone() {
            clear_output(path).map_err(Error::msg)?;
        }
        let result = run()?;
        ensure!(
            success(&result),
            "measurement failed (timed out {}, {})",
            result.timed_out,
            format_output_tail(&result)
        );
        let read = || {
            for path in outputs {
                regular_output(path).map_err(Error::msg)?;
            }
            parse(&fs::read_to_string(measure_out)?)
        };
        read().map_err(|e| anyhow!("{e:#} ({})", format_output_tail(&result)))
    }

    /// Write the fully rendered workload argv on the host, preserving argument boundaries.
    pub fn write_workload_argv_json(path: &Path, argv: &[String]) -> Result<()> {
        clear_output(path).map_err(Error::msg)?;
        serde_json::to_writer(fs::File::create_new(path)?, argv)?;
        Ok(())
    }

    /// Use sandbox-visible paths here. Never expand braces inside a substituted argument.
    pub fn render_workload(
        template: &str,
        name: &str,
        argv: &[String],
        argv_json: &Path,
        measure_out: &Path,
    ) -> String {
        let cmd = quote_for_hyperfine(argv);
        let vars = [
            ("workload}", name),
            ("workload_cmd}", &cmd),
            ("workload_argv_json}", &argv_json.to_string_lossy()),
            ("measure_out}", &measure_out.to_string_lossy()),
        ];
        let mut parts = template.split('{');
        let mut rendered = parts.next().unwrap().to_owned();
        for part in parts {
            if let Some((key, value)) = vars.iter().find(|(key, _)| part.starts_with(key)) {
                rendered.push_str(value);
                rendered.push_str(&part[key.len()..]);
            } else {
                rendered.push('{');
                rendered.push_str(part);
            }
        }
        rendered
    }

    pub fn verify_custom_comparator_version(
        workspace: &Path,
        workload: &WorkloadV2,
        run_version: impl FnOnce(&CmdSpec) -> Result<RunOutput>,
    ) -> Result<String> {
        ensure!(
            workload.oracle == OracleV2::Custom,
            "expected custom oracle"
        );
        let comparator = workload.comparator.as_ref().context("missing comparator")?;
        let program = comparator
            .argv()
            .first()
            .context("empty comparator command")?;
        let workspace = std::path::absolute(workspace)?;
        let expand = |s: &str| s.replace("{workspace}", &workspace.to_string_lossy());
        let cwd = workspace.join(expand(comparator.cwd().unwrap_or(".")));
        let path = cwd
            .join(expand(program))
            .canonicalize()
            .with_context(|| format!("resolve comparator {program}"))?;
        ensure!(
            path.is_file() && !path.starts_with(workspace.canonicalize()?),
            "comparator must be a file outside the workspace"
        );
        if let Some(version) = workload
            .comparator_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(version.into());
        }
        let cmd = workload
            .comparator_version_cmd
            .as_ref()
            .context("missing comparator_version or comparator_version_cmd")?;
        let output = run_version(cmd)?;
        let fail = |what: &str| anyhow!("{what} ({})", format_output_tail(&output));
        ensure!(success(&output), fail("comparator_version_cmd failed"));
        let version = std::str::from_utf8(&output.stdout).map_err(|e| fail(&e.to_string()))?;
        ensure!(!version.trim().is_empty(), fail("empty comparator version"));
        Ok(version.trim().into())
    }

    /// The caller renders {expected} and {actual} into the sandbox invocation.
    pub fn run_custom_comparator(
        workspace: &Path,
        workload: &WorkloadV2,
        mut run: impl FnMut(&CmdSpec) -> Result<RunOutput>,
    ) -> Result<bool> {
        verify_custom_comparator_version(workspace, workload, &mut run)?;
        Ok(success(&run(workload
            .comparator
            .as_ref()
            .context("missing comparator")?)?))
    }
}

pub const HOLDOUT_FAILED: &str = "holdout check failed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage2Verdict {
    Pass,
    Oracle(String),
    TrainRegression(String),
    Holdout,
    TrainThreshold(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkloadBench {
    pub name: String,
    pub time_metric: String,
    #[serde(default)]
    pub requested_time_metric: String,
    pub pairs: usize,
    pub before_time: f64,
    pub after_time: f64,
    pub speedup_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_speedup_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_speedup_pct: Option<f64>,
    pub p_time: f64,
    pub before_wall: f64,
    pub after_wall: f64,
    pub wall_speedup_pct: f64,
    pub before_rss: Option<f64>,
    pub after_rss: Option<f64>,
    pub rss_reduction_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_rss_reduction_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rss_reduction_pct: Option<f64>,
    pub p_rss: Option<f64>,
}

pub(crate) fn clear_output(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {e}", path.display())),
    }
}

fn output(wt: &Path, cmd: &mut Command, extra_path: Option<&Path>) -> Result<Output, String> {
    cmd.current_dir(wt);
    if let Some(dir) = extra_path {
        let path = env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(dir.to_owned()).chain(env::split_paths(&path));
        cmd.env(
            "PATH",
            env::join_paths(paths).map_err(|e| format!("PATH: {e}"))?,
        );
    }
    cmd.output()
        .map_err(|e| format!("{:?}: {e}", cmd.get_program()))
}

fn stdout_of(cmd: &Command, out: Output) -> Result<Vec<u8>, String> {
    if !out.status.success() {
        let stderr = std::str::from_utf8(&out.stderr).unwrap_or_default();
        return Err(format!("{:?}: {}\n{stderr}", cmd.get_program(), out.status));
    }
    Ok(out.stdout)
}

/// Match hyperfine's shell_words splitting on both platforms, rejecting shell syntax.
pub(crate) fn parse_direct_cmd(cmd: &str) -> Result<Vec<String>, String> {
    let mut argv = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote = None;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, ' ' | '\t' | '\n') => {
                if started {
                    argv.push(std::mem::take(&mut word));
                    started = false;
                }
                continue;
            }
            (None, '#') if !started => {
                chars.by_ref().find(|&c| c == '\n');
                continue;
            }
            (None, _) if "|&;><`".contains(c) || (c == '$' && chars.peek() == Some(&'(')) => {
                return Err("workload cmd runs directly under hyperfine --shell=none; avoid unquoted shell operators or invoke a driver script (e.g. sh -c ...)".into());
            }
            (None | Some('"'), '\\') => {
                let next = chars.next().ok_or("trailing backslash in workload cmd")?;
                if next == '\n' {
                    continue;
                }
                if quote.is_some() && !"\"\\$`".contains(next) {
                    word.push('\\');
                }
                word.push(next);
            }
            _ => word.push(c),
        }
        started = true;
    }
    if quote.is_some() {
        return Err("unclosed quote in workload cmd".into());
    }
    if started {
        argv.push(word);
    }
    if argv.is_empty() {
        return Err("empty workload cmd".into());
    }
    Ok(argv)
}

pub(crate) fn quote_for_hyperfine(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if arg.is_empty()
                || arg
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || "'\"\\#|&;><`$".contains(c))
            {
                format!("'{}'", arg.replace('\'', "'\\''"))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn run_oracle_capture_argv(
    wt: &Path,
    argv: &[String],
    out_file: Option<&Path>,
    extra_path: Option<&Path>,
) -> Result<Vec<u8>, String> {
    let file = out_file.map(|p| wt.join(p));
    if let Some(path) = &file {
        clear_output(path)?;
    }
    let mut cmd = Command::new(&argv[0]);
    let out = output(wt, cmd.args(&argv[1..]), extra_path)?;
    let stdout = stdout_of(&cmd, out)?;
    let Some(path) = file else { return Ok(stdout) };
    if !path.is_file() {
        return Err(format!("{} did not create {}", argv[0], path.display()));
    }
    fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn compare_oracle_bytes(workload: &str, expected: &[u8], actual: &[u8]) -> Result<(), String> {
    if expected == actual {
        return Ok(());
    }
    let offset = expected
        .iter()
        .zip(actual)
        .position(|(a, b)| a != b)
        .unwrap_or(expected.len().min(actual.len()));
    Err(format!(
        "{workload}: expected {} bytes, got {} bytes, first difference at byte offset {offset}",
        expected.len(),
        actual.len()
    ))
}

pub fn parse_single_hyperfine(json: &str) -> Result<RunMetrics, String> {
    let data: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("hyperfine JSON: {e}"))?;
    let measurement = &data["results"][0]["measurements"][0];
    let value = |metric: &str| {
        measurement
            .get(metric)
            .map(|m| {
                m["value"]
                    .as_f64()
                    .ok_or_else(|| format!("hyperfine JSON: invalid {metric}.value"))
            })
            .transpose()
    };
    RunMetrics {
        time_wall: value("time_wall_clock")?
            .ok_or("hyperfine JSON: missing time_wall_clock.value")?,
        instructions: value("instructions")?,
        rss_bytes: value("memory_peak_resident")?,
    }
    .validate()
}

/// Set once hyperfine refuses the instructions metric, so later runs of this process skip it.
static HYPERFINE_INSTRUCTIONS_UNSUPPORTED: AtomicBool = AtomicBool::new(false);

/// Whether `text` has `word` by itself, not in a longer word, option or file name.
fn has_word(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || "_-/\\".contains(c);
    text.match_indices(word).any(|(at, _)| {
        let mut after = text[at + word.len()..].chars();
        let goes_on = match after.next() {
            Some('.') => after.next().is_some_and(part),
            next => next.is_some_and(part),
        };
        !goes_on && !text[..at].ends_with(|c| part(c) || c == '.')
    })
}

/// Whether hyperfine's stderr says that this host cannot count instructions.
pub fn is_metric_unsupported_error(stderr: &str) -> bool {
    let has = |text: &str, parts: &[&str]| parts.iter().any(|w| text.contains(w));
    let has_words = |text: &str, words: &[&str]| words.iter().any(|w| has_word(text, w));
    let text = stderr.to_lowercase();
    // The workload started, so its metrics were accepted.
    let ran = ["non-zero exit code", "terminated by signal", "timed out"];
    if has(&text, &ran) {
        return false;
    }
    // An error and its cause are one message. Any other line may be the workload's own.
    text.replace("\n\ncaused by:\n", " ").lines().any(|line| {
        let refused = [
            "unsupported",
            "not supported",
            "unknown",
            "unexpected",
            "unrecognized",
            "invalid",
            "permission",
            "not available",
            "not allowed",
        ];
        let denied = [
            "permission denied",
            "not permitted",
            "os error 1",
            "os error 13",
            "eperm",
            "eacces",
        ];
        // Whole words, as the workload may have a file such as pmu.json.
        let counter = [
            "pmu",
            "perf_event",
            "perf_events",
            "perf event",
            "perf events",
            "hardware counter",
            "hardware counters",
            "performance counter",
            "performance counters",
        ];
        let metric = ["metric", "metrics", "count instructions"];
        let count = ["counting instructions", "counter", "counters", "perf"];
        let perf = [
            "perf_event_paranoid",
            "kernel.perf_event_paranoid",
            "/proc/sys/kernel/perf_event_paranoid",
            "perf_event_open",
            "failed to open perf event",
            "failed to open perf_event",
            "failed to open perf counter",
        ];
        let counter = has_words(line, &counter);
        // The word alone may be the name of a file.
        let instructions = has_word(line, "instructions");
        let metric = instructions && (counter || has_words(line, &metric));
        has_words(line, &perf)
            || has_words(line, &denied)
                && (counter || metric || instructions && has_words(line, &count))
            || has(line, &refused) && (has_word(line, "--metrics") || metric)
    })
}

/// One run timed in wall clock, without asking for instructions.
#[cfg(all(test, unix))]
pub fn run_once_hyperfine(
    wt: &Path,
    scratch_json: &Path,
    cmd: &str,
    scratch_out: Option<&Path>,
    extra_path: Option<&Path>,
) -> Result<RunMetrics, String> {
    run_once_hyperfine_with_metric(
        wt,
        scratch_json,
        cmd,
        scratch_out,
        extra_path,
        MeasureTimeMetric::Wall,
    )
}

/// One run. Requested instructions are left out where the host cannot count them.
pub fn run_once_hyperfine_with_metric(
    wt: &Path,
    scratch_json: &Path,
    cmd: &str,
    scratch_out: Option<&Path>,
    extra_path: Option<&Path>,
    requested: MeasureTimeMetric,
) -> Result<RunMetrics, String> {
    let json = wt.join(scratch_json);
    let run = |metrics: &str| {
        clear_output(&json)?;
        if let Some(out) = scratch_out {
            clear_output(&wt.join(out))?;
        }
        let mut c = Command::new("hyperfine");
        c.args([
            "--runs",
            "1",
            "--shell=none",
            "--metrics",
            metrics,
            "--export-json",
        ])
        .arg(scratch_json)
        .arg(cmd);
        let out = output(wt, &mut c, extra_path)?;
        Ok::<_, String>((c, out))
    };
    let plain = if cfg!(windows) {
        "time_wall_clock"
    } else {
        "time_wall_clock,memory_peak_resident"
    };
    let probe = cfg!(unix)
        && requested == MeasureTimeMetric::Instructions
        && !HYPERFINE_INSTRUCTIONS_UNSUPPORTED.load(Ordering::Relaxed);
    let (mut c, mut out) = run(if probe {
        "instructions,time_wall_clock,memory_peak_resident"
    } else {
        plain
    })?;
    if probe
        && !out.status.success()
        && is_metric_unsupported_error(&String::from_utf8_lossy(&out.stderr))
    {
        HYPERFINE_INSTRUCTIONS_UNSUPPORTED.store(true, Ordering::Relaxed);
        (c, out) = run(plain)?;
    }
    stdout_of(&c, out)?;
    regular_output(&json)?;
    let data = fs::read_to_string(&json).map_err(|e| format!("{}: {e}", json.display()))?;
    parse_single_hyperfine(&data)
}

pub fn measure_pairs<F>(
    name: &str,
    time_metric: MeasureTimeMetric,
    ab_pairs: usize,
    require_rss: bool,
    run_one: F,
) -> Result<WorkloadBench, String>
where
    F: FnMut(bool) -> Result<RunMetrics, String>,
{
    measure_pairs_with_lock(name, time_metric, None, ab_pairs, require_rss, run_one)
}

/// Alternate execution order, keeping every stored pair in (before, after) order. With a lock,
/// that metric is the measured one and `requested_time` is only recorded.
pub fn measure_pairs_with_lock<F>(
    name: &str,
    requested_time: MeasureTimeMetric,
    lock_metric: Option<MeasureTimeMetric>,
    ab_pairs: usize,
    require_rss: bool,
    mut run_one: F,
) -> Result<WorkloadBench, String>
where
    F: FnMut(bool) -> Result<RunMetrics, String>,
{
    run_one(false)?;
    run_one(true)?;
    let mut pairs = Vec::with_capacity(ab_pairs);
    for i in 0..ab_pairs {
        let after_first = i % 2 == 1;
        let first = run_one(after_first)?;
        let second = run_one(!after_first)?;
        pairs.push(if after_first {
            (second, first)
        } else {
            (first, second)
        });
    }
    match lock_metric {
        None => summarize_workload(name, requested_time, require_rss, &pairs),
        lock => summarize_workload_strict(name, requested_time, require_rss, &pairs, lock),
    }
}

fn median(values: impl Iterator<Item = f64>) -> f64 {
    let mut v: Vec<_> = values.collect();
    v.sort_unstable_by(f64::total_cmp);
    v[(v.len() - 1) / 2].midpoint(v[v.len() / 2])
}

fn medians(pairs: &[(f64, f64)]) -> (f64, f64, f64) {
    (
        median(pairs.iter().map(|&(b, _)| b)),
        median(pairs.iter().map(|&(_, a)| a)),
        median(pairs.iter().map(|&(b, a)| (b - a) / b * 100.0)),
    )
}

/// The lowest and the highest gain of a single pair, in percent of its baseline.
fn pct_bounds(pairs: &[(f64, f64)]) -> (Option<f64>, Option<f64>) {
    let usable = pairs.iter().filter(|(b, _)| *b > 0.0 && b.is_finite());
    let pct = usable.map(|&(b, a)| (b - a) / b * 100.0);
    (pct.clone().reduce(f64::min), pct.reduce(f64::max))
}

// Rank raw differences. Scaling each by its own baseline can break ties.
fn paired_p(pairs: &[(f64, f64)]) -> f64 {
    wilcoxon_p(&pairs.iter().map(|&(b, a)| b - a).collect::<Vec<_>>())
}

pub fn summarize_workload(
    name: &str,
    requested_time: MeasureTimeMetric,
    require_rss: bool,
    pairs: &[(RunMetrics, RunMetrics)],
) -> Result<WorkloadBench, String> {
    summarize_workload_strict(name, requested_time, require_rss, pairs, None)
}

pub fn summarize_workload_strict(
    name: &str,
    requested_time: MeasureTimeMetric,
    require_rss: bool,
    pairs: &[(RunMetrics, RunMetrics)],
    lock_metric: Option<MeasureTimeMetric>,
) -> Result<WorkloadBench, String> {
    if pairs.is_empty() {
        return Err(format!("{name}: no measured pairs"));
    }
    let mut wall = Vec::new();
    let mut instructions = Vec::new();
    let mut rss = Vec::new();
    for (i, (b, a)) in pairs.iter().enumerate() {
        for trial in [b, a] {
            trial
                .validate()
                .and_then(|m| m.require(lock_metric, require_rss))
                .map_err(|err| format!("{name} pair {i}: {err}"))?;
        }
        wall.push((b.time_wall, a.time_wall));
        if let (Some(x), Some(y)) = (b.instructions, a.instructions) {
            instructions.push((x, y));
        }
        if let (Some(x), Some(y)) = (b.rss_bytes, a.rss_bytes) {
            rss.push((x, y));
        }
    }
    let (before_wall, after_wall, wall_speedup_pct) = medians(&wall);
    let (metric, time, stats) = if lock_metric.unwrap_or(requested_time)
        == MeasureTimeMetric::Instructions
        && instructions.len() == pairs.len()
    {
        ("instructions", &instructions, medians(&instructions))
    } else {
        ("wall", &wall, (before_wall, after_wall, wall_speedup_pct))
    };
    let (before_time, after_time, speedup_pct) = stats;
    let (min_speedup_pct, max_speedup_pct) = pct_bounds(time);
    let (before_rss, after_rss, rss_reduction_pct, p_rss) = if rss.len() == pairs.len() {
        let (b, a, pct) = medians(&rss);
        (Some(b), Some(a), Some(pct), Some(paired_p(&rss)))
    } else {
        (None, None, None, None)
    };
    let (min_rss_reduction_pct, max_rss_reduction_pct) = if rss.len() == pairs.len() {
        pct_bounds(&rss)
    } else {
        (None, None)
    };
    Ok(WorkloadBench {
        name: name.into(),
        time_metric: metric.into(),
        requested_time_metric: requested_time.name().into(),
        pairs: pairs.len(),
        before_time,
        after_time,
        speedup_pct,
        min_speedup_pct,
        max_speedup_pct,
        p_time: paired_p(time),
        before_wall,
        after_wall,
        wall_speedup_pct,
        before_rss,
        after_rss,
        rss_reduction_pct,
        min_rss_reduction_pct,
        max_rss_reduction_pct,
        p_rss,
    })
}

/// Exact two-sided signed-rank test, with equal absolute differences sharing a rank.
pub fn wilcoxon_p(diffs: &[f64]) -> f64 {
    let mut d: Vec<_> = diffs
        .iter()
        .copied()
        .filter(|x| *x != 0.0 && x.is_finite())
        .collect();
    if d.is_empty() {
        return 1.0;
    }
    d.sort_unstable_by(|a, b| a.abs().total_cmp(&b.abs()));
    let mut ranks = Vec::with_capacity(d.len());
    let mut w_pos = 0;
    for group in d.chunk_by(|a, b| a.abs() == b.abs()) {
        // Sum of the first and last one-based ranks is twice their mean.
        let r2 = 2 * ranks.len() + 1 + group.len();
        w_pos += r2 * group.iter().filter(|&&x| x > 0.0).count();
        ranks.extend(std::iter::repeat_n(r2, group.len()));
    }
    let w_tot: usize = ranks.iter().sum();
    let w_obs = w_pos.min(w_tot - w_pos);
    let mut dp = vec![0.0; w_tot + 1];
    dp[0] = 1.0;
    let mut reached = 0;
    for r2 in ranks {
        let mut next = vec![0.0; w_tot + 1];
        for s in 0..=reached {
            next[s] += 0.5 * dp[s];
            next[s + r2] += 0.5 * dp[s];
        }
        reached += r2;
        dp = next;
    }
    (2.0 * dp[..=w_obs].iter().sum::<f64>()).min(1.0)
}

pub fn classify_train_verdict_per_workload(
    objective: MeasureObjective,
    own: &WorkloadObjectives,
    thresholds: &ParetoThresholds,
    workloads: &[WorkloadBench],
) -> Stage2Verdict {
    match pareto_verdict_per_workload(objective, own, thresholds, workloads) {
        Ok(()) => Stage2Verdict::Pass,
        Err(reason)
            if check_regressions_per_workload(objective, own, thresholds, workloads).is_err() =>
        {
            Stage2Verdict::TrainRegression(reason)
        }
        Err(reason) => Stage2Verdict::TrainThreshold(reason),
    }
}

/// The measurements of a v2 candidate, kept apart by role from the start.
#[derive(Debug, Clone)]
pub struct MeasuredWorkloads {
    pub train: Vec<WorkloadBench>,
    pub holdout: Vec<WorkloadBench>,
    /// A failure names training workloads only, or is a fixed holdout code.
    pub verdict: Result<(), String>,
    /// True only when train failed its gate while holdout independently passed and train is non-empty.
    pub carry_over_eligible: bool,
}

impl MeasuredWorkloads {
    pub fn new(
        objective: MeasureObjective,
        own: &WorkloadObjectives,
        thresholds: &ParetoThresholds,
        train: Vec<WorkloadBench>,
        holdout: Vec<WorkloadBench>,
    ) -> Self {
        let train_verdict = pareto_verdict_per_workload(objective, own, thresholds, &train);
        let holdout_verdict = check_regressions_per_workload(objective, own, thresholds, &holdout)
            .map_err(|_| crate::ledger::HOLDOUT_REGRESSION.into());
        let carry_over_eligible =
            train_verdict.is_err() && holdout_verdict.is_ok() && !train.is_empty();
        let verdict = train_verdict.and(holdout_verdict);
        Self {
            train,
            holdout,
            verdict,
            carry_over_eligible,
        }
    }
}

/// Every objective keeps the limit on a measured RSS regression. Only missing RSS depends on it.
pub fn check_regressions_per_workload(
    objective: MeasureObjective,
    own: &WorkloadObjectives,
    thresholds: &ParetoThresholds,
    workloads: &[WorkloadBench],
) -> Result<(), String> {
    let speed_limit = thresholds.max_speed_regression_pct;
    for w in workloads {
        let objective = effective_objective(objective, own.get(&w.name).copied());
        let check = |axis: &str, gain: f64, limit: f64| {
            if gain >= -limit {
                Ok(())
            } else {
                Err(format!(
                    "{}: {axis} regressed by {}%, limit {limit}%",
                    w.name, -gain
                ))
            }
        };
        check(&w.time_metric, w.speedup_pct, speed_limit)?;
        if w.time_metric == "instructions" {
            check("wall", w.wall_speedup_pct, speed_limit)?;
        }
        if requires_rss(objective) && (w.rss_reduction_pct.is_none() || w.p_rss.is_none()) {
            return Err(format!(
                "{}: {objective:?} requires peak RSS, use Linux/WSL2 or macOS",
                w.name
            ));
        }
        if let Some(r) = w.rss_reduction_pct {
            check("peak RSS", r, thresholds.max_rss_regression_pct)?;
        }
    }
    Ok(())
}

/// No workload regresses, and at least one wins on its own objective.
pub fn pareto_verdict_per_workload(
    objective: MeasureObjective,
    own: &WorkloadObjectives,
    thresholds: &ParetoThresholds,
    workloads: &[WorkloadBench],
) -> Result<(), String> {
    const P_MAX: f64 = 0.05;
    if workloads.is_empty() {
        return Err("no workloads measured".into());
    }
    let mut won = false;
    let of = |w: &WorkloadBench| effective_objective(objective, own.get(&w.name).copied());
    check_regressions_per_workload(objective, own, thresholds, workloads)?;
    for w in workloads {
        let runtime_win = w.speedup_pct >= thresholds.min_speedup_pct && w.p_time < P_MAX;
        let memory_win = w
            .rss_reduction_pct
            .is_some_and(|r| r >= thresholds.min_rss_reduction_pct)
            && w.p_rss.is_some_and(|p| p < P_MAX);
        won |= match of(w) {
            MeasureObjective::Runtime => runtime_win,
            MeasureObjective::Memory => memory_win,
            MeasureObjective::Pareto => runtime_win || memory_win,
        };
    }
    if won {
        return Ok(());
    }
    let mut reason = format!("no {objective:?} win at p < {P_MAX}");
    for w in workloads {
        reason.push_str(&format!("\n{}:", w.name));
        if of(w) != MeasureObjective::Memory {
            reason.push_str(&format!(
                " speedup {}% (need {}%, p={})",
                w.speedup_pct, thresholds.min_speedup_pct, w.p_time
            ));
        }
        if requires_rss(of(w))
            && let (Some(r), Some(p)) = (w.rss_reduction_pct, w.p_rss)
        {
            reason.push_str(&format!(
                " RSS reduction {r}% (need {}%, p={p})",
                thresholds.min_rss_reduction_pct
            ));
        }
    }
    Err(reason)
}

#[cfg(test)]
mod tests {
    use super::MeasureObjective::{Memory, Pareto, Runtime};
    use super::MeasureTimeMetric::{Instructions, Wall};
    use super::*;
    use crate::fixture::temp;

    fn pareto_verdict(
        objective: MeasureObjective,
        thresholds: &ParetoThresholds,
        workloads: &[WorkloadBench],
    ) -> Result<(), String> {
        pareto_verdict_per_workload(objective, &BTreeMap::new(), thresholds, workloads)
    }

    #[test]
    fn strict_metrics_check_both_sides_and_enforce_preflight() {
        let good = sample(1., 2., 3.);
        let missing = RunMetrics {
            instructions: None,
            ..good
        };
        let locked = v2::locked_metric(Instructions, good).unwrap();
        assert_eq!(locked, Instructions);
        let wall = v2::locked_metric(Instructions, missing).unwrap();
        assert_eq!(wall, Wall);
        let strict = |pairs: &[(RunMetrics, RunMetrics)], metric| {
            summarize_workload_strict("s", Instructions, false, pairs, Some(metric))
        };
        assert!(strict(&[(good, good), (good, missing)], locked).is_err());
        assert!(strict(&[(missing, good)], locked).is_err());
        assert_eq!(strict(&[(good, good)], wall).unwrap().time_metric, "wall");
        assert_eq!(
            strict(&[(good, good)], locked).unwrap().time_metric,
            "instructions"
        );
        for bad in [0., -1., f64::NAN, f64::INFINITY] {
            for invalid in [
                sample(bad, 1., 1.),
                sample(1., bad, 1.),
                sample(1., 1., bad),
            ] {
                for pair in [(good, invalid), (invalid, good)] {
                    assert!(strict(&[pair], wall).is_err());
                    assert!(summarize_workload("s", Wall, false, &[pair]).is_err());
                }
            }
        }
    }

    fn output(exit_code: Option<i32>, timed_out: bool) -> crate::sandbox::RunOutput {
        crate::sandbox::RunOutput {
            exit_code,
            timed_out,
            stdout: vec![],
            stderr: vec![],
        }
    }

    #[test]
    fn custom_measure_requires_fresh_outputs_and_success() {
        use v2::*;
        let dir = temp("custom-measure");
        let path = dir.join("measure_out");
        let out = dir.join("out");
        let valid = r#"{"time_wall_clock":1,"instructions":2,"memory_peak_resident":3}"#;
        for json in [
            "{}",
            "bad",
            r#"{"time_wall_clock":0}"#,
            r#"{"time_wall_clock":2,"instructions":-1}"#,
            r#"{"time_wall_clock":2,"memory_peak_resident":null}"#,
        ] {
            assert!(parse_custom_measure_json(json).is_err());
        }
        fs::write(&path, valid).unwrap();
        fs::write(&out, "stale").unwrap();
        assert!(
            run_custom_measure_trial(&path, Some(&out), None, false, || {
                assert!(!path.exists() && !out.exists());
                Ok(output(Some(0), false))
            })
            .is_err()
        );
        let trial = |code, timeout, write_out| {
            run_custom_measure_trial(&path, Some(&out), Some(Instructions), true, || {
                fs::write(&path, valid)?;
                if write_out {
                    fs::write(&out, "fresh")?;
                }
                Ok(output(code, timeout))
            })
        };
        let m = trial(Some(0), false, true).unwrap();
        assert_eq!(
            (m.time_wall, m.instructions, m.rss_bytes),
            (1., Some(2.), Some(3.))
        );
        assert!(trial(Some(1), false, true).is_err());
        assert!(trial(None, false, true).is_err());
        assert!(trial(Some(0), true, true).is_err());
        assert!(trial(Some(0), false, false).is_err());
        for (metric, rss) in [(Instructions, false), (Wall, true)] {
            assert!(
                run_custom_measure_trial(&path, None, Some(metric), rss, || {
                    fs::write(&path, r#"{"time_wall_clock":1}"#)?;
                    Ok(output(Some(0), false))
                })
                .is_err()
            );
        }
        #[cfg(unix)]
        {
            fs::write(&out, valid).unwrap();
            assert!(
                run_custom_measure_trial(&path, None, None, false, || {
                    std::os::unix::fs::symlink(&out, &path)?;
                    Ok(output(Some(0), false))
                })
                .is_err()
            );
        }
        assert!(
            run_hyperfine_trial(&path, None, None, false, || {
                fs::write(
                    &path,
                    r#"{"results":[{"measurements":[{"time_wall_clock":{"value":-2}}]}]}"#,
                )?;
                Ok(output(Some(0), false))
            })
            .is_err()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failures_keep_the_output_of_the_command() {
        use crate::config::{CmdSpec, OracleV2, WorkloadV2};
        let dir = temp("measure-tail");
        let path = dir.join("measure_out");
        let failed = |code| {
            let mut out = output(Some(code), false);
            out.stderr = b"why it failed".into();
            out
        };
        let tail = |code| format!("exit=Some({code})\nstderr:\nwhy it failed)");
        for (code, body, prefix) in [
            (1, None, "measurement failed"),
            (0, None, "expected fresh regular file"),
            (0, Some("{}"), "missing time_wall_clock"),
            (0, Some("bad"), "expected value"),
        ] {
            let err = v2::run_custom_measure_trial(&path, None, None, false, || {
                if let Some(body) = body {
                    fs::write(&path, body)?;
                }
                Ok(failed(code))
            });
            let err = err.unwrap_err().to_string();
            assert!(
                err.starts_with(prefix) && err.ends_with(&tail(code)),
                "{err}"
            );
        }
        let workspace = dir.join("work");
        fs::create_dir(&workspace).unwrap();
        let tool = dir.join("cmp");
        fs::write(&tool, "tool").unwrap();
        let cmd = CmdSpec::Args(vec![tool.display().to_string()]);
        let workload = WorkloadV2 {
            name: "a".into(),
            cmd: "a".into(),
            oracle: OracleV2::Custom,
            holdout: false,
            weight: 1.0,
            objective: None,
            cwd: None,
            comparator: Some(cmd.clone()),
            comparator_version: None,
            comparator_version_cmd: Some(cmd),
        };
        for (code, prefix) in [
            (1, "comparator_version_cmd failed"),
            (0, "empty comparator version"),
        ] {
            let version =
                v2::verify_custom_comparator_version(&workspace, &workload, |_| Ok(failed(code)));
            let err = version.unwrap_err().to_string();
            assert!(
                err.starts_with(prefix) && err.ends_with(&tail(code)),
                "{err}"
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn workload_argv_round_trips_without_recursive_expansion() {
        let dir = temp("argv-json");
        let argv = vec![
            "/bench/before-bin".into(),
            "it's {workload}".into(),
            String::new(),
        ];
        let path = dir.join("argv.json");
        v2::write_workload_argv_json(&path, &argv).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<String>>(&fs::read(path).unwrap()).unwrap(),
            argv
        );
        let render = |s| {
            v2::render_workload(
                s,
                "core",
                &argv,
                Path::new("args.json"),
                Path::new("m.json"),
            )
        };
        assert_eq!(
            render("{workload}:{workload_argv_json}/{measure_out}/{bin}"),
            "core:args.json/m.json/{bin}"
        );
        assert_eq!(parse_direct_cmd(&render("{workload_cmd}")).unwrap(), argv);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn custom_comparator_boundary_version_and_result() {
        use crate::config::{CmdSpec, OracleV2, WorkloadV2};
        use v2::*;
        let dir = temp("cmp");
        let workspace = dir.join("work");
        fs::create_dir(&workspace).unwrap();
        let outside = dir.join("work-cmp");
        fs::write(&outside, "tool").unwrap();
        fs::write(workspace.join("cmp"), "tool").unwrap();
        let mut w = WorkloadV2 {
            name: "a".into(),
            cmd: "a".into(),
            oracle: OracleV2::Custom,
            holdout: false,
            weight: 1.0,
            objective: None,
            cwd: None,
            comparator: Some(CmdSpec::Args(vec!["{workspace}/cmp".into()])),
            comparator_version: Some(" 1 ".into()),
            comparator_version_cmd: None,
        };
        let check = |w: &WorkloadV2| verify_custom_comparator_version(&workspace, w, |_| panic!());
        assert!(check(&w).unwrap_err().to_string().contains("outside"));
        #[cfg(unix)]
        {
            let link = dir.join("link");
            std::os::unix::fs::symlink(workspace.join("cmp"), &link).unwrap();
            w.comparator = Some(CmdSpec::Args(vec![link.display().to_string()]));
            assert!(check(&w).is_err());
        }
        w.comparator = Some(CmdSpec::Args(vec![outside.display().to_string()]));
        assert_eq!(check(&w).unwrap(), "1");
        for (code, timeout, expected) in [
            (Some(0), false, true),
            (Some(1), false, false),
            (None, false, false),
            (Some(0), true, false),
        ] {
            assert_eq!(
                run_custom_comparator(&workspace, &w, |_| Ok(output(code, timeout))).unwrap(),
                expected
            );
        }
        w.comparator_version = Some(" ".into());
        assert!(check(&w).is_err());
        w.comparator_version_cmd = Some(CmdSpec::Args(vec![
            outside.display().to_string(),
            "--version".into(),
        ]));
        let version = |code, stdout: &str| {
            verify_custom_comparator_version(&workspace, &w, |cmd| {
                assert_eq!(cmd.argv()[1], "--version");
                let mut result = output(Some(code), false);
                result.stdout = stdout.into();
                Ok(result)
            })
        };
        assert!(version(0, " \n").is_err());
        assert!(version(1, "1").is_err());
        assert_eq!(version(0, "2\n").unwrap(), "2");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn hyperfine_clears_both_outputs_and_requires_a_fresh_export() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp("single-run");
        let stub = dir.join("hyperfine");
        fs::write(&stub, r#"#!/bin/sh
set -e
test "$*" = "--runs 1 --shell=none --metrics time_wall_clock,memory_peak_resident --export-json scratch.json $8"
test ! -e "$7"
test ! -e scratch.out
if [ "$8" = "write json" ]; then
    echo '{"results":[{"measurements":[{"time_wall_clock":{"value":2}}]}]}' > "$7"
fi
"#).unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        let json = Path::new("scratch.json");
        let out = Path::new("scratch.out");
        fs::write(dir.join(json), b"stale json").unwrap();
        fs::write(dir.join(out), b"stale data").unwrap();
        let run = |cmd| run_once_hyperfine(&dir, json, cmd, Some(out), Some(&dir));
        assert_eq!(run("write json").unwrap().time_wall, 2.);
        assert!(run("skip").unwrap_err().contains("scratch.json"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_refused_metric_counts_as_unsupported() {
        for stderr in [
            "error: invalid value 'instructions' for '--metrics <METRICS>'",
            "Error: metric INSTRUCTIONS is Not Supported on this platform",
            "Error: cannot count instructions\n\nCaused by:\n    Permission denied (os error 13)",
            "consider lowering /proc/sys/kernel/perf_event_paranoid",
            "Failed to open perf counter",
            "Error: Failed to open perf event: No such file or directory (os error 2)",
            "perf_event_open: Operation not permitted",
            "error: unexpected argument '--metrics' found",
            "Error: hardware counter for instructions is not available",
            "cannot count instructions: Operation not permitted (os error 1)",
            "Error: cannot count instructions\n\nCaused by:\n    Operation not permitted (os error 1)",
            "hardware counter: EPERM",
            "perf_event: EACCES",
            "perf_event_paranoid",
            "kernel.perf_event_paranoid = 2",
            "PMU: Permission denied (os error 13)",
            "cannot open the counter 'instructions': Permission denied (os error 13)",
            "Error: performance counters: Operation not permitted (os error 1)",
            "error: a value is required for '--metrics' but it is invalid",
            "error: invalid --metrics=instructions",
        ] {
            assert!(is_metric_unsupported_error(stderr), "{stderr}");
        }
        for stderr in [
            "",
            "Error: Command terminated with non-zero exit code: 1",
            "bench: invalid instructions in input\nError: Command terminated with non-zero exit code: 2",
            "bench: invalid instructions in input",
            "failed to open performance.log",
            "failed to open perf.data",
            "bench: invalid instructions in input\nbench: wrote metrics.json",
            "decoding instructions timed out: permission",
            "error: invalid input file",
            "wrote 12 instructions",
            "bench: invalid instructions in metrics.json",
            "error: invalid --metrics-file path",
            "cannot count instructions: Cannot allocate memory (os error 12)",
            "cannot open instructions.txt: Permission denied (os error 13)",
            "bench: cannot open pmu.json: Permission denied (os error 13)",
            "bench: cannot open data/pmu: Permission denied (os error 13)",
            "bench: cannot open cpu_pmu-1: Permission denied (os error 13)",
            "cannot open 'instructions': Permission denied",
            "bench: cannot open instructions: Permission denied (os error 13)",
            "bench: invalid instructions in pmu.json",
            "bench: failed to open perf_events.json: Permission denied (os error 13)",
            "bench: cannot open perf_event_open.txt: Permission denied",
        ] {
            assert!(!is_metric_unsupported_error(stderr), "{stderr}");
        }
    }

    // The only test that requests instructions here, because the refusal is kept for the process.
    #[cfg(unix)]
    #[test]
    fn hyperfine_drops_instructions_only_when_the_host_refuses_them() {
        use std::os::unix::fs::PermissionsExt;

        let refused = || HYPERFINE_INSTRUCTIONS_UNSUPPORTED.load(Ordering::Relaxed);
        HYPERFINE_INSTRUCTIONS_UNSUPPORTED.store(false, Ordering::Relaxed);
        let dir = temp("metric-probe");
        let stub = dir.join("hyperfine");
        fs::write(
            &stub,
            r#"#!/bin/sh
test ! -e "$7" && test ! -e scratch.out || exit 9
echo "$5" >> calls
echo partial > "$7"
echo partial > scratch.out
case "$8:$5" in
fail:*) echo "Error: Command terminated with non-zero exit code: 1" >&2; exit 1 ;;
refuse:instructions,*) echo "Error: metric 'instructions' is not supported" >&2; exit 1 ;;
*:instructions,*) counted='"instructions":{"value":7},' ;;
esac
echo '{"results":[{"measurements":[{'"$counted"'"time_wall_clock":{"value":2},"memory_peak_resident":{"value":3}}]}]}' > "$7"
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        let run = |cmd, metric| {
            let _ = fs::remove_file(dir.join("calls"));
            let (json, out) = (Path::new("scratch.json"), Path::new("scratch.out"));
            let result =
                run_once_hyperfine_with_metric(&dir, json, cmd, Some(out), Some(&dir), metric);
            let calls = fs::read_to_string(dir.join("calls")).unwrap();
            (result, calls)
        };
        let probed = "instructions,time_wall_clock,memory_peak_resident\n";
        let plain = "time_wall_clock,memory_peak_resident\n";

        let (m, calls) = run("ok", Instructions);
        assert_eq!(m.unwrap().instructions, Some(7.));
        assert_eq!(calls, probed);
        let (m, calls) = run("ok", Wall);
        assert_eq!(m.unwrap().instructions, None);
        assert_eq!(calls, plain);

        let (m, calls) = run("fail", Instructions);
        assert!(m.unwrap_err().contains("non-zero exit code"));
        assert_eq!(calls, probed);
        assert!(!refused());

        let (m, calls) = run("refuse", Instructions);
        let m = m.unwrap();
        assert_eq!(
            (m.time_wall, m.instructions, m.rss_bytes),
            (2., None, Some(3.))
        );
        assert_eq!(calls, format!("{probed}{plain}"));
        assert!(refused());
        assert_eq!(run("refuse", Instructions).1, plain);
        HYPERFINE_INSTRUCTIONS_UNSUPPORTED.store(false, Ordering::Relaxed);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_lock_picks_the_metric_and_keeps_the_requested_one() {
        let run = |lock, counted: bool| {
            measure_pairs_with_lock("w", Instructions, lock, 2, true, |after| {
                let mut m = if after {
                    sample(3., 5., 50.)
                } else {
                    sample(4., 10., 100.)
                };
                m.instructions = m.instructions.filter(|_| counted);
                Ok(m)
            })
        };
        for (lock, counted, metric, speedup) in [
            (None, true, "instructions", 50.),
            (None, false, "wall", 25.),
            (Some(Instructions), true, "instructions", 50.),
            (Some(Wall), true, "wall", 25.),
            (Some(Wall), false, "wall", 25.),
        ] {
            let w = run(lock, counted).unwrap();
            assert_eq!((w.time_metric.as_str(), w.speedup_pct), (metric, speedup));
            assert_eq!(w.requested_time_metric, "instructions");
            assert_eq!(w.pairs, 2);
        }
        let err = run(Some(Instructions), false).unwrap_err();
        assert!(err.contains("missing locked instructions"), "{err}");
    }

    #[test]
    fn bounds_are_the_worst_and_the_best_pair_of_each_axis() {
        let mut pairs = [
            (sample(100., 100., 200.), sample(100., 90., 210.)),
            (sample(100., 200., 100.), sample(100., 210., 75.)),
            (sample(100., 100., 100.), sample(100., 80., 100.)),
        ];
        let bounds = |pairs: &[(RunMetrics, RunMetrics)], metric| {
            let w = summarize_workload("b", metric, false, pairs).unwrap();
            (
                (w.min_speedup_pct, w.max_speedup_pct),
                (w.min_rss_reduction_pct, w.max_rss_reduction_pct),
            )
        };
        let rss = (Some(-5.), Some(25.));
        let counted = bounds(&pairs, Instructions);
        assert_eq!(counted, ((Some(-5.), Some(20.)), rss));
        assert_eq!(bounds(&pairs, Wall), ((Some(0.), Some(0.)), rss));
        pairs[1].1.rss_bytes = None;
        assert_eq!(bounds(&pairs, Wall).1, (None, None));
        assert_eq!(pct_bounds(&[(0., 1.), (f64::INFINITY, 1.)]), (None, None));
    }

    fn sample(wall: f64, instructions: f64, rss: f64) -> RunMetrics {
        RunMetrics {
            time_wall: wall,
            instructions: Some(instructions),
            rss_bytes: Some(rss),
        }
    }

    #[test]
    fn exact_signed_ranks_handle_zeros_ties_and_large_samples() {
        assert_eq!(wilcoxon_p(&[1.; 6]), 0.03125);
        assert_eq!(wilcoxon_p(&[1.; 7]), 0.015625);
        assert_eq!(wilcoxon_p(&[1.; 8]), 0.0078125);
        assert_eq!(wilcoxon_p(&[1., 1., 1., 1., 1., 0., 0.]), 0.0625);
        assert_eq!(wilcoxon_p(&[1., 1., 1., 1., 1., 1., -1.]), 0.125);
        assert_eq!(wilcoxon_p(&[0.; 8]), 1.);
        assert_eq!(wilcoxon_p(&[f64::NAN, f64::INFINITY]), 1.);
        assert_eq!(wilcoxon_p(&[1.; 68]), 2f64.powi(-67));
        // W = 1.5 for the tied smallest magnitudes, with three sign choices in each tail.
        assert_eq!(wilcoxon_p(&[4., -1., 3., 1., 2.]), 6. / 32.);
    }

    #[test]
    fn raw_differences_preserve_ties_even_when_percentages_differ() {
        let mut pairs = [(sample(1., 100., 100.), sample(1., 96., 96.)); 8];
        pairs[7] = (sample(1., 101., 101.), sample(1., 105., 105.));
        let w = summarize_workload("tie", Instructions, true, &pairs).unwrap();
        assert_eq!(w.time_metric, "instructions");
        assert_eq!(
            (w.before_time, w.after_time, w.speedup_pct),
            (100., 96., 4.)
        );
        assert_eq!(w.rss_reduction_pct, Some(4.));
        assert_eq!(w.p_time, 0.0703125);
        assert_eq!(w.p_rss, Some(0.0703125));
        assert!(
            pareto_verdict(Pareto, &LIMITS, &[w])
                .unwrap_err()
                .contains("0.0703125")
        );
    }

    #[test]
    fn single_run_reads_linux_counters_and_windows_wall_only() {
        let parse = |m: &str| {
            parse_single_hyperfine(&format!(r#"{{"results":[{{"measurements":[{m}]}}]}}"#))
        };
        let linux = parse(r#"{"time_wall_clock":{"value":0.1},"instructions":{"value":123},"memory_peak_resident":{"value":456}}"#).unwrap();
        assert_eq!(
            (linux.time_wall, linux.instructions, linux.rss_bytes),
            (0.1, Some(123.), Some(456.))
        );
        let no_pmu =
            parse(r#"{"time_wall_clock":{"value":0.2},"memory_peak_resident":{"value":789}}"#)
                .unwrap();
        assert_eq!((no_pmu.instructions, no_pmu.rss_bytes), (None, Some(789.)));
        let windows = parse(r#"{"time_wall_clock":{"value":0.3}}"#).unwrap();
        assert_eq!(
            (windows.time_wall, windows.instructions, windows.rss_bytes),
            (0.3, None, None)
        );
        assert!(parse("{}").is_err());
        assert!(parse_single_hyperfine("bad JSON").is_err());
    }

    #[test]
    fn warmup_then_alternating_pairs_with_one_metric_for_every_pair() {
        let mut order = String::new();
        let w = measure_pairs("order", Instructions, 4, false, |after| {
            order.push(if after { 'B' } else { 'A' });
            let mut m = if after {
                sample(3., 1., 50.)
            } else {
                sample(4., 10., 100.)
            };
            match order.len() {
                1 | 2 => m.time_wall = 0., // discarded
                6 => m.instructions = None,
                10 => m.rss_bytes = None,
                _ => {}
            }
            Ok(m)
        })
        .unwrap();
        assert_eq!(order, "ABABBAABBA");
        assert_eq!(w.pairs, 4);
        assert_eq!(w.time_metric, "wall");
        assert_eq!((w.before_time, w.after_time, w.speedup_pct), (4., 3., 25.));
        assert_eq!(w.p_time, 0.125);
        let mut row = serde_json::to_value(&w).unwrap();
        assert_eq!(row["requestedTimeMetric"], "instructions");
        row.as_object_mut().unwrap().remove("requestedTimeMetric");
        assert_eq!(
            serde_json::from_value::<WorkloadBench>(row)
                .unwrap()
                .requested_time_metric,
            ""
        );
        assert_eq!(
            (w.before_rss, w.after_rss, w.rss_reduction_pct, w.p_rss),
            (None, None, None, None)
        );
    }

    #[test]
    fn percentages_use_paired_baselines_and_invalid_instructions_select_wall() {
        let mut pairs = [
            (sample(2., 0., 2.), sample(1., 1., 1.)),
            (sample(8., 1., 8.), sample(8., 2., 8.)),
        ];
        assert!(summarize_workload("mixed", Instructions, true, &pairs).is_err());
        pairs[0].0.instructions = None;
        let w = summarize_workload("mixed", Instructions, true, &pairs).unwrap();
        assert_eq!(w.time_metric, "wall");
        assert_eq!(
            (w.before_wall, w.after_wall, w.wall_speedup_pct),
            (5., 4.5, 25.)
        );
        assert_eq!(w.rss_reduction_pct, Some(25.));
    }

    #[test]
    fn invalid_baselines_and_missing_required_rss_fail() {
        let good = sample(1., 1., 1.);
        assert!(
            measure_pairs("zero", Instructions, 1, false, |after| {
                Ok(if after { good } else { sample(0., 1., 1.) })
            })
            .is_err()
        );
        for bad in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(
                summarize_workload("wall", Wall, false, &[(sample(bad, 1., 1.), good)]).is_err()
            );
            assert!(summarize_workload("rss", Wall, true, &[(sample(1., 1., bad), good)]).is_err());
        }
        let missing = RunMetrics {
            rss_bytes: None,
            ..good
        };
        assert!(summarize_workload("rss", Wall, true, &[(good, missing)]).is_err());
        assert!(summarize_workload("empty", Wall, false, &[]).is_err());
    }

    #[test]
    fn direct_cmd_splits_and_round_trips() {
        let argv = parse_direct_cmd(
            r#"'C:\my files\tool' '' "" 'a'"b" a\&b a#b # ignored | &
            "a\"\\\$\`\q" '$(x)' '#' "it's" "a>b" "<" "|" ";" '`' '$' "#,
        )
        .unwrap();
        assert_eq!(
            argv,
            [
                r"C:\my files\tool",
                "",
                "",
                "ab",
                "a&b",
                "a#b",
                "a\"\\$`\\q",
                "$(x)",
                "#",
                "it's",
                "a>b",
                "<",
                "|",
                ";",
                "`",
                "$"
            ]
        );
        assert_eq!(parse_direct_cmd(&quote_for_hyperfine(&argv)).unwrap(), argv);
        assert_eq!(
            quote_for_hyperfine(&parse_direct_cmd(r"prog a\&b").unwrap()),
            "prog 'a&b'"
        );
        assert_eq!(
            parse_direct_cmd("a\\\nb \\\n \"c\\\nd\"").unwrap(),
            ["ab", "cd"]
        );
        assert_eq!(
            parse_direct_cmd(r#"sh -c 'echo "$1"' _ "{out}""#).unwrap(),
            ["sh", "-c", r#"echo "$1""#, "_", "{out}"]
        );
        for cmd in ["", " # blank", "foo \\", "foo '", "foo \""] {
            assert!(parse_direct_cmd(cmd).is_err(), "{cmd}");
        }
        for op in ["|", "&&", ";", ">", "<", "`", "$("] {
            assert!(
                parse_direct_cmd(&format!("tool a{op}b"))
                    .unwrap_err()
                    .contains("--shell=none")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn real_hyperfine_and_oracle_deliver_identical_argv() {
        if matches!(Command::new("hyperfine").arg("--version").output(), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return;
        }
        let dir = temp("argv parity");
        let argv = parse_direct_cmd(
            r#"sh -c 'printf "%s\0" "$@" > "args out"' _ 'a path/file' "it's" 'a"b' a\&b ''"#,
        )
        .unwrap();
        let file = Path::new("args out");
        let oracle = run_oracle_capture_argv(&dir, &argv, Some(file), None).unwrap();
        assert_eq!(oracle, b"a path/file\0it's\0a\"b\0a&b\0\0");
        run_once_hyperfine(
            &dir,
            Path::new("hf.json"),
            &quote_for_hyperfine(&argv),
            Some(file),
            None,
        )
        .unwrap();
        assert_eq!(fs::read(dir.join(file)).unwrap(), oracle);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oracle_requires_fresh_file_and_preserves_binary_stdout_and_file() {
        let dir = temp("oracle");
        let output = dir.join("out");
        let bytes = b"\xff\0\xfe";
        fs::write(dir.join("input"), bytes).unwrap();
        fs::write(&output, bytes).unwrap();
        let (read, copy, fail) = if cfg!(windows) {
            (
                "cmd /C type input",
                "cmd /C copy /b input out",
                "cmd /C exit 1",
            )
        } else {
            ("cat input", "cp input out", "sh -c 'exit 1'")
        };
        let run =
            |cmd, file| run_oracle_capture_argv(&dir, &parse_direct_cmd(cmd).unwrap(), file, None);
        let err = run(read, Some(&output)).unwrap_err();
        assert!(err.contains("did not create"));
        assert!(!output.exists());
        let stdout = run(read, None).unwrap();
        let file = run(copy, Some(Path::new("out"))).unwrap();
        compare_oracle_bytes("binary", bytes, &stdout).unwrap();
        compare_oracle_bytes("binary", bytes, &file).unwrap();
        assert!(run(fail, None).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn byte_mismatch_reports_first_difference_or_end_of_prefix() {
        let err = compare_oracle_bytes("blob", b"\xff\xfe", b"\xff\xfd\0").unwrap_err();
        for s in ["blob", "2 bytes", "3 bytes", "offset 1"] {
            assert!(err.contains(s), "{err}");
        }
        assert!(
            compare_oracle_bytes("short", b"abc", b"ab")
                .unwrap_err()
                .contains("offset 2")
        );
    }

    const LIMITS: ParetoThresholds = ParetoThresholds {
        min_speedup_pct: 4.,
        min_rss_reduction_pct: 5.,
        max_rss_regression_pct: 2.,
        max_speed_regression_pct: 1.,
    };

    fn bench(name: &str, after: RunMetrics) -> WorkloadBench {
        summarize_workload(
            name,
            Instructions,
            false,
            &[(sample(100., 100., 100.), after); 6],
        )
        .unwrap()
    }

    #[test]
    fn any_significant_win_on_the_requested_axis_suffices() {
        let fast = [bench("fast", sample(101., 96., 102.))];
        let small = [bench("small", sample(100., 100., 95.))];
        assert!(pareto_verdict(Runtime, &LIMITS, &fast).is_ok());
        assert!(pareto_verdict(Memory, &LIMITS, &fast).is_err());
        assert!(pareto_verdict(Memory, &LIMITS, &small).is_ok());
        assert!(pareto_verdict(Runtime, &LIMITS, &small).is_err());
        assert!(pareto_verdict(Pareto, &LIMITS, &fast).is_ok());
        assert!(pareto_verdict(Pareto, &LIMITS, &small).is_ok());
        assert!(pareto_verdict(Runtime, &LIMITS, &[]).is_err());
    }

    #[test]
    fn each_workload_is_judged_by_its_own_objective() {
        let own = |pairs: &[(&str, MeasureObjective)]| -> WorkloadObjectives {
            pairs.iter().map(|(n, o)| (n.to_string(), *o)).collect()
        };
        let fast = bench("fast", sample(100., 90., 100.));
        let small = bench("small", sample(100., 100., 90.));
        let same = bench("same", sample(100., 100., 100.));
        let memory = own(&[("small", Memory)]);
        let verdict = |own: &WorkloadObjectives, workloads: &[WorkloadBench]| {
            pareto_verdict_per_workload(Runtime, own, &LIMITS, workloads)
        };
        // one win on any workload's own axis is enough, none is not
        assert!(verdict(&own(&[]), &[small.clone(), same.clone()]).is_err());
        assert!(verdict(&memory, &[small.clone(), same.clone()]).is_ok());
        let err = verdict(&own(&[("fast", Memory)]), &[fast.clone(), same.clone()]);
        let err = err.unwrap_err();
        assert!(err.contains("fast: RSS reduction 0%"), "{err}");
        assert!(err.contains("same: speedup 0%"), "{err}");

        // only a workload whose objective reads RSS needs it
        let mut no_rss = same.clone();
        (no_rss.rss_reduction_pct, no_rss.p_rss) = (None, None);
        let holdout = std::slice::from_ref(&no_rss);
        let check = |global, own: &WorkloadObjectives, w: &[WorkloadBench]| {
            check_regressions_per_workload(global, own, &LIMITS, w)
        };
        assert!(check(Runtime, &own(&[]), holdout).is_ok());
        assert!(check(Runtime, &own(&[("same", Pareto)]), holdout).is_err());
        assert!(check(Pareto, &own(&[("same", Runtime)]), holdout).is_ok());
        // a runtime holdout still may not grow its measured RSS
        let grown = [bench("same", sample(100., 100., 103.))];
        let err = check(Memory, &own(&[("same", Runtime)]), &grown).unwrap_err();
        assert!(err.contains("peak RSS"), "{err}");

        let measured = |hold: &[WorkloadBench]| {
            let train = vec![fast.clone()];
            MeasuredWorkloads::new(Runtime, &own(&[]), &LIMITS, train, hold.to_vec())
        };
        assert!(measured(holdout).verdict.is_ok());
        let failed = measured(&grown);
        assert_eq!(failed.verdict.unwrap_err(), "holdout_regression");
        assert_eq!((failed.train.len(), failed.holdout.len()), (1, 1));
        assert!(matches!(
            classify_train_verdict_per_workload(Runtime, &memory, &LIMITS, &grown),
            Stage2Verdict::TrainRegression(_)
        ));
    }

    #[test]
    fn windows_rejects_any_selected_workload_that_needs_rss() {
        let workload = |own: &str| -> crate::config::Workload {
            toml::from_str(&format!("name='a'\ncmd='x'\noracle='stdout-equal'\n{own}")).unwrap()
        };
        let plain = [workload("")];
        let mixed = [workload(""), workload("holdout=true\nobjective='memory'")];
        assert!(check_rss_platform(true, Runtime, &plain).is_ok());
        assert!(check_rss_platform(true, Pareto, &plain).is_err());
        assert!(check_rss_platform(true, Runtime, &mixed).is_err());
        assert!(check_rss_platform(true, Memory, &[workload("objective='runtime'")]).is_ok());
        assert!(check_rss_platform(false, Memory, &mixed).is_ok());
    }

    #[test]
    fn win_cannot_hide_other_workloads_wall_time_or_peak_rss_regressions() {
        let fast = bench("fast", sample(100., 90., 100.));
        for (axis, after) in [
            ("instructions", sample(100., 102., 100.)),
            ("wall", sample(102., 90., 100.)),
            ("RSS", sample(100., 90., 103.)),
        ] {
            let workloads = [fast.clone(), bench("second", after)];
            let err = pareto_verdict(Runtime, &LIMITS, &workloads).unwrap_err();
            assert!(err.contains("second") && err.contains(axis), "{err}");
        }
    }

    #[test]
    fn memory_and_pareto_need_rss_for_every_workload() {
        let mut w = bench("fast", sample(100., 90., 100.));
        w.p_rss = None;
        for reduction in [Some(0.), None] {
            w.rss_reduction_pct = reduction;
            let workloads = std::slice::from_ref(&w);
            assert!(pareto_verdict(Runtime, &LIMITS, workloads).is_ok());
            for objective in [Memory, Pareto] {
                assert!(
                    pareto_verdict(objective, &LIMITS, workloads)
                        .unwrap_err()
                        .contains("RSS")
                );
            }
        }
    }
}
