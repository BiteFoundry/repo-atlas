//! Live JSONL progress of `atlas-harness run --progress-jsonl`. Each event writes the fields it
//! names and no others: whoever reads the file may be an agent, which must not learn the names,
//! numbers or errors of holdout workloads.

use crate::{config, ledger};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const SCHEMA: &str = "atlas-harness-progress/1";
/// What is told of a failed baseline measurement, whose error may be a holdout's.
pub(crate) const BASELINE_FAILED: &str = "baseline_measurement_failed";
/// The most of an existing file's first line that is read to tell whose it is.
const FIRST_LINE: u64 = 64 * 1024;
const REASON_CHARS: usize = 1000;
/// The most files and folders looked at for another name of an existing progress file.
#[cfg(unix)]
const MAX_ENTRIES: usize = 200_000;

/// The detail to show of a failed S0 stage.
pub(crate) fn s0_failure(stage: &str, detail: &str) -> String {
    let shown = if stage == "measure_baseline" {
        BASELINE_FAILED
    } else {
        detail
    };
    shown.chars().take(REASON_CHARS).collect()
}

/// A fixed code of ours as it is; any other text may tell of a holdout.
fn code(s: &str) -> &str {
    let fixed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if !s.is_empty() && s.len() <= 40 && s.chars().all(fixed) {
        s
    } else {
        "error"
    }
}

/// One candidate's attempt in a slot (v2) or beam (v1).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Attempt<'a> {
    pub round: u32,
    pub attempt: u32,
    pub slot: &'a str,
    pub candidate: &'a str,
}

impl Attempt<'_> {
    fn fields(&self) -> Value {
        json!({"round": self.round, "attempt": self.attempt, "slot": self.slot,
            "candidate": self.candidate})
    }
}

#[derive(Debug)]
pub(crate) struct ProgressWriter {
    file: Mutex<File>,
    start: Instant,
}

impl ProgressWriter {
    /// Opens `path` and writes `run_start`. The file must be new or, with `resume`, may be the
    /// progress of the same run, which goes on. It may not be, hold or lie in one of
    /// `forbidden`: the source, the worktrees and what the harness itself reads and writes. Nor may
    /// it be a hard link of a file there, which Windows does not tell: see [`check_ledger`].
    pub(crate) fn open(
        path: &Path,
        run_id: &str,
        resume: bool,
        forbidden: &[PathBuf],
    ) -> Result<Self> {
        let open = || {
            let real = config::normalized(path)?;
            for other in forbidden {
                let other = config::normalized(other)?;
                ensure!(
                    !real.starts_with(&other) && !other.starts_with(&real),
                    "overlaps {}",
                    other.display()
                );
                ensure!(
                    !path.exists() || !config::same_file(path, &other)?,
                    "is the same file as {}",
                    other.display()
                );
            }
            #[cfg(unix)]
            reject_hard_links(path, forbidden)?;
            let file = if resume && path.exists() {
                reopen(path, run_id)?
            } else {
                OpenOptions::new().write(true).create_new(true).open(path)?
            };
            let writer = Self {
                file: Mutex::new(file),
                start: Instant::now(),
            };
            writer.write(
                "run_start",
                json!({"schema": SCHEMA, "runId": run_id, "version": env!("CARGO_PKG_VERSION"),
                    "resume": resume}),
            )?;
            anyhow::Ok(writer)
        };
        open().with_context(|| format!("--progress-jsonl {}", path.display()))
    }

    fn write(&self, event: &str, mut fields: Value) -> io::Result<()> {
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let ts = SystemTime::now().duration_since(UNIX_EPOCH);
        fields["event"] = json!(event);
        fields["ts"] = json!(ts.map_or(0, |d| d.as_secs()));
        fields["elapsedMs"] = json!(self.start.elapsed().as_millis() as u64);
        file.write_all(format!("{fields}\n").as_bytes())?;
        file.flush()
    }

    /// Progress is an aid: a full disk does not end a run.
    fn emit(&self, event: &str, fields: Value) {
        let _ = self.write(event, fields);
    }

    pub(crate) fn s0_stage_start(&self, stage: &str) {
        self.emit("s0_stage_start", json!({"stage": stage}));
    }

    pub(crate) fn s0_stage_done(&self, stage: &str, wall_ms: u64, failure: Option<&str>) {
        let mut fields = json!({"stage": stage, "wallMs": wall_ms, "ok": failure.is_none()});
        if let Some(detail) = failure {
            fields["error"] = json!(s0_failure(stage, detail));
        }
        self.emit("s0_stage_done", fields);
    }

    pub(crate) fn round_start(&self, round: u32, candidates: usize) {
        let fields = json!({"round": round, "candidates": candidates});
        self.emit("round_start", fields);
    }

    pub(crate) fn attempt_start(&self, attempt: &Attempt) {
        self.emit("attempt_start", attempt.fields());
    }

    pub(crate) fn attempt_stage(&self, attempt: &Attempt, stage: &str) {
        let mut fields = attempt.fields();
        fields["stage"] = json!(code(stage));
        self.emit("attempt_stage", fields);
    }

    /// The end of an attempt, of its log `row`: the outcome, and the reason as an agent may see it
    /// by the workloads' `roles` ([`ledger::project_v2_rows_for_learning`]).
    pub(crate) fn attempt_done(
        &self,
        attempt: &Attempt,
        row: &Value,
        roles: &BTreeMap<String, String>,
    ) {
        self.attempt_done_with_usage(attempt, row, roles, None);
    }

    /// As [`Self::attempt_done`], with the cost and the tokens of the attempt's agent when it told
    /// them. They are the agent's own, and tell of no workload.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn attempt_done_with_usage(
        &self,
        attempt: &Attempt,
        row: &Value,
        roles: &BTreeMap<String, String>,
        usage: Option<&crate::usage::AgentUsage>,
    ) {
        let mut fields = attempt.fields();
        let seen = ledger::project_v2_rows_for_learning(std::slice::from_ref(row), roles);
        if let Some(row) = seen.first() {
            fields["outcome"] = json!(code(row["outcome"].as_str().unwrap_or_default()));
            if let Some(reason) = row["reason"].as_str() {
                let reason: String = reason.chars().take(REASON_CHARS).collect();
                fields["reason"] = json!(reason);
            }
        }
        if let Some(usage) = usage {
            if let Some(cost) = usage.cost_usd {
                fields["costUsd"] = json!(cost);
            }
            if usage.total_tokens() > 0 {
                fields["tokens"] = json!(usage.total_tokens());
            }
        }
        self.emit("attempt_done", fields);
    }

    pub(crate) fn candidate_promote(&self, attempt: &Attempt, snapshot_id: &str) {
        let mut fields = attempt.fields();
        fields["snapshotId"] = json!(snapshot_id);
        self.emit("candidate_promote", fields);
    }

    pub(crate) fn round_end(&self, round: u32, promoted: usize) {
        self.emit("round_end", json!({"round": round, "promoted": promoted}));
    }

    pub(crate) fn final_verify_start(&self) {
        self.emit("final_verify_start", json!({}));
    }

    /// Whether the check passed, none when it was skipped. Why it did not is for the report: the
    /// error may be a holdout's.
    pub(crate) fn final_verify_done(&self, passed: Option<bool>) {
        self.emit("final_verify_done", json!({"passed": passed}));
    }

    /// `stop_reason` is a fixed code such as `max_rounds`; an error's text becomes `error`.
    pub(crate) fn run_end(&self, stop_reason: &str) {
        self.emit("run_end", json!({"stopReason": code(stop_reason)}));
    }
}

/// Refuses an existing file with a hard link in one of the `forbidden` folders. Links to a folder
/// inside them are not followed.
#[cfg(unix)]
fn reject_hard_links(path: &Path, forbidden: &[PathBuf]) -> Result<()> {
    use std::{collections::HashSet, fs, os::unix::fs::MetadataExt};
    let id = |m: &fs::Metadata| (m.dev(), m.ino());
    let own = match path.metadata() {
        Ok(m) if m.is_file() && m.nlink() > 1 => id(&m),
        // it has no other name, or is refused when it is opened
        _ => return Ok(()),
    };
    let mut dirs: Vec<_> = forbidden.iter().filter(|p| p.is_dir()).cloned().collect();
    // one of the folders may hold another
    let mut seen = HashSet::new();
    let mut left = MAX_ENTRIES;
    while let Some(dir) = dirs.pop() {
        let at = || dir.display().to_string();
        if !seen.insert(id(&dir.metadata().with_context(at)?)) {
            continue;
        }
        for entry in fs::read_dir(&dir).with_context(at)? {
            let entry = entry.with_context(at)?;
            ensure!(
                left > 0,
                "has hard links, and too many files to tell whether one is in use: choose a new file"
            );
            left -= 1;
            let meta = entry.metadata().with_context(at)?;
            if meta.is_dir() {
                dirs.push(entry.path());
            }
            ensure!(
                id(&meta) != own,
                "is a hard link of {}",
                entry.path().display()
            );
        }
    }
    Ok(())
}

/// Call before the log of a run is read or written: refuses one that is a progress file by another
/// name, as what it tells of holdouts would be read there. The text tells also on Windows, where
/// no safe code sees a hard link.
pub(crate) fn check_ledger(log: &Path) -> Result<()> {
    ensure!(
        !log.is_file() || first_line(&File::open(log)?)?["schema"] != SCHEMA,
        "{} is a {SCHEMA} file, not the log of a run",
        log.display()
    );
    Ok(())
}

/// The first line of the file, null when it is no JSON or too long to be ours.
fn first_line(file: &File) -> io::Result<Value> {
    let mut first = Vec::new();
    BufReader::new(file.take(FIRST_LINE + 1)).read_until(b'\n', &mut first)?;
    // the rest of a longer line is not known to be ours
    if first.len() as u64 > FIRST_LINE && !first.ends_with(b"\n") {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_slice(&first).unwrap_or_default())
}

/// The progress file of `run_id` at `path`, to append to.
fn reopen(path: &Path, run_id: &str) -> Result<File> {
    ensure!(path.is_file(), "not a regular file");
    let mut file = OpenOptions::new().read(true).append(true).open(path)?;
    let first = first_line(&file)?;
    ensure!(first["schema"] == SCHEMA, "not a {SCHEMA} file");
    ensure!(first["runId"] == run_id, "the progress of another run");
    // a line cut short when the run was killed must not take the next one with it
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    if last != *b"\n" {
        file.write_all(b"\n")?;
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use std::fs;

    const ARM: Attempt = Attempt {
        round: 1,
        attempt: 2,
        slot: "slot-0-9",
        candidate: "app::f",
    };

    fn lines(path: &Path) -> Vec<Value> {
        let text = fs::read_to_string(path).unwrap();
        assert!(text.ends_with('\n'));
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn progress_tells_no_holdout() {
        let dir = fixture::temp("progress-events");
        let path = dir.join("p.jsonl");
        let p = ProgressWriter::open(&path, "r1", false, &[]).unwrap();
        let raw = "SECRET_HOLDOUT: exit 1, 12.5% slower";
        p.s0_stage_start("build");
        p.s0_stage_done("build", 3, Some("cc: no such file"));
        p.s0_stage_done("measure_baseline", 5, Some(raw));
        p.round_start(1, 2);
        p.attempt_start(&ARM);
        p.attempt_stage(&ARM, "verify");
        let roles = [("SECRET_HOLDOUT", "holdout"), ("main", "train")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into();
        let row = json!({"outcome": "reject", "reason": raw,
            "holdouts": [{"name": "SECRET_HOLDOUT", "speedupPct": -12.5}],
            "workloads": [{"name": "SECRET_HOLDOUT", "speedupPct": -12.5}]});
        p.attempt_done(&ARM, &row, &roles);
        let row = json!({"outcome": "reject", "reason": "the build failed"});
        p.attempt_done(&ARM, &row, &roles);
        p.candidate_promote(&ARM, "snap");
        p.round_end(1, 1);
        p.final_verify_start();
        p.final_verify_done(Some(false));
        p.run_end(raw);
        p.run_end("max_rounds");

        let text = fs::read_to_string(&path).unwrap();
        for secret in ["SECRET_HOLDOUT", "12.5", "speedup", "holdouts"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        let got = lines(&path);
        let events: Vec<_> = got.iter().map(|v| v["event"].as_str().unwrap()).collect();
        assert_eq!(
            events,
            [
                "run_start",
                "s0_stage_start",
                "s0_stage_done",
                "s0_stage_done",
                "round_start",
                "attempt_start",
                "attempt_stage",
                "attempt_done",
                "attempt_done",
                "candidate_promote",
                "round_end",
                "final_verify_start",
                "final_verify_done",
                "run_end",
                "run_end"
            ]
        );
        assert_eq!(got[0]["schema"], SCHEMA);
        assert_eq!(
            (&got[0]["runId"], &got[0]["resume"]),
            (&json!("r1"), &json!(false))
        );
        assert_eq!(got[0]["version"], env!("CARGO_PKG_VERSION"));
        assert!(
            got.iter()
                .all(|v| v["ts"].is_u64() && v["elapsedMs"].is_u64())
        );
        assert_eq!(got[2]["error"], "cc: no such file");
        assert_eq!(got[3]["error"], BASELINE_FAILED);
        assert_eq!(got[7]["reason"], ledger::HOLDOUT_FAILED);
        assert_eq!(got[8]["reason"], "the build failed");
        assert_eq!(got[13]["stopReason"], "error");
        assert_eq!(got[14]["stopReason"], "max_rounds");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_attempt_tells_what_its_agent_used_and_still_no_holdout() {
        use crate::usage::AgentUsage;
        let dir = fixture::temp("progress-usage");
        let path = dir.join("p.jsonl");
        let p = ProgressWriter::open(&path, "r1", false, &[]).unwrap();
        let roles = [("SECRET_HOLDOUT".to_owned(), "holdout".to_owned())].into();
        let row = json!({"outcome": "reject", "reason": "SECRET_HOLDOUT: exit 1, 12.5% slower",
            "agentUsage": {"costUsd": 77.25},
            "holdouts": [{"name": "SECRET_HOLDOUT", "speedupPct": -12.5}]});
        let claude = AgentUsage {
            cost_usd: Some(0.25),
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: 3,
            ..AgentUsage::default()
        };
        let codex = AgentUsage {
            cost_usd: None,
            ..claude.clone()
        };
        let timed_out = AgentUsage::default();
        p.attempt_done(&ARM, &row, &roles);
        for usage in [None, Some(&claude), Some(&codex), Some(&timed_out)] {
            p.attempt_done_with_usage(&ARM, &row, &roles, usage);
        }

        let text = fs::read_to_string(&path).unwrap();
        for secret in ["SECRET_HOLDOUT", "12.5", "speedup", "holdouts", "77.25"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        let got = lines(&path);
        let told: Vec<_> = (got[1..].iter())
            .map(|v| {
                assert_eq!(v["event"], "attempt_done");
                assert_eq!(v["reason"], ledger::HOLDOUT_FAILED);
                assert_eq!(
                    v.as_object().unwrap().len(),
                    9 + v.get("costUsd").iter().len() + v.get("tokens").iter().len()
                );
                (v.get("costUsd").cloned(), v.get("tokens").cloned())
            })
            .collect();
        let tokens = Some(json!(123));
        assert_eq!(
            told,
            [
                (None, None),
                (None, None),
                (Some(json!(0.25)), tokens.clone()),
                (None, tokens),
                (None, None)
            ]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn progress_resumes_only_the_same_run() {
        let dir = fixture::temp("progress-resume");
        let path = dir.join("p.jsonl");
        let open = |run, resume| ProgressWriter::open(&path, run, resume, &[]);
        // a resumed run may ask for its progress for the first time
        open("r1", true).unwrap().round_start(1, 1);
        assert!(open("r1", false).is_err(), "exists");
        // killed in the middle of a line
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{\"event\":\"rou");
        fs::write(&path, &text).unwrap();
        assert!(open("r2", true).is_err(), "another run");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        open("r1", true).unwrap();
        let got = fs::read_to_string(&path).unwrap();
        let last: Value =
            serde_json::from_str(got.strip_prefix(&text).unwrap().trim_start()).unwrap();
        assert_eq!(
            (&last["event"], &last["resume"]),
            (&json!("run_start"), &json!(true))
        );
        for other in [
            "",
            "fn main() {}\n",
            "{\"runId\":\"r1\"}\n",
            "{\"schema\":\"repo-atlas-progress/1\",\"runId\":\"r1\"}\n",
        ] {
            fs::write(&path, other).unwrap();
            assert!(open("r1", true).is_err(), "{other}");
            assert_eq!(fs::read_to_string(&path).unwrap(), other);
        }
        // a valid start that fills all that is read of a line which goes on
        let line = |end: &str| {
            let start = json!({"schema": SCHEMA, "runId": "r1"}).to_string();
            let pad = " ".repeat(FIRST_LINE as usize - start.len());
            start + &pad + end
        };
        fs::write(&path, line("x\n")).unwrap();
        assert!(open("r1", true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), line("x\n"));
        for end in ["\n", ""] {
            fs::write(&path, line(end)).unwrap();
            open("r1", true).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn progress_stays_out_of_what_a_run_uses() {
        let dir = fixture::temp("progress-guard");
        let names = [
            "repo",
            "wt",
            "run/private",
            "runs",
            "export",
            "corpus",
            "rsi.toml",
            "memory.jsonl",
            "coverage.json",
            "metrics.json",
            "repo/.atlas-harness/log.jsonl",
        ];
        let forbidden = names.map(|n| dir.join(n));
        fs::create_dir_all(dir.join("repo/.atlas-harness")).unwrap();
        for path in &forbidden {
            for path in [path.clone(), path.join("p.jsonl")] {
                let got = ProgressWriter::open(&path, "r", false, &forbidden);
                assert!(got.is_err(), "{}", path.display());
                assert!(!path.is_file());
            }
        }
        // a file in the place of a folder that is still to be made
        assert!(ProgressWriter::open(&dir.join("run"), "r", false, &forbidden).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("repo"), dir.join("link")).unwrap();
            let path = dir.join("link/p.jsonl");
            assert!(ProgressWriter::open(&path, "r", false, &forbidden).is_err());
        }
        ProgressWriter::open(&dir.join("p.jsonl"), "r", false, &forbidden).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn progress_is_no_hard_link_of_what_a_run_uses() {
        let dir = fixture::temp("progress-links");
        let path = dir.join("p.jsonl");
        let forbidden = ["run", "run/private", "memory.jsonl", "gone"].map(|n| dir.join(n));
        let open = || ProgressWriter::open(&path, "r", true, &forbidden);
        fs::create_dir_all(dir.join("run/private/deep")).unwrap();
        open().unwrap();
        // a link that no run uses
        fs::hard_link(&path, dir.join("mine.jsonl")).unwrap();
        open().unwrap();
        let before = fs::read_to_string(&path).unwrap();
        for (name, told) in [
            ("memory.jsonl", "is the same file as"),
            ("run/private/log.jsonl", "is a hard link of"),
            ("run/private/deep/any", "is a hard link of"),
        ] {
            let other = dir.join(name);
            fs::hard_link(&path, &other).unwrap();
            let e = format!("{:#}", open().unwrap_err());
            assert!(e.contains(told) && e.contains(name), "{e}");
            assert_eq!(fs::read_to_string(&path).unwrap(), before);
            fs::remove_file(other).unwrap();
        }
        open().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_ledger_is_no_progress_file() {
        let dir = fixture::temp("progress-ledger");
        let log = dir.join("log.jsonl");
        check_ledger(&log).unwrap();
        for own in ["", "{\"outcome\":\"baseline\"}\n", "cut sho"] {
            fs::write(&log, own).unwrap();
            check_ledger(&log).unwrap();
        }
        fs::remove_file(&log).unwrap();
        ProgressWriter::open(&log, "r", false, &[]).unwrap();
        let e = check_ledger(&log).unwrap_err().to_string();
        assert!(e.contains("not the log of a run"), "{e}");
        fs::remove_dir_all(dir).unwrap();
    }
}
