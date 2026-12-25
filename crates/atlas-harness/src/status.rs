//! `atlas-harness status`: where a run stands, from the files it keeps. Nothing is written, and no
//! holdout workload's name, number or error is shown.

use crate::{
    export::{self, MARK as EXPORT_MARK},
    ledger, progress, report,
    usage::AgentUsage,
    workspace::stage_run::S0Stage,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum StatusFormat {
    Text,
    Json,
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatusReport {
    pub schema: &'static str,
    /// `v1`, `v2`, or `export` for a folder of v2 results alone
    pub layout: &'static str,
    /// `completed`, `partial_s0`, `failed_s0`, `in_progress_s0`, `in_progress_rsi` or
    /// `in_progress_legacy`. In progress: not finished, whether or not a process still runs.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub completed_stages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_detail: Option<String>,
    /// Attempts in the log: those committed, and those rejected or failed
    pub committed: usize,
    pub rejected: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_verify_passed: Option<bool>,
    /// Slot folders of which neither the log nor a passed attempt tells: running, or interrupted
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unrecorded_slots: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch: Option<BatchStatus>,
    /// What the agents used so far, of a run whose agents tell
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_usage: Option<AgentUsage>,
}

/// What may be shown of v1's `beam/batch.json`, whose `passed` holds holdout measurements.
#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchStatus {
    pub round: Option<u64>,
    pub tournament: Option<bool>,
    pub assigned_count: usize,
    pub passed_count: usize,
    pub winner_beam: Option<u64>,
    pub finalized: Vec<u64>,
    pub pending_stack_count: usize,
}

pub(crate) fn show(path: &Path, run: Option<&str>, format: StatusFormat) -> Result<()> {
    let status = inspect(path, run)?;
    match format {
        StatusFormat::Json => println!("{}", serde_json::to_string_pretty(&status)?),
        StatusFormat::Text => print!("{}", text(&status)?),
    }
    Ok(())
}

/// The status of `run`, or of the last run, at `path`: a repository or its `.atlas-harness`, or a
/// v2 state root, run folder or export folder.
pub(crate) fn inspect(path: &Path, run: Option<&str>) -> Result<StatusReport> {
    let look = || {
        // first: an export says whose it is, and may lie next to others of the names below
        let marker = json(&path.join(EXPORT_MARK)).unwrap_or_default();
        if let Some(id) = string(&marker["runId"]) {
            // the output of a run may be its state root itself
            return if path.join("runs").join(id).join("private").is_dir() {
                inspect_state(path, run)
            } else {
                inspect_export(path, run)
            };
        }
        // before the rest: a repository may have folders of the other names itself
        let state = path.join(".atlas-harness");
        if state.is_dir() {
            return inspect_state(&state, run);
        }
        if path.join("private").is_dir() {
            return inspect_run(path, run);
        }
        if path.join("runs").is_dir() || path.join("log.jsonl").is_file() {
            return inspect_state(path, run);
        }
        for dir in [path.to_owned(), path.join("export")] {
            if dir.join(EXPORT_MARK).is_file() || dir.join("report.json").is_file() {
                return inspect_export(&dir, run);
            }
        }
        anyhow::bail!("no atlas-harness run here")
    };
    look().with_context(|| path.display().to_string())
}

/// The JSON file at `path`, null when there is none.
fn json(path: &Path) -> Result<Value> {
    match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("invalid {}", path.display()))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Value::Null),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

fn log_rows(path: &Path) -> Result<Vec<Value>> {
    match fs::read(path) {
        // the last line may still be being written
        Ok(bytes) => Ok(report::rows(&String::from_utf8_lossy(&bytes))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

/// A string that says something.
fn string(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The usage in budget.json, or in `agentUsage` of report.json, when it says something.
fn usage(v: &Value) -> Option<AgentUsage> {
    Some(AgentUsage::from_budget_json(v)).filter(|u| !u.is_empty())
}

fn new(layout: &'static str) -> StatusReport {
    StatusReport {
        schema: "atlas-harness-status/1",
        layout,
        ..StatusReport::default()
    }
}

fn count<'a>(s: &mut StatusReport, rows: impl IntoIterator<Item = &'a Value>) {
    for row in rows {
        match row["outcome"].as_str() {
            Some("commit") => s.committed += 1,
            Some("reject" | "fail") => s.rejected += 1,
            _ => {}
        }
    }
}

/// A folder with runs: v2's, whose run folders have a `private`, else v1's.
fn inspect_state(state: &Path, run: Option<&str>) -> Result<StatusReport> {
    let v1 = state.join("log.jsonl").is_file() || state.join("runs/latest-rsi").is_file();
    match report::latest(state, run) {
        Ok(dir) if dir.join("private").is_dir() || !v1 && !is_stamp(&dir) => inspect_run(&dir, run),
        _ => inspect_v1(state, run),
    }
}

fn inspect_run(dir: &Path, run: Option<&str>) -> Result<StatusReport> {
    let id = fs::canonicalize(dir)?;
    let id = id.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    ensure!(run.is_none_or(|r| r == id), "no matching run");
    let p = dir.join("private");
    let current = json(&p.join("current.json"))?;
    let budget = json(&p.join("budget.json"))?;
    let rows = log_rows(&p.join("log.jsonl"))?;
    let mut s = StatusReport {
        run_id: Some(id.into()),
        stop_reason: string(&budget["stopReason"]),
        snapshot_id: string(&current["snapshotId"]),
        round: budget["round"].as_u64(),
        elapsed_seconds: budget["elapsedSeconds"].as_u64(),
        agent_usage: usage(&budget),
        ..new("v2")
    };
    count(&mut s, &rows);
    s.unrecorded_slots = unrecorded_slots(dir, &rows)?;
    if !current.is_null() {
        // a run that goes on after --baseline-only still has that stop's report
        let report = json(&p.join("report.json"))?;
        let reported = s.stop_reason.is_some()
            && s.snapshot_id.is_some()
            && string(&report["snapshotId"]) == s.snapshot_id
            && string(&report["stopReason"]) == s.stop_reason;
        if reported {
            s.state = "completed";
            s.final_verify_passed = report["finalVerify"]["passed"].as_bool();
        } else {
            s.state = "in_progress_rsi";
            s.phase = Some(if s.stop_reason.is_some() {
                "finalizing"
            } else {
                "optimize"
            });
        }
        return Ok(s);
    }
    let summary = json(&p.join("baseline-summary.json"))?;
    let saved = json(&p.join("s0-progress.json"))?;
    s.completed_stages = if saved.is_null() {
        // only a run in stages keeps s0-progress.json, any other just the time of each stage
        let stages = S0Stage::ALL.map(|stage| serde_json::json!(stage));
        let done = |stage: &&Value| {
            let name = stage.as_str().unwrap_or_default();
            summary["durationsMs"][name].is_number() && summary["failedPhase"] != name
        };
        stages.iter().filter(done).filter_map(string).collect()
    } else {
        let stages = saved["completedStages"].as_array();
        (stages.into_iter().flatten()).filter_map(string).collect()
    };
    s.elapsed_seconds = s
        .elapsed_seconds
        .or_else(|| saved["elapsedSeconds"].as_u64());
    if let Some(phase) = summary["failedPhase"].as_str() {
        s.state = "failed_s0";
        s.failed_phase = Some(phase.into());
        s.failed_detail =
            (summary["failedDetail"].as_str()).map(|d| progress::s0_failure(phase, d));
    } else if !s.completed_stages.is_empty() {
        s.state = "partial_s0";
    } else {
        s.state = "in_progress_s0";
    }
    Ok(s)
}

/// The `work/slot-*` folders without a log row or a passed attempt.
fn unrecorded_slots(dir: &Path, rows: &[Value]) -> Result<Vec<String>> {
    let logged: BTreeSet<&str> = rows.iter().filter_map(|r| r["slot"].as_str()).collect();
    let mut slots = Vec::new();
    for name in folders(&dir.join("work"))? {
        if name.starts_with("slot-") && !logged.contains(name.as_str()) {
            let host = dir.join("private/work-host").join(&name);
            let passed = (folders(&host)?.iter())
                .any(|a| a.starts_with("attempt-") && host.join(a).join("row.json").is_file());
            if !passed {
                slots.push(name);
            }
        }
    }
    Ok(slots)
}

/// The names of the folders in `dir`, sorted; none when it is not there.
fn folders(dir: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| dir.display().to_string()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            names.extend(entry.file_name().into_string());
        }
    }
    names.sort();
    Ok(names)
}

fn inspect_export(dir: &Path, run: Option<&str>) -> Result<StatusReport> {
    let marker = json(&dir.join(EXPORT_MARK))?;
    let report = match export::committed_report(dir)? {
        Some(report) => report,
        None => json(&dir.join("report.json"))?,
    };
    let run_id = string(&report["runId"]).or_else(|| string(&marker["runId"]));
    ensure!(
        run.is_none_or(|r| run_id.as_deref() == Some(r)),
        "no matching run"
    );
    let mut s = StatusReport {
        run_id,
        stop_reason: string(&report["stopReason"]),
        snapshot_id: string(&report["snapshotId"]),
        final_verify_passed: report["finalVerify"]["passed"].as_bool(),
        agent_usage: usage(&report["agentUsage"]),
        ..new("export")
    };
    count(&mut s, report["rows"].as_array().into_iter().flatten());
    if s.stop_reason.is_some() {
        s.state = "completed";
    } else {
        // the marker comes before the first bundle
        (s.state, s.phase) = ("in_progress_rsi", Some("finalizing"));
    }
    Ok(s)
}

/// The number that names a v1 run: `atlas-harness/<stamp>` in the log, `<stamp>` in `runs`.
fn stamp(run: &str) -> Option<u64> {
    let run = run.trim();
    // v2 names are padded with zeros and end in a process number
    let name = run.strip_prefix("atlas-harness/").unwrap_or(run);
    name.parse().ok().filter(|n: &u64| n.to_string() == name)
}

fn is_stamp(dir: &Path) -> bool {
    dir.file_name().and_then(|n| stamp(n.to_str()?)).is_some()
}

fn inspect_v1(state: &Path, run: Option<&str>) -> Result<StatusReport> {
    let rows = log_rows(&state.join("log.jsonl"))?;
    let started = fs::read_to_string(state.join("runs/latest-rsi"))
        .ok()
        .and_then(|branch| stamp(&branch));
    let last = |rsi| ledger::last_run_for_kind(&rows, rsi).and_then(stamp);
    let dirs = folders(&state.join("runs"))?;
    let newest = dirs.iter().filter_map(|n| stamp(n)).max();
    let id = match run {
        Some(run) => stamp(run),
        None => [started, last(true), last(false), newest]
            .into_iter()
            .flatten()
            .max(),
    }
    .context("no matching run")?;
    let of_run: Vec<&Value> = (rows.iter())
        .filter(|r| r["run"].as_str().and_then(stamp) == Some(id))
        .collect();
    let dir: PathBuf = state.join("runs").join(id.to_string());
    let mut s = StatusReport {
        run_id: Some(format!("atlas-harness/{id}")),
        round: of_run.iter().filter_map(|r| r["round"].as_u64()).max(),
        ..new("v1")
    };
    count(&mut s, of_run.iter().copied());
    if !dir.is_dir() {
        // the runs without rounds share one state folder, and nothing says that one has ended
        ensure!(!of_run.is_empty(), "no matching run");
        s.state = "in_progress_legacy";
        return Ok(s);
    }
    let batch = json(&dir.join("beam/batch.json"))?;
    let len = |key: &str| batch[key].as_array().map_or(0, Vec::len);
    if !batch.is_null() {
        let finalized = batch["finalized"].as_array().into_iter().flatten();
        s.batch = Some(BatchStatus {
            round: batch["round"].as_u64(),
            tournament: batch["tournament"].as_bool(),
            assigned_count: len("assigned"),
            passed_count: len("passed"),
            winner_beam: batch["winner_beam"].as_u64(),
            finalized: finalized.filter_map(Value::as_u64).collect(),
            pending_stack_count: usize::from(!batch["pending_stack"].is_null()),
        });
        s.round = s.round.max(batch["round"].as_u64());
    }
    // base.head, and then latest-rsi, name a run once its baseline is measured
    let measured = dir.join("base.head").is_file() || started == Some(id) || !of_run.is_empty();
    // a resumed run has its batch before it logs anything after the verification
    let active = len("finalized") < len("assigned");
    match of_run
        .last()
        .filter(|r| r["outcome"] == "verify" && !active)
    {
        Some(verify) => {
            s.state = "completed";
            s.final_verify_passed = verify["reproduced"].as_bool();
        }
        None if measured => (s.state, s.phase) = ("in_progress_rsi", Some("optimize")),
        None => s.state = "in_progress_s0",
    }
    Ok(s)
}

fn text(s: &StatusReport) -> Result<String> {
    let mut out = String::new();
    writeln!(out, "{} ({})", s.run_id.as_deref().unwrap_or("-"), s.layout)?;
    writeln!(out, "state: {}", s.state)?;
    let number = |n: Option<u64>| n.map(|n| n.to_string());
    let list = |v: &[String]| (!v.is_empty()).then(|| v.join(", "));
    for (name, value) in [
        ("phase", s.phase.map(str::to_owned)),
        ("stop reason", s.stop_reason.clone()),
        ("snapshot", s.snapshot_id.clone()),
        ("round", number(s.round)),
        ("elapsed seconds", number(s.elapsed_seconds)),
        (
            "usage",
            (s.agent_usage.as_ref()).map(|u| report::usage_line(&serde_json::json!(u))),
        ),
        ("completed stages", list(&s.completed_stages)),
        ("failed stage", s.failed_phase.clone()),
        ("failure", s.failed_detail.clone()),
        (
            "final verify",
            (s.final_verify_passed).map(|p| if p { "passed" } else { "failed" }.into()),
        ),
        ("unrecorded slots", list(&s.unrecorded_slots)),
    ] {
        if let Some(value) = value {
            writeln!(out, "{name}: {value}")?;
        }
    }
    let (committed, rejected) = (s.committed, s.rejected);
    writeln!(out, "attempts: {committed} committed, {rejected} rejected")?;
    if let Some(b) = &s.batch {
        writeln!(
            out,
            "batch: round {}, {} assigned, {} passed, {} finalized",
            b.round.unwrap_or(0),
            b.assigned_count,
            b.passed_count,
            b.finalized.len()
        )?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use serde_json::json as j;

    const RUN: &str = "00001765480000000000-7";

    fn put(path: PathBuf, v: &Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, v.to_string()).unwrap();
    }

    fn log(path: PathBuf, rows: &[Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        fs::write(path, text + "{\"run\":\"cut").unwrap();
    }

    /// A v2 state root with one run, and the run's `private`.
    fn v2(name: &str) -> (PathBuf, PathBuf) {
        let root = fixture::temp(name);
        let private = root.join("runs").join(RUN).join("private");
        fs::create_dir_all(&private).unwrap();
        (root, private)
    }

    #[test]
    fn status_of_s0() {
        let (root, p) = v2("status-s0");
        let state = || inspect(&root, None).unwrap();
        assert_eq!(state().state, "in_progress_s0");
        put(p.join("s0-progress.json"), &j!({"completedStages": []}));
        put(p.join("baseline-summary.json"), &j!({"durationsMs": {}}));
        assert_eq!(state().state, "in_progress_s0");

        // a run that is not in stages has only the summary, also of a stage that failed
        fs::remove_file(p.join("s0-progress.json")).unwrap();
        let durations = j!({"index": 0, "generate_cdb": 2, "collect_s0": 1});
        put(
            p.join("baseline-summary.json"),
            &j!({"durationsMs": durations}),
        );
        let s = state();
        assert_eq!(s.state, "partial_s0");
        assert_eq!(s.completed_stages, ["collect_s0", "generate_cdb", "index"]);
        put(
            p.join("baseline-summary.json"),
            &j!({"durationsMs": durations, "failedPhase": "index", "failedDetail": "exit 1"}),
        );
        let s = state();
        assert_eq!(s.state, "failed_s0");
        assert_eq!(s.completed_stages, ["collect_s0", "generate_cdb"]);
        put(p.join("baseline-summary.json"), &j!({"durationsMs": {}}));

        let done = j!({"completedStages": ["collect_s0", "index"], "elapsedSeconds": 9});
        put(p.join("s0-progress.json"), &done);
        let s = state();
        assert_eq!((s.state, s.elapsed_seconds), ("partial_s0", Some(9)));
        assert_eq!(s.completed_stages, ["collect_s0", "index"]);

        let failed = |phase, detail| j!({"failedPhase": phase, "failedDetail": detail});
        let build = failed("build", "cc: exit 1");
        put(p.join("baseline-summary.json"), &build);
        let s = state();
        assert_eq!(s.state, "failed_s0");
        assert_eq!(s.failed_detail.unwrap(), "cc: exit 1");
        let measure = failed("measure_baseline", "SECRET_HOLDOUT: exit 3");
        put(p.join("baseline-summary.json"), &measure);
        let s = state();
        assert_eq!(s.state, "failed_s0");
        assert_eq!(s.failed_phase.as_deref(), Some("measure_baseline"));
        assert_eq!(
            s.failed_detail.as_deref(),
            Some("baseline_measurement_failed")
        );
        let shown = serde_json::to_string(&s).unwrap() + &text(&s).unwrap();
        assert!(!shown.contains("SECRET") && !shown.contains("exit 3"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn status_of_a_v2_run_from_its_baseline_to_its_report() {
        let (root, p) = v2("status-rsi");
        let state = || {
            let s = inspect(&root, None).unwrap();
            // the run folder says the same
            assert_eq!(inspect(p.parent().unwrap(), Some(RUN)).unwrap(), s);
            (s.state, s.phase)
        };
        let budget = |v: Value| put(p.join("budget.json"), &v);
        let report = |snapshot, stop| {
            let v = j!({"runId": RUN, "snapshotId": snapshot, "stopReason": stop,
                "finalVerify": {"passed": true, "reason": "SECRET_HOLDOUT"}});
            put(p.join("report.json"), &v);
        };
        put(p.join("current.json"), &j!({"snapshotId": "a"}));
        budget(j!({"stopReason": "baseline_only", "elapsedSeconds": 1}));
        assert_eq!(state(), ("in_progress_rsi", Some("finalizing")));
        report("a", "baseline_only");
        assert_eq!(state(), ("completed", None));
        // --resume after --baseline-only, whose report stays
        budget(j!({"stopReason": null, "round": 1, "elapsedSeconds": 1}));
        assert_eq!(state(), ("in_progress_rsi", Some("optimize")));
        budget(j!({"round": 2, "elapsedSeconds": 5}));
        assert_eq!(state(), ("in_progress_rsi", Some("optimize")));
        // stopped, on the first snapshot and then on another, and not reported yet
        budget(j!({"stopReason": "no_winner"}));
        assert_eq!(state(), ("in_progress_rsi", Some("finalizing")));
        put(p.join("current.json"), &j!({"snapshotId": "b"}));
        report("a", "no_winner");
        assert_eq!(state(), ("in_progress_rsi", Some("finalizing")));
        report("b", "no_winner");
        assert_eq!(state(), ("completed", None));
        let s = inspect(&root, None).unwrap();
        assert_eq!(s.final_verify_passed, Some(true));
        assert!(!serde_json::to_string(&s).unwrap().contains("SECRET"));
        assert!(inspect(&root, Some("other")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn status_tells_what_the_agents_used_when_they_told() {
        let (root, p) = v2("status-usage");
        put(p.join("current.json"), &j!({"snapshotId": "a"}));
        let report = j!({"runId": RUN, "snapshotId": "a", "stopReason": "max_cost_usd",
            "agentUsage": {"costUsd": 9.0, "costPerWinUsd": 9.0},
            "finalVerify": {"passed": false, "reason": "SECRET_HOLDOUT: 12.5% slower"},
            "rows": [{"outcome": "commit", "holdouts": [{"name": "SECRET_HOLDOUT"}]}]});
        put(p.join("report.json"), &report);
        let shown = |dir: &Path| {
            let s = inspect(dir, None).unwrap();
            let shown = (serde_json::to_value(&s).unwrap(), text(&s).unwrap());
            for secret in ["SECRET", "12.5", "slower", "holdout"] {
                assert!(!format!("{} {}", shown.0, shown.1).contains(secret));
            }
            shown
        };
        // a run of before, or one whose agents tell nothing
        for budget in [j!({"round": 2, "elapsedSeconds": 5}), j!({"agentCalls": 0})] {
            put(p.join("budget.json"), &budget);
            let (json, text) = shown(&root);
            assert!(json.get("agentUsage").is_none() && !text.contains("usage"));
        }
        let budget = j!({"round": 2, "elapsedSeconds": 5, "stopReason": "max_cost_usd",
            "costUsd": 0.75, "inputTokens": 1200, "outputTokens": 340, "cacheReadTokens": 5000,
            "agentCalls": 3});
        put(p.join("budget.json"), &budget);
        let (json, text) = shown(&root);
        assert_eq!(json["state"], "completed");
        // the run's own total, not what its report says of the cost of a win
        let usage = j!({"costUsd": 0.75, "inputTokens": 1200, "outputTokens": 340,
            "cacheReadTokens": 5000, "agentCalls": 3});
        assert_eq!(json["agentUsage"], usage);
        let line = "\nusage: $0.7500 · in 1200 · out 340 · cacheRead 5000 · calls 3\n";
        assert!(text.contains(line), "{text}");

        // an export has the total in its report
        let dir = fixture::temp("status-usage-export");
        put(dir.join("report.json"), &report);
        let (json, text) = shown(&dir);
        assert_eq!(json["agentUsage"], j!({"costUsd": 9.0}));
        assert!(text.contains("\nusage: $9.0000 · in 0 · out 0 · cacheRead 0 · calls 0\n"));
        let mut report = report;
        report.as_object_mut().unwrap().remove("agentUsage");
        put(dir.join("report.json"), &report);
        let (json, text) = shown(&dir);
        assert!(json.get("agentUsage").is_none() && !text.contains("usage"));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn status_lists_only_slots_nothing_tells_of() {
        let (root, p) = v2("status-slots");
        let run = p.parent().unwrap();
        for slot in ["slot-0-1", "slot-1-1", "slot-2-1", "slot-0-2", "other"] {
            fs::create_dir_all(run.join("work").join(slot)).unwrap();
            fs::create_dir_all(p.join("work-host").join(slot).join("attempt-1")).unwrap();
        }
        put(p.join("current.json"), &j!({"snapshotId": "a"}));
        // slot-1-1 passed, and another was promoted: it has no row in the log
        put(p.join("work-host/slot-1-1/attempt-1/row.json"), &j!({}));
        let rows = [
            j!({"outcome": "baseline"}),
            j!({"slot": "slot-0-1", "outcome": "commit"}),
            j!({"slot": "slot-2-1", "outcome": "reject"}),
        ];
        log(p.join("log.jsonl"), &rows);
        let s = inspect(&root, None).unwrap();
        assert_eq!(s.unrecorded_slots, ["slot-0-2"]);
        assert_eq!((s.committed, s.rejected), (1, 1));
        let shown = serde_json::to_value(&s).unwrap();
        assert_eq!(shown["unrecordedSlots"], j!(["slot-0-2"]));
        assert!(shown.get("inFlightSlots").is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn status_of_an_export() {
        let dir = fixture::temp("status-export");
        assert!(inspect(&dir, None).is_err());
        put(dir.join(EXPORT_MARK), &j!({"runId": "r"}));
        let s = inspect(&dir, Some("r")).unwrap();
        assert_eq!((s.state, s.phase), ("in_progress_rsi", Some("finalizing")));
        let report = j!({"runId": "r", "snapshotId": "a", "stopReason": "no_winner",
            "rows": [{"outcome": "commit", "holdouts": [{"name": "SECRET_HOLDOUT"}]}]});
        put(dir.join("report.json"), &report);
        let s = inspect(&dir, None).unwrap();
        assert_eq!((s.state, s.layout, s.committed), ("completed", "export", 1));
        assert!(!serde_json::to_string(&s).unwrap().contains("SECRET"));
        assert!(inspect(&dir, Some("other")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn status_of_an_export_is_that_of_its_committed_bundle() {
        let dir = fixture::temp("status-bundle");
        let bundle = |stop| export::Bundle {
            baseline: Default::default(),
            accepted_patch: vec![],
            changes: j!([]),
            report_md: String::new(),
            report_json: j!({"runId": "r", "snapshotId": "a", "stopReason": stop}),
        };
        export::publish(&dir, "r", &bundle("baseline_only")).unwrap();
        let old = [EXPORT_MARK, "report.json"].map(|n| (n, fs::read(dir.join(n)).unwrap()));
        export::publish(&dir, "r", &bundle("max_rounds")).unwrap();
        // interrupted before it refreshed the files next to the bundles
        for (name, data) in &old[usize::from(cfg!(not(unix)))..] {
            fs::write(dir.join(name), data).unwrap();
        }
        for other in [".atlas-harness", "private", "runs/other/private"] {
            fs::create_dir_all(dir.join(other)).unwrap();
        }
        let s = inspect(&dir, None).unwrap();
        assert_eq!((s.layout, s.state), ("export", "completed"));
        assert_eq!(s.stop_reason.as_deref(), Some("max_rounds"));
        assert_eq!(fs::read(dir.join("report.json")).unwrap(), old[1].1);

        put(dir.join(".bundles/2/report.json"), &j!({"runId": "other"}));
        assert!(inspect(&dir, None).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn status_of_a_state_root_that_is_its_own_export() {
        let (root, p) = v2("status-own-export");
        put(p.join("current.json"), &j!({"snapshotId": "a"}));
        put(p.join("budget.json"), &j!({"round": 3}));
        put(root.join(EXPORT_MARK), &j!({"runId": RUN}));
        // not of the run
        fs::create_dir_all(root.join("private")).unwrap();
        fs::create_dir_all(root.join(".atlas-harness")).unwrap();
        for run in [None, Some(RUN)] {
            let s = inspect(&root, run).unwrap();
            assert_eq!((s.layout, s.state), ("v2", "in_progress_rsi"));
            assert_eq!((s.run_id.as_deref(), s.round), (Some(RUN), Some(3)));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn status_of_a_v1_run_is_not_told_by_a_newer_one() {
        let repo = fixture::temp("status-v1-older");
        let state = repo.join(".atlas-harness");
        for run in ["100", "200"] {
            fs::create_dir_all(state.join("runs").join(run)).unwrap();
        }
        let latest = state.join("runs/latest-rsi");
        fs::write(&latest, "atlas-harness/200").unwrap();
        let of = |run| inspect(&repo, run).unwrap().state;
        assert_eq!(of(Some("200")), "in_progress_rsi");
        // it ended while its baseline was measured
        assert_eq!(of(Some("100")), "in_progress_s0");
        fs::write(state.join("runs/100/base.head"), "0").unwrap();
        assert_eq!(of(Some("100")), "in_progress_rsi");

        fs::write(&latest, "bogus/200").unwrap();
        assert_eq!(of(Some("200")), "in_progress_s0");
        fs::write(&latest, "200\n").unwrap();
        assert_eq!(of(None), "in_progress_rsi");
        assert!(inspect(&repo, Some("bogus/100")).is_err());
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn status_of_v1_runs() {
        let repo = fixture::temp("status-v1");
        // folders of the repository's own
        fs::create_dir_all(repo.join("private")).unwrap();
        fs::create_dir_all(repo.join("runs")).unwrap();
        let state = repo.join(".atlas-harness");
        let legacy = j!({"run": "atlas-harness/1765480000", "outcome": "commit"});
        log(state.join("log.jsonl"), std::slice::from_ref(&legacy));
        let s = inspect(&repo, None).unwrap();
        assert_eq!((s.layout, s.state), ("v1", "in_progress_legacy"));

        // the folder is there before the baseline is measured, and latest-rsi after
        let dir = state.join("runs/1765480001");
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(inspect(&repo, None).unwrap().state, "in_progress_s0");
        fs::write(state.join("runs/latest-rsi"), "atlas-harness/1765480001").unwrap();
        let s = inspect(&repo, None).unwrap();
        assert_eq!(s.state, "in_progress_rsi");
        assert_eq!(s.run_id.as_deref(), Some("atlas-harness/1765480001"));

        let batch = j!({"round": 2, "tournament": false, "assigned": [{}, {}, {}],
            "passed": [{"beam": 1, "holdouts": [{"name": "SECRET_HOLDOUT"}]}],
            "winner_beam": 1, "finalized": [0], "pending_stack": {"beam": 2}});
        put(dir.join("beam/batch.json"), &batch);
        // .atlas-harness itself, and the run by its number
        let s = inspect(&state, Some("1765480001")).unwrap();
        assert_eq!(s, inspect(&repo, None).unwrap());
        assert_eq!(s.round, Some(2));
        let shown = serde_json::to_value(&s).unwrap();
        assert_eq!(
            shown["batch"],
            j!({"round": 2, "tournament": false, "assignedCount": 3, "passedCount": 1,
                "winnerBeam": 1, "finalized": [0], "pendingStackCount": 1})
        );
        assert!(!shown.to_string().contains("SECRET"));

        let row = |outcome| j!({"run": "atlas-harness/1765480001", "round": 2, "outcome": outcome});
        let mut rows = vec![legacy, row("fail"), row("commit"), row("verify")];
        rows[3]["reproduced"] = j!(true);
        log(state.join("log.jsonl"), &rows);
        // resumed after the verification: the batch runs and has logged nothing yet
        let s = inspect(&repo, None).unwrap();
        assert_eq!((s.state, s.phase), ("in_progress_rsi", Some("optimize")));
        assert_eq!(s.final_verify_passed, None);
        fs::remove_file(dir.join("beam/batch.json")).unwrap();
        let s = inspect(&repo, None).unwrap();
        assert_eq!((s.state, s.committed, s.rejected), ("completed", 1, 1));
        assert_eq!(s.final_verify_passed, Some(true));
        // resumed with more rounds
        rows.push(row("fail"));
        log(state.join("log.jsonl"), &rows);
        assert_eq!(inspect(&repo, None).unwrap().state, "in_progress_rsi");
        let s = inspect(&repo, Some("atlas-harness/1765480000")).unwrap();
        assert_eq!(s.state, "in_progress_legacy");
        assert!(inspect(&repo, Some("1")).is_err());
        fs::remove_dir_all(repo).unwrap();
    }
}
