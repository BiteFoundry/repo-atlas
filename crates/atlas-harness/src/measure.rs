//! Stage 2 checks output bytes before spending time on paired measurements.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use std::{env, fs, io};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasureObjective {
    Runtime,
    Memory,
    Pareto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasureTimeMetric {
    Instructions,
    Wall,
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
    pub p_time: f64,
    pub before_wall: f64,
    pub after_wall: f64,
    pub wall_speedup_pct: f64,
    pub before_rss: Option<f64>,
    pub after_rss: Option<f64>,
    pub rss_reduction_pct: Option<f64>,
    pub p_rss: Option<f64>,
}

fn clear_output(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {e}", path.display())),
    }
}

fn capture(wt: &Path, cmd: &mut Command, extra_path: Option<&Path>) -> Result<Vec<u8>, String> {
    cmd.current_dir(wt);
    if let Some(dir) = extra_path {
        let path = env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(dir.to_owned()).chain(env::split_paths(&path));
        cmd.env(
            "PATH",
            env::join_paths(paths).map_err(|e| format!("PATH: {e}"))?,
        );
    }
    let out = cmd
        .output()
        .map_err(|e| format!("{:?}: {e}", cmd.get_program()))?;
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
    let stdout = capture(wt, Command::new(&argv[0]).args(&argv[1..]), extra_path)?;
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
    let value = |metric: &str| measurement[metric]["value"].as_f64();
    Ok(RunMetrics {
        time_wall: value("time_wall_clock")
            .ok_or("hyperfine JSON: missing time_wall_clock.value")?,
        instructions: value("instructions"),
        rss_bytes: value("memory_peak_resident"),
    })
}

pub fn run_once_hyperfine(
    wt: &Path,
    scratch_json: &Path,
    cmd: &str,
    scratch_out: Option<&Path>,
    extra_path: Option<&Path>,
) -> Result<RunMetrics, String> {
    let json = wt.join(scratch_json);
    clear_output(&json)?;
    if let Some(out) = scratch_out {
        clear_output(&wt.join(out))?;
    }
    let metrics = if cfg!(windows) {
        "time_wall_clock"
    } else {
        "time_wall_clock,memory_peak_resident"
    };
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
    capture(wt, &mut c, extra_path)?;
    let data = fs::read_to_string(&json).map_err(|e| format!("{}: {e}", json.display()))?;
    parse_single_hyperfine(&data)
}

/// Alternate execution order, keeping every stored pair in (before, after) order.
pub fn measure_pairs<F>(
    name: &str,
    time_metric: MeasureTimeMetric,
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
    summarize_workload(name, time_metric, require_rss, &pairs)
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
    if pairs.is_empty() {
        return Err(format!("{name}: no measured pairs"));
    }
    let mut wall = Vec::new();
    let mut instructions = Vec::new();
    let mut rss = Vec::new();
    for (i, (b, a)) in pairs.iter().enumerate() {
        let valid = |x: f64| x.is_finite() && x > 0.0;
        if !valid(b.time_wall) || !a.time_wall.is_finite() {
            return Err(format!(
                "{name} pair {i}: invalid wall time {} -> {}",
                b.time_wall, a.time_wall
            ));
        }
        wall.push((b.time_wall, a.time_wall));
        if let (Some(x), Some(y)) = (b.instructions, a.instructions)
            && valid(x)
            && valid(y)
        {
            instructions.push((x, y));
        }
        match (b.rss_bytes, a.rss_bytes) {
            (Some(x), Some(y)) if valid(x) && y.is_finite() => rss.push((x, y)),
            (x, y) if require_rss => {
                return Err(format!(
                    "{name} pair {i}: missing or invalid peak RSS {x:?} -> {y:?}, use Linux/WSL2 or macOS"
                ));
            }
            _ => {}
        }
    }
    let (before_wall, after_wall, wall_speedup_pct) = medians(&wall);
    let (metric, time, stats) =
        if requested_time == MeasureTimeMetric::Instructions && instructions.len() == pairs.len() {
            ("instructions", &instructions, medians(&instructions))
        } else {
            ("wall", &wall, (before_wall, after_wall, wall_speedup_pct))
        };
    let (before_time, after_time, speedup_pct) = stats;
    let (before_rss, after_rss, rss_reduction_pct, p_rss) = if rss.len() == pairs.len() {
        let (b, a, pct) = medians(&rss);
        (Some(b), Some(a), Some(pct), Some(paired_p(&rss)))
    } else {
        (None, None, None, None)
    };
    Ok(WorkloadBench {
        name: name.into(),
        time_metric: metric.into(),
        requested_time_metric: match requested_time {
            MeasureTimeMetric::Instructions => "instructions",
            MeasureTimeMetric::Wall => "wall",
        }
        .into(),
        pairs: pairs.len(),
        before_time,
        after_time,
        speedup_pct,
        p_time: paired_p(time),
        before_wall,
        after_wall,
        wall_speedup_pct,
        before_rss,
        after_rss,
        rss_reduction_pct,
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

pub fn classify_train_verdict(
    objective: MeasureObjective,
    thresholds: &ParetoThresholds,
    workloads: &[WorkloadBench],
) -> Stage2Verdict {
    match pareto_verdict(objective, thresholds, workloads) {
        Ok(()) => Stage2Verdict::Pass,
        Err(reason) if check_regressions(objective, thresholds, workloads).is_err() => {
            Stage2Verdict::TrainRegression(reason)
        }
        Err(reason) => Stage2Verdict::TrainThreshold(reason),
    }
}

pub fn check_regressions(
    objective: MeasureObjective,
    thresholds: &ParetoThresholds,
    workloads: &[WorkloadBench],
) -> Result<(), String> {
    let speed_limit = thresholds.max_speed_regression_pct;
    for w in workloads {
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
        if objective != MeasureObjective::Runtime
            && (w.rss_reduction_pct.is_none() || w.p_rss.is_none())
        {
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

pub fn pareto_verdict(
    objective: MeasureObjective,
    thresholds: &ParetoThresholds,
    workloads: &[WorkloadBench],
) -> Result<(), String> {
    const P_MAX: f64 = 0.05;
    if workloads.is_empty() {
        return Err("no workloads measured".into());
    }
    let mut won = false;
    check_regressions(objective, thresholds, workloads)?;
    for w in workloads {
        let runtime_win = w.speedup_pct >= thresholds.min_speedup_pct && w.p_time < P_MAX;
        let memory_win = w
            .rss_reduction_pct
            .is_some_and(|r| r >= thresholds.min_rss_reduction_pct)
            && w.p_rss.is_some_and(|p| p < P_MAX);
        won |= match objective {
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
        if objective != MeasureObjective::Memory {
            reason.push_str(&format!(
                " speedup {}% (need {}%, p={})",
                w.speedup_pct, thresholds.min_speedup_pct, w.p_time
            ));
        }
        if objective != MeasureObjective::Runtime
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
        let pairs = [
            (sample(2., 0., 2.), sample(1., 1., 1.)),
            (sample(8., 1., 8.), sample(8., 2., 8.)),
        ];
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
