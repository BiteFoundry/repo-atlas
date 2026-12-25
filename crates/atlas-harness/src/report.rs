//! `atlas-harness report`: one run of `.atlas-harness/log.jsonl` as a Markdown summary and a table
//! with a row for each candidate (per round and function hash for RSI).

use crate::patch::PatchStats;
use crate::workspace::retry::format_patch_stats;
use anyhow::Context as _;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// The entries of a log, one of each line that is JSON.
pub fn rows(text: &str) -> Vec<Value> {
    (text.lines().filter_map(|l| serde_json::from_str(l).ok())).collect()
}

/// The `run` of the last entry that has one: the run that `--resume` continues.
pub fn last_run(rows: &[Value]) -> Option<&str> {
    rows.iter().rev().find_map(|r| r["run"].as_str())
}

/// The report of `run`, or of the last run, in the log at `path` (or in the repository at `path`).
pub fn report(path: &Path, run: Option<&str>) -> anyhow::Result<String> {
    let file = if path.is_dir() {
        path.join(".atlas-harness").join("log.jsonl")
    } else {
        path.to_owned()
    };
    render(&crate::read(&file)?, run).with_context(|| file.display().to_string())
}

/// A table cell: a `|` in it would end the cell.
fn cell(s: &str) -> String {
    s.replace('|', "\\|")
}

fn workloads(row: &Value) -> impl Iterator<Item = &Value> {
    row["workloads"].as_array().into_iter().flatten()
}

/// The measurements of a row with their roles, training first.
fn by_role(row: &Value) -> impl Iterator<Item = (&'static str, &Value)> {
    let holdouts = row["holdouts"].as_array().into_iter().flatten();
    let train = workloads(row).map(|w| ("train", w));
    train.chain(holdouts.map(|w| ("holdout", w)))
}

/// The best training measurement of a row.
fn best(row: &Value, key: &str) -> Option<f64> {
    workloads(row)
        .filter_map(|w| w[key].as_f64())
        .reduce(f64::max)
}

fn pct(value: Option<f64>) -> String {
    value.map_or("-".into(), |p| format!("{p:+.2}%"))
}

/// The bounds that rows since v0.9.0 log beside a gain: `minSpeedupPct` for `speedupPct`.
fn bounds(w: &Value, key: &str) -> Option<(f64, f64)> {
    let (first, rest) = key.split_at(1);
    let bound = |side| w[format!("{side}{}{rest}", first.to_uppercase())].as_f64();
    bound("min").zip(bound("max"))
}

/// A measured gain, with its range over the pairs where the row has one.
pub(crate) fn pct_range(w: &Value, key: &str) -> Option<String> {
    let mut text = pct(Some(w[key].as_f64()?));
    if let Some((min, max)) = bounds(w, key) {
        let _ = write!(text, " ({min:+.2}..{max:+.2}%)");
    }
    Some(text)
}

const MEASURED: &str = "workload | role | metric (req) | speedup | wall | pTime | rssRed | pRss |";
const MEASURED_RULE: &str = "---|---|---|---:|---:|---:|---:|---:|";

/// The cells of the `MEASURED` columns.
fn measured_cells(role: &str, w: &Value) -> String {
    let gain = |k: &str| pct_range(w, k).unwrap_or("-".into());
    let prob = |k: &str| w[k].as_f64().map_or("-".into(), |p| p.to_string());
    let mut metric = w["timeMetric"].as_str().unwrap_or("-").to_owned();
    if let Some(req) = w["requestedTimeMetric"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != metric)
    {
        let _ = write!(metric, " ({req})");
    }
    format!(
        "{} | {role} | {metric} | {} | {} | {} | {} | {} |",
        cell(w["name"].as_str().unwrap_or("-")),
        gain("speedupPct"),
        gain("wallSpeedupPct"),
        prob("pTime"),
        gain("rssReductionPct"),
        prob("pRss")
    )
}

const FELL_BACK: &str = " (requested instructions — fell back to wall)";

/// The actual and the requested metric of a measurement of a candidate.
fn metrics(w: &Value) -> (&Value, &Value) {
    (&w["timeMetric"], &w["requestedTimeMetric"])
}

/// The metric that all measurements share, or "mixed", and whether one of them fell back from
/// instructions to wall. Each has the actual and the requested metric.
fn time_metric<'a>(
    measured: impl Iterator<Item = (&'a Value, &'a Value)>,
) -> Option<(&'a str, bool)> {
    let (mut shared, mut fell_back) = (None, false);
    for (actual, requested) in measured {
        let Some(actual) = actual.as_str() else {
            continue;
        };
        fell_back |= actual == "wall" && requested == "instructions";
        if *shared.get_or_insert(actual) != actual {
            shared = Some("mixed");
        }
    }
    Some((shared?, fell_back))
}

fn workload_table<'a>(
    out: &mut String,
    rows: impl Iterator<Item = &'a Value>,
    beam: bool,
) -> std::fmt::Result {
    let (column, divider) = if beam { (" beam |", "---:|") } else { ("", "") };
    writeln!(
        out,
        "\n| round |{column} candidate | {MEASURED}\n|---:|{divider}---|{MEASURED_RULE}"
    )?;
    for row in rows {
        for (role, w) in by_role(row) {
            write!(out, "| {} ", row["round"])?;
            if beam {
                write!(out, "| {} ", row["beam"])?;
            }
            writeln!(
                out,
                "| {} | {}",
                cell(row["candidate"].as_str().unwrap_or("-")),
                measured_cells(role, w)
            )?;
        }
    }
    Ok(())
}

/// One line for each round of a run that logs the range of its pairs.
fn round_summary(out: &mut String, candidates: &[(&str, Vec<&Value>)]) -> std::fmt::Result {
    let mut rounds: BTreeMap<u64, Vec<&[&Value]>> = BTreeMap::new();
    for (_, attempts) in candidates {
        if let Some(round) = attempts[0]["round"].as_u64() {
            rounds.entry(round).or_default().push(attempts);
        }
    }
    out.push_str(
        "\n## Round summary\n\n\
        | round | candidates | committed | failed | pruned | best committed speedup | seconds |\n\
        |---:|---:|---:|---:|---:|---:|---:|\n",
    );
    for (round, arms) in rounds {
        let last = || arms.iter().map(|attempts| attempts[attempts.len() - 1]);
        let count = |outcome| last().filter(|r| r["outcome"] == outcome).count();
        let (committed, pruned) = (count("commit"), count("pruned"));
        let commits = last().filter(|r| r["outcome"] == "commit");
        let speedup = commits.filter_map(|r| best(r, "speedupPct"));
        let seconds: f64 = (arms.iter().flat_map(|a| a.iter()))
            .filter_map(|r| r["seconds"].as_f64())
            .sum();
        writeln!(
            out,
            "| {round} | {} | {committed} | {} | {pruned} | {} | {seconds:.1} |",
            arms.len(),
            arms.len() - committed - pruned,
            pct(speedup.reduce(f64::max))
        )?;
    }
    Ok(())
}

fn render(text: &str, run: Option<&str>) -> anyhow::Result<String> {
    let mut rows = rows(text);
    // a log from before entries had "run" is one run
    let run = run.or(last_run(&rows)).map(str::to_owned);
    if let Some(run) = &run {
        rows.retain(|r| r["run"] == run.as_str());
    }
    let run = run.as_deref().unwrap_or("-");
    anyhow::ensure!(!rows.is_empty(), "the log has no entry of run {run}");

    let (verifies, rows): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|r| r["outcome"] == "verify");
    let first = rows.first().or(verifies.last()).unwrap();
    let rsi = rows.iter().any(|r| r.get("round").is_some());
    let beam = rsi && rows.iter().any(|r| r["beam"].is_number());
    let mut pruned = 0;
    // a candidate's attempts in the order they ran, the candidates in the order they first ran
    let mut candidates: Vec<(&str, Vec<&Value>)> = Vec::new();
    for row in &rows {
        let id = row["candidate"].as_str().unwrap_or_default();
        match candidates.iter_mut().find(|(c, attempts)| {
            *c == id
                && (!rsi
                    || (attempts[0]["round"] == row["round"]
                        && attempts[0]["beam"] == row["beam"]
                        && attempts[0]["fnHash"] == row["fnHash"]))
        }) {
            Some((_, attempts)) => attempts.push(row),
            None => candidates.push((id, vec![row])),
        }
    }
    let (mut committed, mut failed, mut total) = (0, [0; 4], 0.0);
    let mut heading = format!(
        "# atlas-harness run {run}\n\n- mode: {}\n",
        first["mode"].as_str().unwrap_or("-")
    );
    let mut table = if rsi {
        let rounds = rows
            .iter()
            .filter_map(|r| r["round"].as_u64())
            .collect::<std::collections::HashSet<_>>();
        writeln!(
            heading,
            "- objective: {}\n- rounds: {}",
            first["objective"].as_str().unwrap_or("-"),
            rounds.len()
        )?;
        let (column, divider) = if beam { (" beam |", "---:|") } else { ("", "") };
        format!(
            "| round |{column} candidate | kind | attempts | outcome | result | speedup | rssReduction | diffStat | seconds |\n\
                      |---:|{divider}---|---|---:|---|---|---:|---:|---|---:|\n",
        )
    } else {
        String::from(
            "| candidate | kind | attempts | outcome | result | speedup | rss | violations | seconds |\n\
                      |---|---|---:|---|---|---:|---:|---:|---:|\n",
        )
    };
    let measured = || rows.iter().chain(verifies.last()).flat_map(workloads);
    if let Some((label, fell_back)) = time_metric(measured().map(metrics)) {
        // of a mixed log it says no more, as before v0.9.0
        let note = if fell_back && label == "wall" {
            FELL_BACK
        } else {
            ""
        };
        writeln!(heading, "- timeMetric: {label}{note}")?;
    }
    let unit = if beam { "arm-seconds" } else { "seconds" };
    if rsi && rows.iter().any(|r| r["stageSeconds"].is_object()) {
        write!(heading, "- stageSeconds ({unit}):")?;
        for key in [
            "agent",
            "stage0",
            "stage1",
            "stage2Build",
            "stage2Oracle",
            "stage2Bench",
            "stage3",
        ] {
            let elapsed: f64 = rows
                .iter()
                .filter_map(|r| r["stageSeconds"][key].as_f64())
                .sum();
            write!(heading, " {key} {elapsed:.2}")?;
        }
        heading.push('\n');
    }
    for (id, attempts) in &candidates {
        let last = attempts[attempts.len() - 1];
        let result = if last["outcome"] == "commit" {
            committed += 1;
            let sha = last["commit"].as_str().unwrap_or_default();
            sha.chars().take(7).collect()
        } else if last["outcome"] == "pruned" {
            pruned += 1;
            last["reason"].as_str().unwrap_or_default().to_owned()
        } else {
            let stage = last["stage"].as_u64().unwrap_or(0);
            failed[(stage as usize).min(3)] += 1;
            let reason = last["reason"].as_str().unwrap_or_default();
            let line: String =
                (reason.lines().next().unwrap_or_default().chars().take(60)).collect();
            format!("stage {stage}: {line}")
        };
        let gain = |key: &str| {
            pct(if rsi {
                best(last, key)
            } else {
                last["bench"][key].as_f64()
            })
        };
        let (rss, changes) = if rsi {
            write!(table, "| {} ", last["round"])?;
            if beam {
                write!(table, "| {} ", last["beam"])?;
            }
            (
                gain("rssReductionPct"),
                cell(last["diffStat"].as_str().unwrap_or("-").trim()),
            )
        } else {
            (
                gain("rssPct"),
                last["violations"]
                    .as_array()
                    .map_or("-".into(), |v| v.len().to_string()),
            )
        };
        let seconds: f64 = attempts.iter().filter_map(|r| r["seconds"].as_f64()).sum();
        total += seconds;
        writeln!(
            table,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {seconds:.1} |",
            cell(id),
            last["kind"].as_str().unwrap_or_default(),
            attempts.len(),
            last["outcome"].as_str().unwrap_or_default(),
            cell(&result),
            gain("speedupPct"),
            rss,
            changes,
        )?;
    }
    let ranged = |row: &Value| {
        by_role(row).any(|(_, w)| {
            let keys = ["speedupPct", "wallSpeedupPct", "rssReductionPct"];
            keys.iter().any(|key| bounds(w, key).is_some())
        })
    };
    if rsi && rows.iter().chain(verifies.last()).any(ranged) {
        round_summary(&mut table, &candidates)?;
    }
    // An attempt that failed before it was measured does not hide what an earlier one measured. A
    // log without ranges reads as before.
    let finals = candidates.iter().map(|(_, attempts)| {
        let last = attempts[attempts.len() - 1];
        let mut earlier = attempts.iter().rev().filter(|r| ranged(r));
        match by_role(last).next() {
            Some(_) => last,
            None => earlier.next().copied().unwrap_or(last),
        }
    });
    if finals
        .clone()
        .flat_map(workloads)
        .any(|w| w["name"].is_string())
    {
        table.push_str("\n## Workload details\n");
        workload_table(&mut table, finals, beam)?;
    }
    if let Some(v) = verifies.last() {
        writeln!(
            table,
            "\n## Final verification\n\n`{}..{}`\n\n- reproduced: {}\n- failureKind: {}",
            v["fromCommit"].as_str().unwrap_or("-"),
            v["toCommit"].as_str().unwrap_or("-"),
            v["reproduced"],
            v["failureKind"].as_str().unwrap_or("-")
        )?;
        if let Some(reason) = v["reason"].as_str().filter(|s| !s.is_empty()) {
            writeln!(table, "- reason: {reason}")?;
        }
        workload_table(&mut table, std::iter::once(v), false)?;
    }
    let [s0, s1, s2, s3] = failed;
    let extra = if pruned > 0 {
        format!(", {pruned} pruned")
    } else {
        String::new()
    };
    Ok(format!(
        "{heading}- candidates: {} ({committed} committed, {} failed{extra})\n\
         - failed at stage 0: {s0}, stage 1: {s1}, stage 2: {s2}, stage 3: {s3}\n\
         - {unit}: {total:.1}\n\n{table}",
        candidates.len(),
        candidates.len() - committed - pruned,
    ))
}

pub fn latest(state: &Path, run: Option<&str>) -> anyhow::Result<std::path::PathBuf> {
    let mut dirs = Vec::new();
    for e in std::fs::read_dir(state.join("runs"))? {
        let e = e?;
        if e.file_type()?.is_dir() && run.is_none_or(|id| e.file_name() == id) {
            dirs.push(e.path());
        }
    }
    dirs.into_iter().max().context("no matching run")
}

/// A value as text, `-` when there is none.
fn plain(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        Value::Array(all) if all.is_empty() => "none".into(),
        Value::Array(all) => all.iter().map(plain).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

/// A reason on one line, cut at 200 characters. report.json has all of it.
fn short(v: &Value) -> String {
    let words: Vec<_> = v.as_str().unwrap_or("-").split_whitespace().collect();
    let line = words.join(" ");
    match line.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

fn baseline_line(summary: &Value) -> String {
    let tests = &summary["tests"];
    let mut line = format!("- baselineSummary: tests {}", plain(&tests["outcome"]));
    if tests["pass"].is_number() {
        let _ = write!(line, " ({} pass, {} fail)", tests["pass"], tests["fail"]);
    }
    if let Some(phases) = summary["durationsMs"].as_object() {
        let ms: f64 = phases.values().filter_map(Value::as_f64).sum();
        let _ = write!(line, " · {:.1} s", ms / 1000.0);
    }
    for w in workloads(summary) {
        let _ = write!(line, " · {} ({})", plain(&w["name"]), plain(&w["metric"]));
    }
    line
}

/// What the agents used, of `agentUsage` in report.json: the cost when one was told, per win when
/// there was one, and the tokens.
pub(crate) fn usage_line(usage: &Value) -> String {
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    let mut parts = Vec::new();
    if let Some(cost) = usage["costUsd"].as_f64() {
        let per_win = usage["costPerWinUsd"].as_f64();
        let per_win = per_win.map(|c| format!(" (${c:.4}/win)"));
        parts.push(format!("${cost:.4}{}", per_win.unwrap_or_default()));
    }
    parts.push(format!("in {}", n("inputTokens")));
    parts.push(format!("out {}", n("outputTokens")));
    parts.push(format!("cacheRead {}", n("cacheReadTokens")));
    if n("cacheWriteTokens") > 0 {
        parts.push(format!("cacheWrite {}", n("cacheWriteTokens")));
    }
    parts.push(format!("calls {}", n("agentCalls")));
    parts.join(" · ")
}

pub fn markdown(data: &Value) -> String {
    let text = |key: &str| data[key].as_str().unwrap_or_default();
    let final_check = &data["finalVerify"];
    let result = match final_check["passed"].as_bool() {
        Some(true) => "passed".into(),
        Some(false) if final_check["reason"].is_string() => {
            format!("failed ({})", short(&final_check["reason"]))
        }
        Some(false) => "failed".into(),
        None if final_check["skipped"] == true => {
            format!("skipped ({})", short(&final_check["reason"]))
        }
        None => "disabled".into(),
    };
    let mut md = format!(
        "# RSI {}\n\nSnapshot `{}` · {} · sandbox {}\n\nFinal verification {result}\n\n",
        text("runId"),
        text("snapshotId"),
        text("stopReason"),
        text("sandbox"),
    );
    if data["originalClientDrifted"] == true {
        md.push_str("**originalClientDrifted**\n\n");
    }
    // the baseline has an outcome too, but no candidate
    let rows = || {
        let all = data["rows"].as_array().into_iter().flatten();
        all.filter(|r| r["outcome"].is_string())
    };
    let measured = rows().chain([final_check]).flat_map(by_role);
    // a run without candidates has only what S0 measured
    let baseline = workloads(&data["baselineSummary"]);
    let baseline = baseline.map(|w| (&w["metric"], &w["requestedMetric"]));
    if let Some((label, fell_back)) = time_metric(measured.map(|(_, w)| metrics(w)).chain(baseline))
    {
        let note = if fell_back { FELL_BACK } else { "" };
        let _ = writeln!(md, "- timeMetric: {label}{note}");
    }
    if data["baselineSummary"].is_object() {
        md.push_str(&baseline_line(&data["baselineSummary"]));
        md.push('\n');
    }
    if data["memory"].is_object() {
        let fields = [
            "enabled",
            "retryMemory",
            "loadedEntries",
            "writtenEntries",
            "demotedCandidates",
        ]
        .map(|key| format!("{key} {}", plain(&data["memory"][key])));
        let _ = writeln!(md, "- memory: {}", fields.join(" · "));
    }
    if data["agentUsage"].is_object() {
        let _ = writeln!(md, "- agentUsage: {}", usage_line(&data["agentUsage"]));
    }
    let lead = |row: &Value| {
        let id = crate::ledger::candidate_id(row).unwrap_or("-");
        let (round, attempt) = (plain(&row["round"]), plain(&row["attempt"]));
        format!("| {round} | {attempt} | {} |", cell(id))
    };
    if rows().next().is_some() {
        md.push_str(
            "\n| round | attempt | candidate | outcome | snapshot | speedup | rssReduction | diffStat | seconds | reason |\n\
            |---:|---:|---|---|---|---:|---:|---|---:|---|\n",
        );
    }
    for row in rows() {
        let stats = serde_json::from_value::<PatchStats>(row["stats"].clone());
        let seconds = row["elapsedSeconds"].as_f64();
        let _ = writeln!(
            md,
            "{} {} | {} | {} | {} | {} | {} | {} |",
            lead(row),
            plain(&row["outcome"]),
            plain(&row["snapshotId"]),
            pct(best(row, "speedupPct")),
            pct(best(row, "rssReductionPct")),
            stats.map_or("-".into(), |s| format_patch_stats(&s)),
            seconds.map_or("-".into(), |s| format!("{s:.1}")),
            cell(&short(&row["reason"]))
        );
    }
    if rows().flat_map(by_role).next().is_some() {
        let _ = writeln!(
            md,
            "\n## Workload details\n\n| round | attempt | candidate | {MEASURED}\n|---:|---:|---|{MEASURED_RULE}"
        );
    }
    for row in rows() {
        for (role, w) in by_role(row) {
            let _ = writeln!(md, "{} {}", lead(row), measured_cells(role, w));
        }
    }
    if by_role(final_check).next().is_some() {
        let _ = writeln!(
            md,
            "\n## Final verification\n\n| {MEASURED}\n|{MEASURED_RULE}"
        );
    }
    for (role, w) in by_role(final_check) {
        let _ = writeln!(md, "| {}", measured_cells(role, w));
    }
    md
}

pub fn show(path: &Path, run: Option<&str>, format: crate::ReportFormat) -> anyhow::Result<()> {
    let mut file = path.to_owned();
    if path.is_dir() {
        file = path.join(".atlas-harness/log.jsonl");
        if !file.is_file() {
            file = path.join("export/report.json");
            if !file.is_file() {
                file = path.join("report.json");
            }
            if path.join("runs").is_dir() {
                let dir = latest(path, run)?.join("private");
                file = dir.join("report.json");
                if !file.exists() {
                    file = dir.join("log.jsonl");
                }
            }
        }
    }
    let text = crate::read(&file)?;
    if file.extension().is_some_and(|e| e == "json") {
        let data: Value = serde_json::from_str(&text)?;
        anyhow::ensure!(run.is_none_or(|r| data["runId"] == r), "no matching run");
        match format {
            crate::ReportFormat::Json => println!("{text}"),
            crate::ReportFormat::Md => print!("{}", markdown(&data)),
        }
    } else if matches!(format, crate::ReportFormat::Md) {
        let entries = rows(&text);
        if entries.first().is_some_and(|r| r["outcome"] == "baseline") {
            let id = last_run(&entries).context("missing run")?;
            anyhow::ensure!(run.is_none_or(|r| r == id), "no matching run");
            let snapshot = entries
                .iter()
                .rev()
                .find(|r| matches!(r["outcome"].as_str(), Some("baseline" | "commit")))
                .unwrap();
            print!(
                "{}",
                markdown(
                    &serde_json::json!({"runId":id,"snapshotId":snapshot["snapshotId"],"rows":entries})
                )
            );
        } else {
            print!("{}", report(&file, run)?);
        }
    } else {
        let mut rows = rows(&text);
        if let Some(id) = run.or_else(|| last_run(&rows)).map(str::to_owned) {
            rows.retain(|r| r["run"] == id);
        }
        anyhow::ensure!(!rows.is_empty(), "no matching run");
        println!("{}", serde_json::to_string_pretty(&rows)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LOG: &str = r#"{"run":"atlas-harness/1","candidate":"old","kind":"hub","mode":"struct","attempt":1,"outcome":"commit","commit":"0123456789abcdef","violations":[],"seconds":1.0}

{"run":"atlas-harness/2","candidate":"a::slow","kind":"profile","mode":"perf","attempt":1,"outcome":"fail","stage":2,"reason":"only 1% faster\nmore","bench":{"speedupPct":1.0,"rssPct":null},"seconds":2.0}
{"run":"atlas-harness/2","candidate":"a::slow","kind":"profile","mode":"perf","attempt":2,"outcome":"commit","commit":"abcdef0123456789","bench":{"speedupPct":12.345,"rssPct":-3.5},"violations":[{"from":"a","to":"b"}],"seconds":3.5}
{"run":"atlas-harness/2","candidate":"op|x","kind":"loop_hot_op","mode":"perf","attempt":1,"outcome":"fail","stage":0,"reason":"nothing | changed","seconds":0.25}
{"run":"atlas-harness/2","candidate":"b","kind":"nested_loop","mode":"perf","attempt":1,"outcome":"fail","stage":3,"reason":"a call was lost","bench":{"speedupPct":8.0,"rssPct":null},"seconds":1.0}
not json
"#;

    #[test]
    fn details_and_latest_verify_are_separate_from_candidate_totals() {
        let log = r#"{"run":"r","round":1,"candidate":"f","beam":0,"outcome":"fail","workloads":[{"name":"earlier"}]}
{"run":"r","round":1,"candidate":"f","beam":0,"outcome":"commit","seconds":2,"workloads":[{"name":"public","timeMetric":"wall","requestedTimeMetric":"instructions","speedupPct":5,"wallSpeedupPct":5,"pTime":0.03125}],"holdouts":[{"name":"private","timeMetric":"wall"}]}
{"run":"r","round":0,"outcome":"verify","toCommit":"obsolete"}
{"run":"r","round":0,"candidate":"final_verify","outcome":"verify","seconds":99,"stageSeconds":{"agent":99},"fromCommit":"abc","toCommit":"def","reproduced":false,"failureKind":"holdout","reason":"holdout check failed","workloads":[{"name":"check","timeMetric":"wall"}],"holdouts":[{"name":"unseen","rssReductionPct":-4,"pRss":0.1}]}"#;
        let text = render(log, None).unwrap();
        for part in [
            "- rounds: 1",
            "1 (1 committed, 0 failed)",
            "arm-seconds: 2.0",
            "- timeMetric: wall (requested instructions — fell back to wall)",
            "## Workload details",
            "| 1 | 0 | f | public | train | wall (instructions) | +5.00% | +5.00% | 0.03125 |",
            "private | holdout",
            "## Final verification",
            "abc..def",
            "reproduced: false",
            "failureKind: holdout",
            "reason: holdout check failed",
            "check | train",
            "unseen | holdout",
            "-4.00% | 0.1",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        for excluded in ["obsolete", "earlier", "stageSeconds"] {
            assert!(!text.contains(excluded));
        }
        let only_verify = render(log.lines().last().unwrap(), None).unwrap();
        assert!(only_verify.contains("- timeMetric: wall\n"));
        assert!(only_verify.contains("- candidates: 0"));
        let mixed = log.replace(r#""name":"earlier""#, r#""timeMetric":"instructions""#);
        assert!(
            render(&mixed, None)
                .unwrap()
                .contains("- timeMetric: mixed")
        );
    }

    #[test]
    fn the_last_run_is_reported_with_its_bench_columns_and_failure_stages() {
        let want = "# atlas-harness run atlas-harness/2\n\n\
            - mode: perf\n\
            - candidates: 3 (1 committed, 2 failed)\n\
            - failed at stage 0: 1, stage 1: 0, stage 2: 0, stage 3: 1\n\
            - seconds: 6.8\n\n\
            | candidate | kind | attempts | outcome | result | speedup | rss | violations | seconds |\n\
            |---|---|---:|---|---|---:|---:|---:|---:|\n\
            | a::slow | profile | 2 | commit | abcdef0 | +12.35% | -3.50% | 1 | 5.5 |\n\
            | op\\|x | loop_hot_op | 1 | fail | stage 0: nothing \\| changed | - | - | - | 0.2 |\n\
            | b | nested_loop | 1 | fail | stage 3: a call was lost | +8.00% | - | - | 1.0 |\n";
        assert_eq!(render(LOG, None).unwrap(), want);
    }

    #[test]
    fn run_picks_an_earlier_run_and_an_unknown_one_is_an_error() {
        let old = render(LOG, Some("atlas-harness/1")).unwrap();
        assert!(old.starts_with("# atlas-harness run atlas-harness/1\n\n- mode: struct\n- candidates: 1 (1 committed, 0 failed)\n"), "{old}");
        assert!(
            old.ends_with("| old | hub | 1 | commit | 0123456 | - | - | 0 | 1.0 |\n"),
            "{old}"
        );
        let err = render(LOG, Some("atlas-harness/9")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the log has no entry of run atlas-harness/9"
        );
        assert!(render("", None).is_err());
    }

    #[test]
    fn rsi_groups_by_round_and_hash_and_reports_each_final_attempt() {
        let log = format!(
            "{LOG}{}",
            r#"{"run":"r","round":1,"candidate":"f","fnHash":"h1","kind":"profile","mode":"perf","objective":"pareto","outcome":"fail","stage":1,"seconds":1}
            {"run":"r","round":1,"candidate":"f","fnHash":"h1","kind":"profile","outcome":"commit","commit":"abc123456","seconds":2,"workloads":[{"speedupPct":3,"rssReductionPct":7},{"speedupPct":8,"rssReductionPct":-1}],"diffStat":" 1 file changed\n"}
            {"run":"r","round":2,"candidate":"f","fnHash":"h2","kind":"memory","outcome":"fail","stage":2,"reason":"slow | again\nmore","seconds":4,"workloads":[{"speedupPct":-3,"rssReductionPct":null}]}
            {"run":"r","round":2,"candidate":"f","fnHash":"h1","kind":"memory","outcome":"fail","stage":3,"reason":"graph","seconds":1}"#
        );
        assert_eq!(
            render(&log, None).unwrap(),
            "# atlas-harness run r\n\n\
            - mode: perf\n\
            - objective: pareto\n\
            - rounds: 2\n\
            - candidates: 3 (1 committed, 2 failed)\n\
            - failed at stage 0: 0, stage 1: 0, stage 2: 1, stage 3: 1\n\
            - seconds: 8.0\n\n\
            | round | candidate | kind | attempts | outcome | result | speedup | rssReduction | diffStat | seconds |\n\
            |---:|---|---|---:|---|---|---:|---:|---|---:|\n\
            | 1 | f | profile | 2 | commit | abc1234 | +8.00% | +7.00% | 1 file changed | 3.0 |\n\
            | 2 | f | memory | 1 | fail | stage 2: slow \\| again | -3.00% | - | - | 4.0 |\n\
            | 2 | f | memory | 1 | fail | stage 3: graph | - | - | - | 1.0 |\n"
        );
        assert_eq!(
            render(&log, Some("atlas-harness/2")).unwrap(),
            render(LOG, None).unwrap()
        );
    }

    #[test]
    fn a_log_without_run_fields_is_one_run() {
        let legacy = r#"{"candidate":"x","kind":"hub","mode":"struct","attempt":1,"outcome":"fail","stage":1,"reason":"test failed","seconds":1.0}
{"candidate":"y","kind":"hub","mode":"struct","attempt":1,"outcome":"commit","commit":"fedcba9876","violations":[],"seconds":2.0}
"#;
        let text = render(legacy, None).unwrap();
        assert!(text.starts_with("# atlas-harness run -\n\n- mode: struct\n- candidates: 2 (1 committed, 1 failed)\n- failed at stage 0: 0, stage 1: 1,"), "{text}");
        assert!(text.contains("| x | hub | 1 | fail | stage 1: test failed | - | - | - | 1.0 |\n| y | hub | 1 | commit | fedcba9 |"), "{text}");
    }

    #[test]
    fn separate_arms_and_sum_attempt_times_without_charging_prunes_to_stage_zero() {
        let log = r#"{"run":"r","round":1,"candidate":"a","fnHash":"h","beam":0,"outcome":"fail","stage":1,"stageSeconds":{"agent":2}}
            {"run":"r","round":1,"candidate":"a","fnHash":"h","beam":0,"outcome":"commit","stageSeconds":{"agent":1}}
            {"run":"r","round":1,"candidate":"a","fnHash":"h","beam":1,"outcome":"pruned","reason":"outscored","stageSeconds":{"stage2Bench":4}}"#;
        let text = render(log, None).unwrap();
        assert!(text.contains("2 (1 committed, 0 failed, 1 pruned)"));
        assert!(text.contains("failed at stage 0: 0"));
        assert!(text.contains("| 1 | 0 | a |  | 2 | commit"));
        assert!(text.contains("stageSeconds (arm-seconds): agent 3.00"));
        assert!(text.contains("stage2Bench 4.00"));
        let seq = render(
            r#"{"round":1,"outcome":"commit","stageSeconds":{"stage3":1}}"#,
            None,
        )
        .unwrap();
        assert!(seq.contains("stageSeconds (seconds)") && !seq.contains("pruned"));
    }

    /// Two rounds of a v1 log, whose measurements have `extra` fields.
    fn two_rounds(extra: &str) -> String {
        let log = r#"{"run":"r","round":1,"candidate":"f","outcome":"fail","stage":2,"reason":"slow","seconds":1,"workloads":[{"name":"w","timeMetric":"wall","speedupPct":1}]}
            {"run":"r","round":1,"candidate":"f","outcome":"commit","commit":"abc123456","seconds":2,"workloads":[{"name":"w","timeMetric":"wall","speedupPct":5,"wallSpeedupPct":5,"pTime":0.5,"rssReductionPct":2,"pRss":1EXTRA}]}
            {"run":"r","round":2,"candidate":"g","outcome":"fail","stage":2,"reason":"slow","seconds":4,"workloads":[{"name":"w","timeMetric":"wall","speedupPct":-3}]}"#;
        render(&log.replace("EXTRA", extra), None).unwrap()
    }

    const TWO_ROUNDS: &str = "# atlas-harness run r\n\n\
        - mode: -\n\
        - objective: -\n\
        - rounds: 2\n\
        - timeMetric: wall\n\
        - candidates: 2 (1 committed, 1 failed)\n\
        - failed at stage 0: 0, stage 1: 0, stage 2: 1, stage 3: 0\n\
        - seconds: 7.0\n\n\
        | round | candidate | kind | attempts | outcome | result | speedup | rssReduction | diffStat | seconds |\n\
        |---:|---|---|---:|---|---|---:|---:|---|---:|\n\
        | 1 | f |  | 2 | commit | abc1234 | +5.00% | +2.00% | - | 3.0 |\n\
        | 2 | g |  | 1 | fail | stage 2: slow | -3.00% | - | - | 4.0 |\n\
        \n## Workload details\n\n\
        | round | candidate | workload | role | metric (req) | speedup | wall | pTime | rssRed | pRss |\n\
        |---:|---|---|---|---|---:|---:|---:|---:|---:|\n\
        | 1 | f | w | train | wall | +5.00% | +5.00% | 0.5 | +2.00% | 1 |\n\
        | 2 | g | w | train | wall | -3.00% | - | - | - | - |\n";

    #[test]
    fn a_log_without_ranges_reads_as_before() {
        assert_eq!(two_rounds(""), TWO_ROUNDS);
        // one bound alone is no range
        assert_eq!(two_rounds(r#","minSpeedupPct":3.1"#), TWO_ROUNDS);
    }

    #[test]
    fn a_log_with_ranges_shows_them_and_sums_up_each_round() {
        let extra = r#","minSpeedupPct":3.1,"maxSpeedupPct":6.8,"minRssReductionPct":-1,"maxRssReductionPct":4"#;
        let summary = "\n## Round summary\n\n\
            | round | candidates | committed | failed | pruned | best committed speedup | seconds |\n\
            |---:|---:|---:|---:|---:|---:|---:|\n\
            | 1 | 1 | 1 | 0 | 0 | +5.00% | 3.0 |\n\
            | 2 | 1 | 0 | 1 | 0 | - | 4.0 |\n\
            \n## Workload details\n";
        let want = TWO_ROUNDS
            .replace("\n## Workload details\n", summary)
            .replace(
                "wall | +5.00% | +5.00% | 0.5 | +2.00% |",
                "wall | +5.00% (+3.10..+6.80%) | +5.00% | 0.5 | +2.00% (-1.00..+4.00%) |",
            );
        assert_eq!(two_rounds(extra), want);
    }

    const RANGE: &str = r#","minSpeedupPct":1,"maxSpeedupPct":4"#;

    #[test]
    fn a_failed_build_does_not_hide_the_ranges_measured_before_it() {
        let log = |range: &str| {
            r#"{"run":"r","round":1,"candidate":"f","outcome":"fail","stage":2,"reason":"slow","workloads":[{"name":"w","timeMetric":"wall","speedupPct":2RANGE}]}
            {"run":"r","round":1,"candidate":"f","outcome":"fail","stage":1,"reason":"build","workloads":null}"#
                .replace("RANGE", range)
        };
        let text = render(&log(RANGE), None).unwrap();
        for part in [
            "| 1 | f |  | 2 | fail | stage 1: build |",
            "\n## Round summary\n",
            "\n## Workload details\n",
            "| 1 | f | w | train | wall | +2.00% (+1.00..+4.00%) |",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let text = render(&log(""), None).unwrap();
        assert!(!text.contains("##"), "{text}");
    }

    #[test]
    fn ranges_of_the_final_verification_alone_sum_up_the_rounds() {
        let log = |range: &str| {
            r#"{"run":"r","round":1,"candidate":"f","outcome":"commit","commit":"abc","workloads":[{"name":"w","timeMetric":"wall","speedupPct":2}]}
            {"run":"r","round":0,"candidate":"final_verify","outcome":"verify","reproduced":true,"workloads":[{"name":"w","timeMetric":"wall","speedupPct":3RANGE}]}"#
                .replace("RANGE", range)
        };
        let text = render(&log(RANGE), None).unwrap();
        assert!(
            text.contains("\n## Round summary\n") && text.contains("+3.00% (+1.00..+4.00%)"),
            "{text}"
        );
        let text = render(&log(""), None).unwrap();
        assert!(!text.contains("Round summary"), "{text}");
    }

    #[test]
    fn v2_markdown_tells_of_a_fallback_that_only_the_baseline_shows() {
        let label = |workloads: Value, rows: Value| {
            let summary = json!({"workloads": workloads});
            let md = markdown(&json!({"runId":"r","baselineSummary":summary,"rows":rows}));
            let line = md.lines().find_map(|l| l.strip_prefix("- timeMetric: "));
            line.map(str::to_owned)
        };
        let s0 = |metric| json!({"name":"w","metric":metric,"requestedMetric":"instructions"});
        let row = |metric| {
            json!([{"outcome":"commit","workloads":
                [{"name":"w","timeMetric":metric,"requestedTimeMetric":"instructions"}]}])
        };
        let fell_back = |metric: &str| Some(format!("{metric}{FELL_BACK}"));
        // --baseline-only, --benchmark-only or no candidate
        assert_eq!(label(json!([s0("wall")]), json!([])), fell_back("wall"));
        assert_eq!(label(json!([s0("wall")]), row("wall")), fell_back("wall"));
        let both = json!([s0("instructions"), s0("wall")]);
        assert_eq!(label(both, json!([])), fell_back("mixed"));
        let counted = label(json!([s0("instructions")]), row("instructions"));
        assert_eq!(counted.as_deref(), Some("instructions"));
        // before v0.9.0 the summary did not have the requested metric
        let old = label(json!([{"name":"w","metric":"wall"}]), json!([]));
        assert_eq!(old.as_deref(), Some("wall"));
    }

    #[test]
    fn v2_markdown_has_a_table_of_candidates_and_of_every_measurement() {
        let bench = |name: &str| {
            json!({"name":name,"timeMetric":"wall","requestedTimeMetric":"instructions",
                "speedupPct":5.0,"minSpeedupPct":3.1,"maxSpeedupPct":6.8,"wallSpeedupPct":5.0,
                "pTime":0.03125,"rssReductionPct":-1.0,"pRss":1.0})
        };
        let data = json!({"runId":"r","snapshotId":"s1","stopReason":"max_rounds","sandbox":"none",
            "originalClientDrifted":true,
            "baselineSummary":{"durationsMs":{"index":1500,"build":2000},
                "tests":{"outcome":"completed","pass":3,"fail":1},
                "workloads":[{"name":"demo","metric":"wall"}]},
            "memory":{"enabled":true,"retryMemory":false,"loadedEntries":4,"writtenEntries":2,
                "demotedCandidates":["x","y"]},
            "finalVerify":{"passed":true,"workloads":[bench("demo")],"holdouts":[bench("sealed")]},
            "rows":[
                {"outcome":"baseline","snapshotId":"s0"},
                {"round":1,"attempt":1,"candidate":{"id":"a|b"},"outcome":"reject",
                    "reason":"no Runtime win\ndemo: slow | flat"},
                {"round":1,"attempt":2,"candidate":{"id":"a|b"},"outcome":"commit","snapshotId":"s1",
                    "stats":{"files":2,"added":7,"deleted":3},"elapsedSeconds":12.34,
                    "workloads":[bench("demo")],"holdouts":[bench("sealed")]}]});
        let cells =
            "wall (instructions) | +5.00% (+3.10..+6.80%) | +5.00% | 0.03125 | -1.00% | 1 |";
        let want = format!(
            "# RSI r\n\nSnapshot `s1` · max_rounds · sandbox none\n\nFinal verification passed\n\n\
            **originalClientDrifted**\n\n\
            - timeMetric: wall (requested instructions — fell back to wall)\n\
            - baselineSummary: tests completed (3 pass, 1 fail) · 3.5 s · demo (wall)\n\
            - memory: enabled true · retryMemory false · loadedEntries 4 · writtenEntries 2 · demotedCandidates x, y\n\n\
            | round | attempt | candidate | outcome | snapshot | speedup | rssReduction | diffStat | seconds | reason |\n\
            |---:|---:|---|---|---|---:|---:|---|---:|---|\n\
            | - | - | - | baseline | s0 | - | - | - | - | - |\n\
            | 1 | 1 | a\\|b | reject | - | - | - | - | - | no Runtime win demo: slow \\| flat |\n\
            | 1 | 2 | a\\|b | commit | s1 | +5.00% | -1.00% | 2 files +7 -3 | 12.3 | - |\n\n\
            ## Workload details\n\n\
            | round | attempt | candidate | workload | role | metric (req) | speedup | wall | pTime | rssRed | pRss |\n\
            |---:|---:|---|---|---|---|---:|---:|---:|---:|---:|\n\
            | 1 | 2 | a\\|b | demo | train | {cells}\n\
            | 1 | 2 | a\\|b | sealed | holdout | {cells}\n\n\
            ## Final verification\n\n\
            | workload | role | metric (req) | speedup | wall | pTime | rssRed | pRss |\n\
            |---|---|---|---:|---:|---:|---:|---:|\n\
            | demo | train | {cells}\n\
            | sealed | holdout | {cells}\n"
        );
        assert_eq!(markdown(&data), want);
    }

    #[test]
    fn v2_markdown_names_the_state_of_the_final_verification() {
        for (check, want) in [
            (json!({"passed":true}), "passed"),
            (json!({"passed":false}), "failed"),
            (
                json!({"passed":false,"reason":"build\nbroke"}),
                "failed (build broke)",
            ),
            (
                json!({"passed":null,"skipped":true,"reason":"no_winner"}),
                "skipped (no_winner)",
            ),
            (Value::Null, "disabled"),
        ] {
            let md = markdown(&json!({"runId":"r","finalVerify":check}));
            assert!(
                md.ends_with(&format!("\nFinal verification {want}\n\n")),
                "{md}"
            );
            for absent in ["memory", "baselineSummary", "timeMetric", "|"] {
                assert!(!md.contains(absent), "{absent}: {md}");
            }
        }
        let long = "é".repeat(201);
        assert_eq!(short(&json!(long)), format!("{}…", "é".repeat(200)));
    }

    #[test]
    fn v2_markdown_has_a_line_of_what_the_agents_used() {
        use crate::usage::AgentUsage;
        let line = |usage: &AgentUsage, wins| {
            let data = json!({"runId":"r","memory":{},"agentUsage":usage.to_report_json(wins)});
            let md = markdown(&data);
            let (before, after) = md.split_once("- agentUsage: ").unwrap();
            // right after the memory
            assert!(before.ends_with(" · demotedCandidates -\n"), "{md}");
            after.to_owned()
        };
        let mut claude = AgentUsage {
            cost_usd: Some(0.5),
            input_tokens: 1200,
            output_tokens: 340,
            cache_read_tokens: 5000,
            cache_write_tokens: 60,
            agent_calls: 4,
            ..AgentUsage::default()
        };
        assert_eq!(
            line(&claude, 3),
            "$0.5000 ($0.1667/win) · in 1200 · out 340 · cacheRead 5000 · cacheWrite 60 · calls 4\n"
        );
        assert_eq!(
            line(&claude, 0),
            "$0.5000 · in 1200 · out 340 · cacheRead 5000 · cacheWrite 60 · calls 4\n"
        );
        // Codex tells tokens alone
        (claude.cost_usd, claude.cache_write_tokens) = (None, 0);
        assert_eq!(
            line(&claude, 3),
            "in 1200 · out 340 · cacheRead 5000 · calls 4\n"
        );
        // no agent told anything: report.json has no agentUsage, or a null one
        for none in [json!({"runId":"r"}), json!({"runId":"r","agentUsage":null})] {
            assert_eq!(markdown(&none), markdown(&json!({"runId":"r"})));
            assert!(!markdown(&none).contains("agentUsage"));
        }
    }
}
