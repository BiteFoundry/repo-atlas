//! RSI experiment history from the harness log, in append order.

use crate::workspace::retry::{CarryOver, CarryOverKind};
use crate::{measure, report};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

/// What a learning row says instead of the text of a holdout or measurement failure.
pub const HOLDOUT_FAILED: &str = "holdout_failed";
pub const HOLDOUT_REGRESSION: &str = "holdout_regression";
pub const MEASUREMENT_FAILED: &str = "measurement_failed";
/// Said above a list that shows the edit of an attempt.
pub(crate) const EDIT_NOTE: &str = "Each edit below was tried and got the result on its line; do not repeat a rejected one unchanged.";

/// The fields of a row that an agent may learn from. `workloads` and `reason` are projected.
const LEARNING_KEYS: [&str; 24] = [
    "run",
    "round",
    "attempt",
    "beam",
    "slot",
    "stack",
    "strategy",
    "candidate",
    "file",
    "kind",
    "fnHash",
    "members",
    "memberFiles",
    "parentId",
    "snapshotId",
    "identity",
    "changedFiles",
    "stats",
    "diffStat",
    "stage",
    "graphCheck",
    "graphPreserved",
    "outcome",
    "tainted",
];

/// The id of a row's candidate, which v1 logs as text and v2 as an object.
pub fn candidate_id(row: &Value) -> Option<&str> {
    let c = &row["candidate"];
    c.as_str().or_else(|| c["id"].as_str())
}

/// Whether `text` has `name` as a word of its own.
pub fn mentions(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + name.len()..].chars().next();
        [before, after]
            .iter()
            .flatten()
            .all(|c| !c.is_alphanumeric())
    })
}

/// The arm in the name of a log row's slot, `slot-<arm>-<time>`.
pub(crate) fn slot_arm(row: &Value) -> Option<usize> {
    let name = row["slot"].as_str()?.strip_prefix("slot-")?;
    name.split('-').next()?.parse().ok()
}

/// Whether a reason, as logged or as projected, says that a holdout refused the change.
pub(crate) fn is_holdout_reason(reason: &str) -> bool {
    reason == HOLDOUT_FAILED
        || reason == HOLDOUT_REGRESSION
        || reason.starts_with(measure::HOLDOUT_FAILED)
}

fn is_train(roles: &BTreeMap<String, String>, name: &str) -> bool {
    roles.get(name).is_some_and(|role| role == "train")
}

/// Shared prefix for `execution.fast_test` failure reasons so `learning_reason` distinguishes
/// them from benchmark measurement failures.
pub(crate) const FAST_TEST_FAIL_PREFIX: &str = "fast_test ";

/// The reason of a row without any holdout detail. v0.7.0 logged the raw error of whichever
/// workload failed, so a measurement error is kept only when it is a known training verdict.
pub(crate) fn learning_reason(
    row: &Value,
    reason: &str,
    roles: &BTreeMap<String, String>,
) -> String {
    if [HOLDOUT_FAILED, HOLDOUT_REGRESSION, MEASUREMENT_FAILED].contains(&reason) {
        return reason.into();
    }
    if let Some(detail) = reason.strip_prefix(measure::HOLDOUT_FAILED) {
        let code = if detail.is_empty() {
            HOLDOUT_FAILED
        } else {
            HOLDOUT_REGRESSION
        };
        return code.into();
    }
    if (roles.iter()).any(|(name, _)| !is_train(roles, name) && mentions(reason, name)) {
        return HOLDOUT_FAILED.into();
    }
    // A v2 row has its identity before measuring starts and its workloads after all passed.
    let measuring = !row["identity"].is_null() && row["workloads"].is_null();
    // What a workload says against the change: it got slower or larger, or its output is wrong.
    let regressed = |name: &String| {
        let detail = reason.strip_prefix(name.as_str());
        detail.is_some_and(|d| {
            d.starts_with(": ") && d.contains(" regressed by ")
                || d.starts_with(": expected ") && d.contains(" first difference at byte offset ")
        })
    };
    let verdict = reason.starts_with("no ") && reason.contains(" win at p < ")
        || roles.keys().any(|n| is_train(roles, n) && regressed(n));
    // The fast test fails before any workload is measured: its reason is no measurement error.
    if measuring && !verdict && !reason.starts_with(FAST_TEST_FAIL_PREFIX) {
        return MEASUREMENT_FAILED.into();
    }
    reason.into()
}

/// The rows as an agent, a score or the memory may see them: training workloads only, and no
/// holdout name, number or error, also for the logs of v0.7.0 that mixed the two.
pub fn project_v2_rows_for_learning(
    rows: &[Value],
    workload_roles: &BTreeMap<String, String>,
) -> Vec<Value> {
    let project = |row: &Value| {
        let mut out = Map::new();
        for key in LEARNING_KEYS {
            if let Some(v) = row.get(key) {
                out.insert(key.into(), v.clone());
            }
        }
        if let Some(all) = row["workloads"].as_array() {
            let train = |w: &&Value| {
                w["name"]
                    .as_str()
                    .is_some_and(|n| is_train(workload_roles, n))
            };
            out.insert(
                "workloads".into(),
                all.iter().filter(train).cloned().collect(),
            );
        }
        let mut holdout = false;
        if let Some(reason) = row["reason"].as_str() {
            let reason = learning_reason(row, reason, workload_roles);
            holdout = is_holdout_reason(&reason);
            out.insert("reason".into(), json!(reason));
        }
        // The edit that a holdout refused tells about the holdout. Any other is the agent's own.
        if let Some(edit) = row.get("edit").filter(|_| !holdout) {
            out.insert("edit".into(), edit.clone());
        }
        Value::Object(out)
    };
    let seen = rows.iter().filter(|r| r["outcome"] != "verify");
    seen.map(project).collect()
}

/// One measured workload on one line. The caller passes training workloads only.
fn measurement(w: &Value) -> String {
    let mut out = format!(
        "{} ({})",
        w["name"].as_str().unwrap_or("-"),
        w["timeMetric"].as_str().unwrap_or("-")
    );
    for (label, key, p) in [
        ("speedup", "speedupPct", "pTime"),
        ("rssReduction", "rssReductionPct", "pRss"),
    ] {
        if let Some(pct) = report::pct_range(w, key) {
            write!(out, " {label} {pct}").unwrap();
            if let Some(value) = w[p].as_f64() {
                write!(out, " {p}={value}").unwrap();
            }
        }
    }
    out
}

/// The newest three failed attempts on a candidate among projected rows, one item each.
fn failed_attempts(
    rows: &[Value],
    run: &str,
    candidate: &str,
    keep: impl Fn(&Value) -> bool,
) -> String {
    let failed = rows.iter().rev().filter(|r| {
        r["run"] == run
            && candidate_id(r) == Some(candidate)
            && matches!(r["outcome"].as_str(), Some("reject" | "fail"))
            && keep(r)
    });
    let mut out = String::new();
    for row in failed.take(3) {
        let reason: String = row["reason"]
            .as_str()
            .unwrap_or("-")
            .chars()
            .take(1000)
            .collect();
        let (round, attempt) = (&row["round"], &row["attempt"]);
        writeln!(out, "- round {round} attempt {attempt}: {}", reason.trim()).unwrap();
        let train = row["workloads"].as_array().into_iter().flatten();
        let train: Vec<_> = train.map(measurement).collect();
        if !train.is_empty() {
            writeln!(out, "  train measurements: {}", train.join("; ")).unwrap();
        }
        if let Some(edit) = row["edit"].as_str().filter(|e| !e.is_empty()) {
            writeln!(out, "  edit: {}", edit.replace('\n', "\n    ")).unwrap();
        }
    }
    out
}

/// `EDIT_NOTE` as one more sentence, when a list of `failed_attempts` shows an edit.
fn edit_note(list: &str) -> String {
    if list.contains("\n  edit: ") {
        format!(" {EDIT_NOTE}")
    } else {
        String::new()
    }
}

/// The section of a v2 prompt about the failed attempts on a candidate. Unlike a v1 worktree, a
/// new v2 slot holds none of their edits.
pub fn v2_retry_feedback(
    rows: &[Value],
    workload_roles: &BTreeMap<String, String>,
    run: &str,
    candidate: &str,
) -> String {
    let rows = project_v2_rows_for_learning(rows, workload_roles);
    let out = failed_attempts(&rows, run, candidate, |_| true);
    if out.is_empty() {
        return out;
    }
    format!(
        "\n\n## Failed attempts on this candidate\n\nYou start clean from the parent snapshot: the edits of these attempts are not in the folder.{} Newest first:\n\n{out}",
        edit_note(&out)
    )
}

/// The section of a v2 prompt for an attempt whose slot starts with the edits of `carry`.
pub fn v2_cumulative_retry_feedback(
    carry: &CarryOver,
    rows: &[Value],
    workload_roles: &BTreeMap<String, String>,
    run: &str,
    candidate: &str,
) -> String {
    let mut out = format!(
        "\n\n## Previous attempt kept in workspace\n\nYour edits from attempt {} are already in the workspace (static call-graph context and line numbers above refer to the parent snapshot); unit tests have not run on this kept edit yet; they run after the benchmark gate passes.\n",
        carry.attempt
    );
    if !carry.diff_stat.is_empty() {
        write!(out, "\nKept edits:\n{}\n", carry.diff_stat).unwrap();
    }
    let train = |w: &&measure::WorkloadBench| is_train(workload_roles, &w.name);
    let workloads = match &carry.kind {
        CarryOverKind::Bench(w) => w.as_slice(),
        CarryOverKind::Error { .. } => &[],
    };
    let train: Vec<_> = workloads.iter().filter(train).collect();
    if !train.is_empty() {
        out.push_str("\nTrain measurements:\n");
        for w in train {
            writeln!(out, "- {}", measurement(&json!(w))).unwrap();
        }
    }
    out.push_str(
        "\nBuild a second optimization step on top of these edits, or revert them and try a different approach.\n",
    );
    out + &earlier_attempts(carry, rows, workload_roles, run, candidate)
}

/// The end of a section about the edits of `carry`: the attempts that failed before it.
fn earlier_attempts(
    carry: &CarryOver,
    rows: &[Value],
    workload_roles: &BTreeMap<String, String>,
    run: &str,
    candidate: &str,
) -> String {
    let rows = project_v2_rows_for_learning(rows, workload_roles);
    let kept = (u64::from(carry.round), u64::from(carry.attempt));
    let earlier = failed_attempts(&rows, run, candidate, |r| {
        let at = r["round"].as_u64().zip(r["attempt"].as_u64());
        at.is_some_and(|at| at < kept)
    });
    if earlier.is_empty() {
        return earlier;
    }
    format!(
        "\nEarlier attempts, newest first:{}\n\n{earlier}",
        edit_note(&earlier)
    )
}

/// How much of a failed stage's error a prompt shows.
const ERROR_DETAIL_BYTES: usize = 2000;

/// The section of a v2 prompt for an attempt whose slot starts with the edits of `carry`, which
/// failed `stage` with `detail` before they were measured. A detail that names a holdout is shown
/// as its code alone.
pub fn v2_error_carry_over_feedback(
    carry: &CarryOver,
    stage: &str,
    detail: &str,
    rows: &[Value],
    workload_roles: &BTreeMap<String, String>,
    run: &str,
    candidate: &str,
) -> String {
    let mut out = format!(
        "\n\n## Previous attempt kept in workspace\n\nYour edits from attempt {} are already in the workspace (static call-graph context and line numbers above refer to the parent snapshot); they failed the {stage} stage, before any benchmark ran.\n",
        carry.attempt
    );
    if !carry.diff_stat.is_empty() {
        write!(out, "\nKept edits:\n{}\n", carry.diff_stat).unwrap();
    }
    let detail = learning_reason(&Value::Null, detail, workload_roles);
    let shown = &detail[..detail.floor_char_boundary(ERROR_DETAIL_BYTES)];
    write!(out, "\nError of the {stage} stage:\n{}\n", shown.trim()).unwrap();
    out.push_str(
        "\nFix this error on top of these edits, or revert them and try a different approach.\n",
    );
    out + &earlier_attempts(carry, rows, workload_roles, run, candidate)
}

pub fn last_run_for_kind(rows: &[Value], rsi: bool) -> Option<&str> {
    rows.iter()
        .rev()
        .filter(|r| r.get("round").is_some() == rsi)
        .find_map(|r| r["run"].as_str())
}

pub fn terminal_failure(row: &Value, max_attempts: u32) -> bool {
    row["outcome"] == "fail"
        && (row["stage"] == 3 && row["retryable"] != true
            || row["attempt"].as_u64() >= Some(max_attempts.into()))
}

pub fn exhausted(rows: &[Value], run: &str, max_attempts: u32) -> HashSet<(String, String)> {
    // Active batches are recovered before triage. Only the last attempt per arm counts.
    let mut blocked = HashSet::new();
    let mut groups = HashMap::new();
    for row in rows.iter().filter(|r| r["run"] == run) {
        let Some(hash) = row["fnHash"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(id) = row["candidate"].as_str() else {
            // A v2 row. One that applied a passed change again says nothing about the candidate.
            if let Some(id) = row["candidate"]["id"]
                .as_str()
                .filter(|_| row["stack"] != true)
            {
                let failed = row["outcome"] == "reject"
                    && row["attempt"].as_u64() >= Some(max_attempts.into());
                groups
                    .entry((row["round"].as_u64(), id, hash))
                    .or_insert_with(HashMap::new)
                    .insert(slot_arm(row).unwrap_or(0) as u64, failed);
            }
            continue;
        };
        let failed = terminal_failure(row, max_attempts);
        if let Some(beam) = row["beam"].as_u64() {
            groups
                .entry((row["round"].as_u64(), id, hash))
                .or_insert_with(HashMap::new)
                .insert(beam, failed);
        } else if failed {
            blocked.insert((id.into(), hash.into()));
        }
    }
    for ((_, id, hash), arms) in groups {
        if arms.values().all(|failed| *failed) {
            blocked.insert((id.into(), hash.into()));
        }
    }
    blocked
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
        .filter(|r| r["run"] == run && r.get("round").is_some() && r["outcome"] != "verify");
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
        if committed || row["outcome"] == "pruned" || terminal_failure(row, max_attempts) {
            state.completed_in_round.insert(id.into());
        } else if row["beam"].is_null()
            && row["outcome"] == "fail"
            && !state.completed_in_round.contains(id)
            && let Some(attempt) = row["attempt"].as_u64()
        {
            state.interrupted = Some((id.into(), attempt as u32));
        }
    }
    state
}

pub fn prompt_section(rows: &[Value], run: &str, cand_id: &str, cand_file: &str) -> String {
    prompt_section_for_cluster(rows, run, &[cand_id], &[cand_file])
}

pub fn prompt_section_for_cluster(
    rows: &[Value],
    run: &str,
    ids: &[&str],
    files: &[&str],
) -> String {
    let mut lines = Vec::new();
    let mut edits = Vec::new();
    let mut failures = HashMap::new();
    // Newest first so the pack's byte limit drops older experiments first.
    for row in rows.iter().rev().filter(|r| r["run"] == run) {
        let id = row["candidate"].as_str().unwrap_or_default();
        let overlaps = |key: &str, values: &[&str]| {
            row[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|s| values.contains(&s))
        };
        let mut edit = "";
        let detail = match row["outcome"].as_str() {
            Some("fail")
                if ids.contains(&id)
                    || files.iter().any(|f| row["file"] == *f)
                    || overlaps("members", ids)
                    || overlaps("memberFiles", files) =>
            {
                let reason = row["reason"]
                    .as_str()
                    .and_then(|s| s.lines().next())
                    .unwrap_or_default();
                let stage = &row["stage"];
                let raw = row["reason"].as_str().unwrap_or_default();
                edit = (row["edit"].as_str())
                    .filter(|_| !is_holdout_reason(raw))
                    .unwrap_or_default();
                let (_, count) = failures
                    .entry((id, stage, reason, edit))
                    .or_insert((lines.len(), 0));
                *count += 1;
                if *count > 1 {
                    continue;
                }
                format!("failed stage {stage}: {reason}")
            }
            Some("commit") => format!(
                "committed {}",
                row["diffStat"].as_str().unwrap_or_default().trim()
            ),
            _ => continue,
        };
        let mut out = format!("- round {} {id}: {detail}", row["round"]);
        if let Some(strategy) = row["strategy"].as_str().filter(|s| !s.is_empty()) {
            write!(out, " [{strategy}]").unwrap();
        }
        for w in row["workloads"].as_array().into_iter().flatten() {
            write!(out, " {}", w["name"].as_str().unwrap_or_default()).unwrap();
            if let Some(p) = w["speedupPct"].as_f64() {
                write!(out, " speedup {p:+.2}%").unwrap();
            }
            if let Some(p) = w["rssReductionPct"].as_f64() {
                write!(out, " rssReduction {p:+.2}%").unwrap();
            }
        }
        lines.push(out);
        edits.push(edit);
    }
    if lines.is_empty() {
        return String::new();
    }
    for (index, count) in failures.into_values() {
        if count >= 2 {
            write!(lines[index], " (×{count})").unwrap();
        }
    }
    for (line, edit) in lines.iter_mut().zip(edits) {
        if !edit.is_empty() {
            write!(line, "\n  edit: {}", edit.replace('\n', "\n    ")).unwrap();
        }
    }
    format!(
        "## Previous experiments in this run\n\n{}\n",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::rows;

    #[test]
    fn verify_selects_the_run_without_contributing_to_resume_or_prompt() {
        let log = rows(
            r#"{"run":"r","round":0,"candidate":"final_verify","outcome":"verify","workloads":[{"name":"hidden"}]}"#,
        );
        assert_eq!(last_run_for_kind(&log, true), Some("r"));
        assert_eq!(resume_round_state(&log, "r", 3).start_round, 1);
        assert_eq!(prompt_section(&log, "r", "final_verify", ""), "");
    }

    fn roles() -> BTreeMap<String, String> {
        let role = |(n, r): (&str, &str)| (n.to_string(), r.to_string());
        [("demo", "train"), ("hidden", "holdout")].map(role).into()
    }

    #[test]
    fn v070_rows_lose_every_holdout_name_number_and_error() {
        let row = |reason: &str, workloads: Value| {
            let mut row = json!({"run":"r","round":1,"attempt":1,"candidate":{"id":"c"},
                "identity":{"candidateId":"x"},"outcome":"reject","reason":reason,
                "holdouts":[{"name":"hidden","speedupPct":-77.25}],"score":77.25});
            if !workloads.is_null() {
                row["workloads"] = workloads;
            }
            row
        };
        let mixed = json!([{"name":"demo","speedupPct":5.0},{"name":"hidden","speedupPct":-77.25},
                           {"name":"renamed","speedupPct":-77.25}]);
        let train = "no Runtime win at p < 0.05\ndemo: speedup 1% (need 3%, p=0.5)";
        let slower = "demo: wall regressed by 9%, limit 2%";
        for (reason, workloads, want) in [
            (
                "holdout check failed: hidden: wall regressed by 77.25%, limit 2%",
                Value::Null,
                HOLDOUT_REGRESSION,
            ),
            ("holdout check failed", Value::Null, HOLDOUT_FAILED),
            (
                "hidden: expected 7725 bytes, got 3 bytes",
                Value::Null,
                HOLDOUT_FAILED,
            ),
            ("read baseline/hidden.out", mixed.clone(), HOLDOUT_FAILED),
            // no workload is named, so the error could be the holdout's
            (
                "measurement failed (timed out false, exit=Some(1)\nstderr:\n77.25)",
                Value::Null,
                MEASUREMENT_FAILED,
            ),
            ("custom oracle failed", Value::Null, MEASUREMENT_FAILED),
            (train, Value::Null, train),
            (slower, Value::Null, slower),
            ("test suite failed", mixed.clone(), "test suite failed"),
        ] {
            let rows = project_v2_rows_for_learning(&[row(reason, workloads)], &roles());
            assert_eq!(rows[0]["reason"], want);
            let text = json!(rows).to_string();
            assert!(
                !text.contains("hidden") && !text.contains("77.25"),
                "{text}"
            );
            // projecting again changes nothing
            assert_eq!(project_v2_rows_for_learning(&rows, &roles()), rows);
            let feedback = v2_retry_feedback(&[row(reason, Value::Null)], &roles(), "r", "c");
            assert!(feedback.contains("start clean from the parent snapshot"));
            assert!(!feedback.contains("hidden") && !feedback.contains("77.25"));
        }
        let mut build = row("compile error in a.cc", Value::Null);
        build["identity"] = Value::Null;
        let commit = json!({"run":"r","round":1,"candidate":{"id":"c"},"outcome":"commit","workloads":mixed});
        let verify = json!({"run":"r","outcome":"verify","workloads":[{"name":"hidden"}]});
        let rows = project_v2_rows_for_learning(&[build, commit, verify], &roles());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["reason"], "compile error in a.cc");
        assert_eq!(
            rows[1]["workloads"],
            json!([{"name":"demo","speedupPct":5.0}])
        );
        assert_eq!(v2_retry_feedback(&rows, &roles(), "r", "other"), "");
        assert_eq!(v2_retry_feedback(&rows, &roles(), "s", "c"), "");
    }

    #[test]
    fn an_edit_is_shown_unless_a_holdout_refused_it() {
        // the code may have the name of a holdout as a word: it is the agent's own
        let edit = "src/hidden.cc (+2 -1)\n  + int hidden = demo();\n  + return hidden;";
        let row = |attempt: u32, reason: &str| {
            json!({"run":"r","round":1,"attempt":attempt,"candidate":{"id":"c"},
                "identity":{"candidateId":"x"},"outcome":"reject","reason":reason,"edit":edit})
        };
        let slower = "demo: wall regressed by 9%, limit 2%";
        let wrong = "demo: expected 2 bytes, got 2 bytes, first difference at byte offset 1";
        let other = "hidden: expected 2 bytes, got 2 bytes, first difference at byte offset 1";
        let regressed = "holdout check failed: hidden: wall regressed by 77.25%, limit 2%";
        for (reason, want, kept) in [
            (slower, slower, true),
            // a training oracle's verdict is no measurement error
            (wrong, wrong, true),
            ("custom oracle failed", MEASUREMENT_FAILED, true),
            (other, HOLDOUT_FAILED, false),
            (regressed, HOLDOUT_REGRESSION, false),
            ("holdout check failed", HOLDOUT_FAILED, false),
            (HOLDOUT_FAILED, HOLDOUT_FAILED, false),
            (HOLDOUT_REGRESSION, HOLDOUT_REGRESSION, false),
        ] {
            let rows = project_v2_rows_for_learning(&[row(1, reason)], &roles());
            assert_eq!(rows[0]["reason"], want);
            assert_eq!(
                rows[0].get("edit"),
                kept.then_some(&json!(edit)),
                "{reason}"
            );
            assert_eq!(project_v2_rows_for_learning(&rows, &roles()), rows);
        }
        assert_eq!(learning_reason(&row(1, wrong), wrong, &roles()), wrong);
        let mut commit = row(1, "");
        commit["outcome"] = json!("commit");
        commit.as_object_mut().unwrap().remove("reason");
        let rows = project_v2_rows_for_learning(&[commit], &roles());
        assert_eq!(rows[0]["edit"], edit);

        let shown =
            "  edit: src/hidden.cc (+2 -1)\n      + int hidden = demo();\n      + return hidden;\n";
        let log = [row(1, regressed), row(2, slower), row(3, other)];
        assert_eq!(
            v2_retry_feedback(&log, &roles(), "r", "c"),
            format!(
                "\n\n## Failed attempts on this candidate\n\nYou start clean from the parent snapshot: the edits of these attempts are not in the folder. {EDIT_NOTE} Newest first:\n\n\
                 - round 1 attempt 3: holdout_failed\n\
                 - round 1 attempt 2: {slower}\n{shown}\
                 - round 1 attempt 1: holdout_regression\n"
            )
        );
        // no edit to show: the section of v0.11.0
        assert_eq!(
            v2_retry_feedback(&[row(1, regressed), row(3, other)], &roles(), "r", "c"),
            "\n\n## Failed attempts on this candidate\n\nYou start clean from the parent snapshot: the edits of these attempts are not in the folder. Newest first:\n\n\
             - round 1 attempt 3: holdout_failed\n\
             - round 1 attempt 1: holdout_regression\n"
        );
        let carry = CarryOver {
            parent_id: "p".into(),
            round: 1,
            candidate_id: "c".into(),
            arm_index: 0,
            attempt: 3,
            frozen_src: "src".into(),
            diff_stat: String::new(),
            kind: CarryOverKind::Bench(vec![]),
        };
        let kept = v2_cumulative_retry_feedback(&carry, &log, &roles(), "r", "c");
        let earlier = format!(
            "\nEarlier attempts, newest first: {EDIT_NOTE}\n\n- round 1 attempt 2: {slower}\n{shown}- round 1 attempt 1: holdout_regression\n"
        );
        assert!(kept.ends_with(&earlier), "{kept}");
    }

    #[test]
    fn a_v1_failure_shows_its_edit_and_two_edits_are_two_failures() {
        let log = rows(
            r#"{"run":"r","round":1,"candidate":"x","outcome":"fail","stage":2,"reason":"slow","edit":"a.cc (+1 -0)\n  + one();"}
            {"run":"r","round":1,"candidate":"x","outcome":"fail","stage":2,"reason":"slow","edit":"a.cc (+1 -0)\n  + two();"}
            {"run":"r","round":2,"candidate":"x","outcome":"fail","stage":2,"reason":"slow","edit":"a.cc (+1 -0)\n  + two();"}
            {"run":"r","round":2,"candidate":"y","outcome":"commit","diffStat":"1 file","edit":"b.cc (+1 -0)\n  + won();"}
            {"run":"r","round":2,"candidate":"x","outcome":"fail","stage":2,"reason":"holdout_failed","edit":"a.cc (+1 -0)\n  + secret();"}
            {"run":"r","round":2,"candidate":"x","outcome":"fail","stage":2,"reason":"holdout check failed","edit":"a.cc (+1 -0)\n  + secret();"}"#,
        );
        assert_eq!(
            prompt_section(&log, "r", "x", ""),
            "## Previous experiments in this run\n\n\
             - round 2 x: failed stage 2: holdout check failed\n\
             - round 2 x: failed stage 2: holdout_failed\n\
             - round 2 y: committed 1 file\n\
             - round 2 x: failed stage 2: slow (×2)\n  edit: a.cc (+1 -0)\n      + two();\n\
             - round 1 x: failed stage 2: slow\n  edit: a.cc (+1 -0)\n      + one();\n"
        );
    }

    #[test]
    fn a_v2_candidate_is_exhausted_when_the_last_attempt_of_every_arm_was_rejected() {
        assert_eq!(slot_arm(&json!({"slot":"slot-3-17"})), Some(3));
        for other in [
            json!({}),
            json!({"slot":"wt-3"}),
            json!({"slot":"slot-x-1"}),
        ] {
            assert_eq!(slot_arm(&other), None);
        }
        let row = |slot: &str, attempt: u32, outcome: &str| {
            json!({"run":"r","round":1,"attempt":attempt,"candidate":{"id":"c"},"fnHash":"h",
                "slot":slot,"outcome":outcome})
        };
        let blocked = HashSet::from([("c".to_string(), "h".to_string())]);
        let mut log = vec![row("slot-0-1", 1, "reject")];
        assert!(exhausted(&log, "r", 2).is_empty());
        assert_eq!(exhausted(&log, "r", 1), blocked);
        log.push(row("slot-0-2", 2, "reject"));
        assert_eq!(exhausted(&log, "r", 2), blocked);
        assert!(exhausted(&log, "other", 2).is_empty());
        // the function has changed since: another hash is another candidate
        assert!(!exhausted(&log, "r", 2).contains(&("c".into(), "new".into())));
        // a tournament ends when each of its arms has
        log.push(row("slot-1-3", 1, "reject"));
        assert!(exhausted(&log, "r", 2).is_empty());
        log.push(row("slot-1-4", 2, "reject"));
        assert_eq!(exhausted(&log, "r", 2), blocked);
        for outcome in ["commit", "pass"] {
            let mut won = log.clone();
            won.push(row("slot-1-5", 2, outcome));
            assert!(exhausted(&won, "r", 2).is_empty(), "{outcome}");
        }
        // a change that passed and could not be applied again has not failed
        let mut again = row("slot-0-2", 2, "reject");
        again["stack"] = json!(true);
        assert!(exhausted(std::slice::from_ref(&again), "r", 2).is_empty());
        assert!(exhausted(&[row("slot-0-1", 2, "pass"), again], "r", 2).is_empty());
        // a row from before v0.12.0 has no hash
        let mut old = row("slot-0-1", 2, "reject");
        old.as_object_mut().unwrap().remove("fnHash");
        assert!(exhausted(&[old], "r", 2).is_empty());
    }

    #[test]
    fn retry_feedback_shows_training_measurements_and_never_a_holdout() {
        let bench = |name: &str, pct: f64| -> measure::WorkloadBench {
            serde_json::from_value(json!({"name":name,"timeMetric":"wall","pairs":6,
                "beforeTime":1.0,"afterTime":1.0,"speedupPct":pct,"minSpeedupPct":pct - 1.0,
                "maxSpeedupPct":pct + 1.0,"pTime":0.5,"beforeWall":1.0,"afterWall":1.0,
                "wallSpeedupPct":pct,"beforeRss":1.0,"afterRss":1.0,"rssReductionPct":0.25,
                "pRss":0.75}))
            .unwrap()
        };
        let mixed = [bench("demo", 1.5), bench("hidden", -77.25)];
        let row = |round: u32, attempt: u32, reason: &str| {
            json!({"run":"r","round":round,"attempt":attempt,"candidate":{"id":"c"},
                "identity":{"candidateId":"x"},"outcome":"reject","reason":reason,
                "workloads":mixed,"holdouts":[{"name":"hidden","error":"secret crash 77.25"}]})
        };
        let rows = [
            row(1, 1, "hidden: wall regressed by 77.25%, limit 2%"),
            row(2, 1, "holdout check failed: hidden: secret crash 77.25"),
            row(2, 2, "kept attempt"),
            row(2, 3, "later attempt"),
        ];
        let line =
            "demo (wall) speedup +1.50% (+0.50..+2.50%) pTime=0.5 rssReduction +0.25% pRss=0.75\n";
        let clean = v2_retry_feedback(&rows, &roles(), "r", "c");
        assert!(clean.contains(&format!("\n  train measurements: {line}")));
        assert!(clean.contains("You start clean from the parent snapshot"));

        let mut carry = CarryOver {
            parent_id: "p".into(),
            round: 2,
            candidate_id: "c".into(),
            arm_index: 0,
            attempt: 2,
            frozen_src: "src".into(),
            diff_stat: "1 file +3 -1".into(),
            kind: CarryOverKind::Bench(mixed.to_vec()),
        };
        let kept = v2_cumulative_retry_feedback(&carry, &rows, &roles(), "r", "c");
        for part in [
            "## Previous attempt kept in workspace\n",
            "Your edits from attempt 2 are already in the workspace",
            "unit tests have not run on this kept edit yet",
            "\nKept edits:\n1 file +3 -1\n",
            &format!("\nTrain measurements:\n- {line}"),
            "or revert them and try a different approach",
            "- round 2 attempt 1: holdout_regression\n",
            "- round 1 attempt 1: holdout_failed\n",
        ] {
            assert!(kept.contains(part), "{part}: {kept}");
        }
        for absent in ["start clean", "kept attempt", "later attempt"] {
            assert!(!kept.contains(absent), "{absent}: {kept}");
        }
        for text in [&clean, &kept] {
            for secret in ["hidden", "77.25", "78.25", "76.25", "secret"] {
                assert!(!text.contains(secret), "{secret}: {text}");
            }
        }

        carry.diff_stat.clear();
        if let CarryOverKind::Bench(w) = &mut carry.kind {
            w.remove(0);
        }
        let bare = v2_cumulative_retry_feedback(&carry, &[], &roles(), "r", "c");
        for absent in ["Kept edits", "Train measurements", "Earlier attempts"] {
            assert!(!bare.contains(absent), "{absent}: {bare}");
        }
    }

    #[test]
    fn a_fast_test_failure_keeps_its_reason_unless_it_names_a_holdout() {
        // As the fast test leaves a row: an identity, and no workload measured yet.
        let row = json!({"identity":{"candidateId":"x"},"outcome":"reject"});
        let failed = format!("{FAST_TEST_FAIL_PREFIX}failed (exit=Some(1)\nstderr:\ndemo_test)");
        assert_eq!(learning_reason(&row, &failed, &roles()), failed);
        let other = learning_reason(&row, "custom oracle failed", &roles());
        assert_eq!(other, MEASUREMENT_FAILED);
        let leaky = format!("{FAST_TEST_FAIL_PREFIX}failed (read baseline/hidden.out 77.25)");
        assert_eq!(learning_reason(&row, &leaky, &roles()), HOLDOUT_FAILED);
    }

    #[test]
    fn error_feedback_cuts_the_detail_at_a_character_and_never_shows_a_holdout() {
        let row = |attempt: u32, reason: &str| {
            json!({"run":"r","round":2,"attempt":attempt,"candidate":{"id":"c"},
                "outcome":"reject","reason":reason,
                "holdouts":[{"name":"hidden","error":"secret crash 77.25"}]})
        };
        let rows = [
            row(1, "holdout check failed: hidden: secret crash 77.25"),
            row(2, "kept attempt"),
            row(3, "later attempt"),
        ];
        let mut carry = CarryOver {
            parent_id: "p".into(),
            round: 2,
            candidate_id: "c".into(),
            arm_index: 0,
            attempt: 2,
            frozen_src: "src".into(),
            diff_stat: "1 file +3 -1".into(),
            kind: CarryOverKind::Bench(vec![]),
        };
        // 13 bytes, then two each: the limit falls inside the 994th of them.
        let long = format!("Build failed\n{}", "é".repeat(1500));
        let kept = v2_error_carry_over_feedback(&carry, "build", &long, &rows, &roles(), "r", "c");
        for part in [
            "## Previous attempt kept in workspace\n",
            "Your edits from attempt 2 are already in the workspace",
            "they failed the build stage, before any benchmark ran",
            "\nKept edits:\n1 file +3 -1\n",
            &format!(
                "\nError of the build stage:\nBuild failed\n{}\n",
                "é".repeat(993)
            ),
            "Fix this error on top of these edits, or revert them",
            "\nEarlier attempts, newest first:\n\n- round 2 attempt 1: holdout_regression\n",
        ] {
            assert!(kept.contains(part), "{part}: {kept}");
        }
        for absent in ["start clean", "kept attempt", "later attempt"] {
            assert!(!kept.contains(absent), "{absent}: {kept}");
        }

        carry.diff_stat.clear();
        let leaky = "tests failed (read baseline/hidden.out: secret crash 77.25)";
        let bare = v2_error_carry_over_feedback(&carry, "tests", leaky, &[], &roles(), "r", "c");
        assert!(
            bare.contains("\nError of the tests stage:\nholdout_failed\n"),
            "{bare}"
        );
        for absent in ["Kept edits", "Earlier attempts"] {
            assert!(!bare.contains(absent), "{absent}: {bare}");
        }
        for text in [&kept, &bare] {
            for secret in ["hidden", "77.25", "secret"] {
                assert!(!text.contains(secret), "{secret}: {text}");
            }
        }
    }

    #[test]
    fn a_name_is_mentioned_only_as_a_whole_word() {
        for text in ["big", "x/big.out", "bench-big:", "a_big_b"] {
            assert!(mentions(text, "big"), "{text}");
        }
        assert!(!mentions("bigger ambig", "big"));
    }

    #[test]
    fn repeated_failures_keep_only_the_newest_strategy_and_training_metrics() {
        let log = rows(
            r#"{"run":"r","round":1,"candidate":"x","outcome":"fail","strategy":"old","stage":2,"reason":"slow\ntrace","workloads":[{"name":"old"}]}
            {"run":"r","round":1,"candidate":"x","outcome":"fail","strategy":"","stage":1,"reason":"slow"}
            {"run":"r","round":2,"candidate":"y","outcome":"commit","strategy":"cache","diffStat":"1 file"}
            {"run":"r","round":2,"candidate":"x","outcome":"fail","strategy":"reuse","stage":2,"reason":"slow\nnew trace","workloads":[{"name":"train","speedupPct":-2}],"holdouts":[{"name":"secret","speedupPct":-99}]}"#,
        );
        assert_eq!(
            prompt_section(&log, "r", "x", ""),
            "## Previous experiments in this run\n\n\
            - round 2 x: failed stage 2: slow [reuse] train speedup -2.00% (×2)\n\
            - round 2 y: committed 1 file [cache]\n\
            - round 1 x: failed stage 1: slow\n"
        );
    }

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

    #[test]
    fn only_explicitly_retryable_stage_three_can_continue() {
        let mut row = serde_json::json!({"outcome":"fail","stage":3,"attempt":1});
        assert!(terminal_failure(&row, 2));
        row["retryable"] = true.into();
        assert!(!terminal_failure(&row, 2));
        assert!(terminal_failure(&row, 1));
    }

    #[test]
    fn tournament_requires_every_arm_to_fail_and_prunes_consume_slots() {
        let mut log = rows(
            r#"{"run":"r","round":1,"candidate":"a","fnHash":"h","beam":0,"attempt":2,"outcome":"fail"}
            {"run":"r","round":1,"candidate":"a","fnHash":"h","beam":1,"attempt":1,"outcome":"fail"}
            {"run":"r","round":1,"candidate":"b","fnHash":"h","beam":0,"outcome":"pruned"}"#,
        );
        assert!(exhausted(&log, "r", 2).is_empty());
        log[1]["attempt"] = 2.into();
        assert_eq!(
            exhausted(&log, "r", 2),
            HashSet::from([("a".into(), "h".into())])
        );
        for outcome in ["pruned", "commit", "passed"] {
            log[1]["outcome"] = outcome.into();
            assert!(exhausted(&log, "r", 2).is_empty());
            let state = resume_round_state(&log, "r", 2);
            assert_eq!(state.round_commits, usize::from(outcome == "commit"));
            assert_eq!(
                state.completed_in_round,
                HashSet::from(["a".into(), "b".into()])
            );
            assert!(state.interrupted.is_none());
        }
    }

    #[test]
    fn failures_follow_cluster_members_in_both_directions() {
        let log = rows(
            r#"{"run":"r","candidate":"cluster","members":["a"],"memberFiles":["b.rs"],"outcome":"fail","stage":1,"reason":"broken"}
            {"run":"r","candidate":"c","file":"d.rs","outcome":"fail","stage":2,"reason":"slow"}"#,
        );
        assert!(prompt_section(&log, "r", "a", "other").contains("broken"));
        assert!(prompt_section(&log, "r", "x", "b.rs").contains("broken"));
        assert!(prompt_section_for_cluster(&log, "r", &["x", "c"], &[]).contains("slow"));
        assert!(prompt_section_for_cluster(&log, "r", &[], &["other", "d.rs"]).contains("slow"));
    }
}
