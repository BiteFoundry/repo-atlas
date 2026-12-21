//! RSI experiment history from the harness log, in append order.

use serde_json::Value;
use std::collections::HashSet;
use std::fmt::Write as _;

pub fn last_run_for_kind(rows: &[Value], rsi: bool) -> Option<&str> {
    rows.iter()
        .rev()
        .filter(|r| r.get("round").is_some() == rsi)
        .find_map(|r| r["run"].as_str())
}

fn terminal_failure(row: &Value, max_attempts: u32) -> bool {
    row["outcome"] == "fail"
        && (row["stage"] == 3 || row["attempt"].as_u64() >= Some(max_attempts.into()))
}

pub fn exhausted(rows: &[Value], run: &str, max_attempts: u32) -> HashSet<(String, String)> {
    rows.iter()
        .filter(|r| r["run"] == run && terminal_failure(r, max_attempts))
        .filter_map(|r| {
            let hash = r["fnHash"].as_str().filter(|h| !h.is_empty())?;
            Some((r["candidate"].as_str()?.into(), hash.into()))
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoundResume {
    pub start_round: u32,
    pub round_commits: usize,
    pub completed_in_round: HashSet<String>,
    pub interrupted: Option<(String, u32)>,
}

pub fn resume_round_state(rows: &[Value], run: &str, max_attempts: u32) -> RoundResume {
    let entries = rows
        .iter()
        .filter(|r| r["run"] == run && r.get("round").is_some());
    let start_round = entries
        .clone()
        .filter_map(|r| r["round"].as_u64())
        .max()
        .unwrap_or(1) as u32;
    let mut state = RoundResume {
        start_round,
        ..Default::default()
    };
    for row in entries.filter(|r| r["round"] == start_round) {
        state.interrupted = None;
        let Some(id) = row["candidate"].as_str() else {
            continue;
        };
        let committed = row["outcome"] == "commit";
        state.round_commits += usize::from(committed);
        if committed || terminal_failure(row, max_attempts) {
            state.completed_in_round.insert(id.into());
        } else if row["outcome"] == "fail"
            && !state.completed_in_round.contains(id)
            && let Some(attempt) = row["attempt"].as_u64()
        {
            state.interrupted = Some((id.into(), attempt as u32));
        }
    }
    state
}

pub fn prompt_section(rows: &[Value], run: &str, cand_id: &str, cand_file: &str) -> String {
    let mut out = String::new();
    // Newest first so the pack's byte limit drops older experiments first.
    for row in rows.iter().rev().filter(|r| r["run"] == run) {
        let id = row["candidate"].as_str().unwrap_or_default();
        let detail = match row["outcome"].as_str() {
            Some("fail") if id == cand_id || row["file"] == cand_file => {
                let reason = row["reason"].as_str().unwrap_or_default();
                format!(
                    "failed stage {}: {}",
                    row["stage"],
                    reason.lines().next().unwrap_or_default()
                )
            }
            Some("commit") => format!(
                "committed {}",
                row["diffStat"].as_str().unwrap_or_default().trim()
            ),
            _ => continue,
        };
        if out.is_empty() {
            out.push_str("## Previous experiments in this run\n\n");
        }
        write!(out, "- round {} {id}: {detail}", row["round"]).unwrap();
        for w in row["workloads"].as_array().into_iter().flatten() {
            write!(out, " {}", w["name"].as_str().unwrap_or_default()).unwrap();
            if let Some(p) = w["speedupPct"].as_f64() {
                write!(out, " speedup {p:+.2}%").unwrap();
            }
            if let Some(p) = w["rssReductionPct"].as_f64() {
                write!(out, " rssReduction {p:+.2}%").unwrap();
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::rows;

    #[test]
    fn resume_selects_the_latest_run_of_the_requested_kind() {
        let log = rows(
            r#"{"run":"legacy"}
            {"run":"old","round":1}
            {"run":"current","round":2}
            {"run":"perf"}
            {"round":1}"#,
        );
        assert_eq!(last_run_for_kind(&log, true), Some("current"));
        assert_eq!(last_run_for_kind(&log, false), Some("perf"));
        assert_eq!(last_run_for_kind(&log[..1], true), None);
    }

    const RUN: &str = r#"{"run":"r","round":1,"candidate":"old","outcome":"commit"}
        {"run":"r","round":2,"candidate":"won","fnHash":"h","outcome":"commit","attempt":3}
        {"run":"r","round":2,"candidate":"gate","fnHash":"a","outcome":"fail","stage":3,"attempt":1}
        {"run":"r","round":2,"candidate":"max","fnHash":"b","outcome":"fail","stage":1,"attempt":3}
        {"run":"r","round":2,"candidate":"retry","fnHash":"c","outcome":"fail","stage":2,"attempt":2}
        {"run":"other","round":3,"candidate":"else","fnHash":"d","outcome":"fail","stage":3}
        {"run":"r","candidate":"legacy","fnHash":"","outcome":"fail","stage":3}"#;

    #[test]
    fn terminal_failures_exhaust_only_the_logged_hash() {
        let blocked = exhausted(&rows(RUN), "r", 3);
        assert_eq!(
            blocked,
            HashSet::from([("gate".into(), "a".into()), ("max".into(), "b".into())])
        );
        assert!(!blocked.contains(&("gate".into(), "new".into())));
    }

    #[test]
    fn restores_only_the_latest_round_and_its_last_unfinished_attempt() {
        let mut log = rows(RUN);
        assert_eq!(resume_round_state(&log, "fresh", 3).start_round, 1);
        assert_eq!(
            resume_round_state(&log, "r", 3),
            RoundResume {
                start_round: 2,
                round_commits: 1,
                completed_in_round: HashSet::from(["won".into(), "gate".into(), "max".into()]),
                interrupted: Some(("retry".into(), 2)),
            }
        );
        log.push(serde_json::json!({"run":"r","round":2,"candidate":"retry","outcome":"commit"}));
        let resumed = resume_round_state(&log, "r", 3);
        assert_eq!(resumed.round_commits, 2);
        assert_eq!(resumed.interrupted, None);
    }

    #[test]
    fn prompt_lists_local_failures_and_recent_commits_newest_first() {
        let log = rows(
            r#"{"run":"r","round":1,"candidate":"x","file":"old.rs","outcome":"fail","stage":1,"reason":"test failed\ntrace"}
            {"run":"r","round":1,"candidate":"y","file":"new.rs","outcome":"fail","stage":2,"reason":"slow","workloads":[{"name":"build","speedupPct":-8.2}]}
            {"run":"r","round":2,"candidate":"z","outcome":"commit","diffStat":"1 file changed","workloads":[{"name":"pack","speedupPct":2,"rssReductionPct":5.2}]}
            {"run":"r","round":2,"candidate":"else","file":"other.rs","outcome":"fail"}
            {"run":"other","round":2,"candidate":"else","outcome":"commit"}"#,
        );
        assert_eq!(
            prompt_section(&log, "r", "x", "new.rs"),
            "## Previous experiments in this run\n\n\
             - round 2 z: committed 1 file changed pack speedup +2.00% rssReduction +5.20%\n\
             - round 1 y: failed stage 2: slow build speedup -8.20%\n\
             - round 1 x: failed stage 1: test failed\n"
        );
        assert_eq!(prompt_section(&log[..2], "r", "z", "other.rs"), "");
    }
}
