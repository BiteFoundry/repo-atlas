//! `atlas-harness report`: one run of `.atlas-harness/log.jsonl` as a Markdown summary and a table
//! with a row for each candidate (per round and function hash for RSI).

use anyhow::Context as _;
use serde_json::Value;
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

fn render(text: &str, run: Option<&str>) -> anyhow::Result<String> {
    let mut rows = rows(text);
    // a log from before entries had "run" is one run
    let run = run.or(last_run(&rows)).map(str::to_owned);
    if let Some(run) = &run {
        rows.retain(|r| r["run"] == run.as_str());
    }
    let run = run.as_deref().unwrap_or("-");
    anyhow::ensure!(!rows.is_empty(), "the log has no entry of run {run}");

    let rsi = rows.iter().any(|r| r.get("round").is_some());
    // a candidate's attempts in the order they ran, the candidates in the order they first ran
    let mut candidates: Vec<(&str, Vec<&Value>)> = Vec::new();
    for row in &rows {
        let id = row["candidate"].as_str().unwrap_or_default();
        match candidates.iter_mut().find(|(c, attempts)| {
            *c == id
                && (!rsi
                    || (attempts[0]["round"] == row["round"]
                        && attempts[0]["fnHash"] == row["fnHash"]))
        }) {
            Some((_, attempts)) => attempts.push(row),
            None => candidates.push((id, vec![row])),
        }
    }
    let (mut committed, mut failed, mut total) = (0, [0; 4], 0.0);
    let mut heading = format!(
        "# atlas-harness run {run}\n\n- mode: {}\n",
        rows[0]["mode"].as_str().unwrap_or("-")
    );
    let mut table = if rsi {
        let rounds = rows
            .iter()
            .filter_map(|r| r["round"].as_u64())
            .collect::<std::collections::HashSet<_>>();
        writeln!(
            heading,
            "- objective: {}\n- rounds: {}",
            rows[0]["objective"].as_str().unwrap_or("-"),
            rounds.len()
        )?;
        String::from(
            "| round | candidate | kind | attempts | outcome | result | speedup | rssReduction | diffStat | seconds |\n\
                      |---:|---|---|---:|---|---|---:|---:|---|---:|\n",
        )
    } else {
        String::from(
            "| candidate | kind | attempts | outcome | result | speedup | rss | violations | seconds |\n\
                      |---|---|---:|---|---|---:|---:|---:|---:|\n",
        )
    };
    for (id, attempts) in &candidates {
        let last = attempts[attempts.len() - 1];
        let result = if last["outcome"] == "commit" {
            committed += 1;
            let sha = last["commit"].as_str().unwrap_or_default();
            sha.chars().take(7).collect()
        } else {
            let stage = last["stage"].as_u64().unwrap_or(0);
            failed[(stage as usize).min(3)] += 1;
            let reason = last["reason"].as_str().unwrap_or_default();
            let line: String =
                (reason.lines().next().unwrap_or_default().chars().take(60)).collect();
            format!("stage {stage}: {line}")
        };
        let pct = |key: &str| {
            let value = if rsi {
                last["workloads"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|w| w[key].as_f64())
                    .reduce(f64::max)
            } else {
                last["bench"][key].as_f64()
            };
            value.map_or("-".into(), |p| format!("{p:+.2}%"))
        };
        let (rss, changes) = if rsi {
            write!(table, "| {} ", last["round"])?;
            (
                pct("rssReductionPct"),
                cell(last["diffStat"].as_str().unwrap_or("-").trim()),
            )
        } else {
            (
                pct("rssPct"),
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
            pct("speedupPct"),
            rss,
            changes,
        )?;
    }
    let [s0, s1, s2, s3] = failed;
    Ok(format!(
        "{heading}- candidates: {} ({committed} committed, {} failed)\n\
         - failed at stage 0: {s0}, stage 1: {s1}, stage 2: {s2}, stage 3: {s3}\n\
         - seconds: {total:.1}\n\n{table}",
        candidates.len(),
        candidates.len() - committed,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = r#"{"run":"atlas-harness/1","candidate":"old","kind":"hub","mode":"struct","attempt":1,"outcome":"commit","commit":"0123456789abcdef","violations":[],"seconds":1.0}

{"run":"atlas-harness/2","candidate":"a::slow","kind":"profile","mode":"perf","attempt":1,"outcome":"fail","stage":2,"reason":"only 1% faster\nmore","bench":{"speedupPct":1.0,"rssPct":null},"seconds":2.0}
{"run":"atlas-harness/2","candidate":"a::slow","kind":"profile","mode":"perf","attempt":2,"outcome":"commit","commit":"abcdef0123456789","bench":{"speedupPct":12.345,"rssPct":-3.5},"violations":[{"from":"a","to":"b"}],"seconds":3.5}
{"run":"atlas-harness/2","candidate":"op|x","kind":"loop_hot_op","mode":"perf","attempt":1,"outcome":"fail","stage":0,"reason":"nothing | changed","seconds":0.25}
{"run":"atlas-harness/2","candidate":"b","kind":"nested_loop","mode":"perf","attempt":1,"outcome":"fail","stage":3,"reason":"a call was lost","bench":{"speedupPct":8.0,"rssPct":null},"seconds":1.0}
not json
"#;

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
}
