//! Cross-run learning memory: what earlier runs tried on each candidate, one JSON line per arm.
//! It holds training results only. A run reads it once, into a snapshot that a resume reuses.

use crate::beam::lex_norm;
use crate::config::{ConfigV2, normalized, same_file};
use crate::ledger;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

pub const MEMORY_FILE: &str = "rsi-memory.jsonl";
pub const SNAPSHOT_FILE: &str = "memory-snapshot.json";
/// Rounds without an accepted change after which a candidate goes to the end of the queue.
const DEMOTE_AFTER: usize = 2;
const MAX_LESSONS: usize = 5;
const MAX_LESSON_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPolicy {
    pub enabled: bool,
    pub retry_memory: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryHint {
    pub lessons: Vec<String>,
    pub failed_rounds: usize,
    pub demote: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryView {
    pub policy: MemoryPolicy,
    pub by_candidate: BTreeMap<String, MemoryHint>,
}

impl MemoryView {
    /// `workload_roles` are those of the current run: a lesson that an earlier run learned on a
    /// workload that is a holdout now is left out.
    pub fn new(snapshot: &MemorySnapshot, workload_roles: &BTreeMap<String, String>) -> Self {
        let mut view = Self {
            policy: snapshot.policy,
            ..Self::default()
        };
        if !snapshot.policy.enabled {
            return view;
        }
        let holdouts = || workload_roles.iter().filter(|(_, role)| *role != "train");
        let mut rounds: BTreeMap<_, bool> = BTreeMap::new();
        for e in &snapshot.entries {
            let round = (&e.candidate_id, &e.run, e.round);
            *rounds.entry(round).or_default() |= e.success;
        }
        for ((id, ..), success) in rounds {
            let hint = view.by_candidate.entry(id.clone()).or_default();
            hint.failed_rounds += usize::from(!success);
            hint.demote = hint.failed_rounds >= DEMOTE_AFTER;
        }
        // newest first
        for e in snapshot.entries.iter().rev() {
            let hint = view.by_candidate.entry(e.candidate_id.clone()).or_default();
            // The edit is code of the agent's, where a holdout's name is only a word.
            let text = if e.edit.is_empty() {
                e.lesson.clone()
            } else {
                format!("{}\n  edit: {}", e.lesson, e.edit.replace('\n', "\n  "))
            };
            if hint.lessons.len() < MAX_LESSONS
                && !hint.lessons.contains(&text)
                && !holdouts().any(|(name, _)| ledger::mentions(&e.lesson, name))
            {
                hint.lessons.push(text);
            }
        }
        view
    }

    pub fn hint_for(&self, candidate_id: &str) -> Option<&MemoryHint> {
        self.by_candidate.get(candidate_id)
    }

    pub fn is_demoted(&self, candidate_id: &str) -> bool {
        !self.policy.retry_memory
            && self
                .by_candidate
                .get(candidate_id)
                .is_some_and(|h| h.demote)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub run: String,
    pub round: u64,
    pub candidate_id: String,
    pub attempt: u64,
    /// The beam or slot.
    pub arm_id: String,
    pub reapply: bool,
    /// The change passed its gates, whether or not another arm was promoted.
    pub success: bool,
    pub lesson: String,
    /// `patch::digest` of what the arm changed. Empty for an older entry and a holdout's refusal.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub edit: String,
}

impl MemoryEntry {
    /// The entry of a finished arm's log row, of either version. Other rows have none.
    pub fn from_row(row: &Value, workload_roles: &BTreeMap<String, String>) -> Option<Self> {
        let rows = std::slice::from_ref(row);
        let row = ledger::project_v2_rows_for_learning(rows, workload_roles).pop()?;
        let outcome = row["outcome"].as_str()?;
        let success = match outcome {
            "commit" | "pass" | "passed" | "pruned" => true,
            "fail" | "reject" => false,
            _ => return None,
        };
        let mut lesson = outcome.to_owned();
        if let Some(strategy) = row["strategy"].as_str().filter(|s| !s.is_empty()) {
            write!(lesson, " [{strategy}]").ok()?;
        }
        if let Some(reason) = row["reason"].as_str() {
            let lines: Vec<_> = reason.lines().map(str::trim).collect();
            write!(lesson, ": {}", lines.join("; ")).ok()?;
        }
        for w in row["workloads"].as_array().into_iter().flatten() {
            write!(lesson, ", {}", w["name"].as_str().unwrap_or_default()).ok()?;
            for (key, axis) in [
                ("speedupPct", "speedup"),
                ("rssReductionPct", "RSS reduction"),
            ] {
                if let Some(pct) = w[key].as_f64() {
                    write!(lesson, " {axis} {pct:+.2}%").ok()?;
                }
            }
        }
        let arm = match &row["slot"] {
            Value::Null => &row["beam"],
            slot => slot,
        };
        Some(Self {
            run: row["run"].as_str()?.into(),
            round: row["round"].as_u64()?,
            candidate_id: ledger::candidate_id(&row)?.into(),
            attempt: row["attempt"].as_u64().unwrap_or(1),
            arm_id: arm.as_str().map_or_else(|| arm.to_string(), str::to_owned),
            reapply: row["stack"] == true,
            success,
            lesson: lesson.chars().take(MAX_LESSON_CHARS).collect(),
            edit: row["edit"].as_str().unwrap_or_default().into(),
        })
    }

    fn key(&self) -> (String, u64, String, u64, String, bool) {
        (
            self.run.clone(),
            self.round,
            self.candidate_id.clone(),
            self.attempt,
            self.arm_id.clone(),
            self.reapply,
        )
    }
}

/// The entries of the text, one for each key. A line that a crash cut short is skipped.
fn parse(text: &str) -> Vec<MemoryEntry> {
    let mut seen = HashSet::new();
    let entries = text.lines().filter_map(|l| serde_json::from_str(l).ok());
    entries
        .filter(|e: &MemoryEntry| seen.insert(e.key()))
        .collect()
}

/// Call before the memory is opened: to open a FIFO waits for its other end.
fn check_regular(path: &Path) -> Result<()> {
    // what else is wrong with it shows when it is opened
    if let Ok(meta) = fs::metadata(path) {
        ensure!(
            meta.is_file(),
            "--memory {} is not a regular file",
            path.display()
        );
    }
    Ok(())
}

/// The entries of all runs so far, none when there is no file yet.
pub fn load(path: &Path) -> Result<Vec<MemoryEntry>> {
    check_regular(path)?;
    let mut file = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        file => file.with_context(|| path.display().to_string())?,
    };
    file.lock_shared()?;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .with_context(|| path.display().to_string())?;
    Ok(parse(&text))
}

/// Refuses a file that a run only reads. Its own text tells, by whatever name or hard link it was
/// opened. The file is left at its start.
fn reject_sidecar(mut file: &File, path: &Path) -> Result<()> {
    #[derive(Deserialize)]
    struct Head {
        schema: String,
    }
    // the first value alone: a memory has one on each line, none with a schema
    let head = serde_json::Deserializer::from_reader(BufReader::new(file))
        .into_iter::<Head>()
        .next();
    if let Some(Ok(Head { schema })) = head {
        ensure!(
            !schema.starts_with("repo-atlas") && schema != crate::progress::SCHEMA,
            "--memory {} is a {schema} sidecar, not a memory",
            path.display()
        );
    }
    Ok(file.rewind()?)
}

/// The memory for appending. The lock ends with the file handle, also when the process dies.
fn open_locked(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    check_regular(path)?;
    let file = File::options()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
        .with_context(|| path.display().to_string())?;
    file.lock()?;
    reject_sidecar(&file, path)?;
    Ok(file)
}

/// `cut` tells that the last line has no end, as a crash leaves it.
fn write_entries<'a>(
    mut file: File,
    cut: bool,
    entries: impl IntoIterator<Item = &'a MemoryEntry>,
) -> Result<()> {
    let mut out = String::from(if cut { "\n" } else { "" });
    for e in entries {
        writeln!(out, "{}", serde_json::to_string(e)?)?;
    }
    file.write_all(out.as_bytes())?;
    Ok(file.sync_data()?)
}

/// Adds the entries whose key the file does not have, and returns how many.
pub fn append(path: &Path, entries: &[MemoryEntry]) -> Result<usize> {
    let mut file = open_locked(path)?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let mut seen: HashSet<_> = parse(&text).iter().map(MemoryEntry::key).collect();
    let new: Vec<_> = entries.iter().filter(|e| seen.insert(e.key())).collect();
    let added = new.len();
    if added > 0 {
        write_entries(file, !text.is_empty() && !text.ends_with('\n'), new)?;
    }
    Ok(added)
}

/// Adds entries that the file cannot have yet, so only its last byte is read.
pub fn append_new(path: &Path, entries: &[MemoryEntry]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut file = open_locked(path)?;
    let mut last = *b"\n";
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
    }
    write_entries(file, last != *b"\n", entries)
}

/// `--memory`, else the default file in `dir`: the v2 state root or the v1 `.atlas-harness`.
pub fn resolve_path(explicit: Option<&Path>, dir: &Path) -> Result<PathBuf> {
    match explicit {
        Some(path) => normalized(path),
        None => normalized(&dir.join(MEMORY_FILE)),
    }
}

/// The memory as it was when the run started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySnapshot {
    pub policy: MemoryPolicy,
    pub resolved_path: PathBuf,
    pub entries: Vec<MemoryEntry>,
}

impl MemorySnapshot {
    /// Reads the memory at `memory` and saves it to `file`. A resume takes the saved one: only its
    /// policy and path must match, as the run itself has added to the memory since. A run from
    /// before v0.8.0 has no snapshot and resumes without memory.
    pub fn open(file: &Path, policy: MemoryPolicy, memory: &Path, resume: bool) -> Result<Self> {
        if resume {
            if !file.exists() {
                return Ok(Self::default());
            }
            let saved: Self = serde_json::from_str(&crate::read(file)?)
                .with_context(|| file.display().to_string())?;
            ensure!(
                saved.policy == policy && saved.resolved_path == memory,
                "--resume needs the memory options the run started with ({}, enabled {}, retry-memory {})",
                saved.resolved_path.display(),
                saved.policy.enabled,
                saved.policy.retry_memory
            );
            return Ok(saved);
        }
        let entries = if policy.enabled {
            load(memory)?
        } else {
            vec![]
        };
        let snapshot = Self {
            policy,
            resolved_path: memory.to_owned(),
            entries,
        };
        crate::export::atomic(file, &serde_json::to_vec(&snapshot)?)?;
        Ok(snapshot)
    }
}

/// Whether the memory lies in `dir` or the reverse, as written or with links resolved.
fn overlaps(memory: &Path, dir: &Path) -> Result<bool> {
    let raw = |p: &Path| std::path::absolute(p).map(|p| lex_norm(&p));
    for (m, d) in [
        (raw(memory)?, raw(dir)?),
        (normalized(memory)?, normalized(dir)?),
    ] {
        if m.starts_with(&d) || d.starts_with(&m) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn reject_overlap(memory: &Path, what: &str, dir: &Path) -> Result<()> {
    ensure!(
        !overlaps(memory, dir)?,
        "--memory {} overlaps {what} {}: choose a file outside the sources",
        memory.display(),
        dir.display()
    );
    Ok(())
}

/// Call before the memory is opened for writing: a run only reads its coverage sidecar.
pub fn check_coverage(memory: &Path, coverage: Option<&Path>) -> Result<()> {
    if let Some(coverage) = coverage {
        ensure!(
            !same_file(memory, coverage)?,
            "--memory {} is the coverage sidecar {}",
            memory.display(),
            coverage.display()
        );
    }
    check_regular(memory)?;
    match File::open(memory) {
        Ok(file) => {
            file.lock_shared()?;
            reject_sidecar(&file, memory)
        }
        // what else is wrong with it shows when it is read
        Err(_) => Ok(()),
    }
}

/// Call before the baseline is collected: the memory must be no part of any v2 source. `sources` are
/// the path on the command line, which a prepared copy leaves out, and the root that is analyzed.
pub fn check_v2_path(memory: &Path, sources: &[&Path], cfg: &ConfigV2) -> Result<()> {
    for source in sources {
        reject_overlap(memory, "the source", source)?;
    }
    if let Some(dir) = &cfg.vcs.prepared_dir {
        reject_overlap(memory, "vcs.prepared_dir", dir)?;
    }
    check_coverage(memory, cfg.rsi.coverage.as_deref())?;
    let ws = &cfg.workspace;
    for (what, paths) in [
        ("workspace.external_inputs", &ws.external_inputs),
        (
            "workspace.static_generated_inputs",
            &ws.static_generated_inputs,
        ),
    ] {
        for (path, source) in paths
            .iter()
            .flat_map(|p| sources.iter().map(move |s| (p, s)))
        {
            reject_overlap(memory, what, &source.join(path))?;
        }
    }
    Ok(())
}

/// Call before the baseline is collected: `.atlas-harness` may hold the memory, but its
/// worktrees (`wt-*`) and the repository's own files may not.
pub fn check_v1_path(memory: &Path, repo: &Path) -> Result<()> {
    let state = repo.join(".atlas-harness");
    let top = repo.ancestors().find(|d| d.join(".git").exists());
    let real = normalized(memory)?;
    if let Ok(rest) = real.strip_prefix(normalized(&state)?) {
        let first = rest.components().next().map(|c| c.as_os_str());
        ensure!(
            !first.is_none_or(|dir| dir.to_string_lossy().starts_with("wt-")),
            "--memory {} lies in a worktree of the harness",
            memory.display()
        );
        return Ok(());
    }
    reject_overlap(memory, "the repository", top.unwrap_or(repo))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::temp;
    use serde_json::json;

    fn entry(run: &str, round: u64, arm: &str, success: bool) -> MemoryEntry {
        MemoryEntry {
            run: run.into(),
            round,
            candidate_id: "c".into(),
            attempt: 1,
            arm_id: arm.into(),
            reapply: false,
            success,
            lesson: format!("{run} {round} {arm}"),
            edit: String::new(),
        }
    }

    fn entry_of(round: u64, lesson: &str, edit: &str) -> MemoryEntry {
        MemoryEntry {
            lesson: lesson.into(),
            edit: edit.into(),
            ..entry("r", round, "a", false)
        }
    }

    fn roles() -> BTreeMap<String, String> {
        let role = |(n, r): (&str, &str)| (n.to_string(), r.to_string());
        [("demo", "train"), ("hidden", "holdout")].map(role).into()
    }

    const ON: MemoryPolicy = MemoryPolicy {
        enabled: true,
        retry_memory: false,
    };

    fn view(policy: MemoryPolicy, entries: &[MemoryEntry]) -> MemoryView {
        let snapshot = MemorySnapshot {
            policy,
            entries: entries.to_vec(),
            ..Default::default()
        };
        MemoryView::new(&snapshot, &roles())
    }

    #[test]
    fn appends_wait_for_the_lock_and_skip_known_keys() {
        let dir = temp("memory-append");
        let path = dir.join("state/rsi-memory.jsonl");
        assert!(load(&path).unwrap().is_empty());
        let first = [entry("r", 1, "a", false), entry("r", 1, "b", false)];
        assert_eq!(append(&path, &first).unwrap(), 2);
        assert_eq!(append(&path, &first).unwrap(), 0);
        // each part of the key makes another entry
        let mut others = vec![first[0].clone(); 6];
        others[0].run = "s".into();
        others[1].round = 2;
        others[2].candidate_id = "d".into();
        others[3].attempt = 2;
        others[4].arm_id = "z".into();
        others[5].reapply = true;
        assert_eq!(append(&path, &others).unwrap(), 6);

        // a line cut short by a crash is neither read nor continued
        let whole = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{whole}{{\"run\":\"t")).unwrap();
        assert_eq!(append(&path, &[entry("t", 1, "a", true)]).unwrap(), 1);
        assert_eq!(load(&path).unwrap().len(), 9);
        let whole = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{whole}{{\"run\":\"t")).unwrap();
        append_new(&path, &[entry("t", 2, "a", true)]).unwrap();
        append_new(&path, &[entry("t", 3, "a", true)]).unwrap();
        assert_eq!(load(&path).unwrap().len(), 11);

        let held = File::open(&path).unwrap();
        held.lock().unwrap();
        std::thread::scope(|s| {
            let writers: Vec<_> = (0..4)
                .map(|i| {
                    let path = &path;
                    s.spawn(move || append(path, &[entry("u", i, "a", true)]).unwrap())
                })
                .collect();
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert!(writers.iter().all(|w| !w.is_finished()));
            held.unlock().unwrap();
        });
        assert_eq!(load(&path).unwrap().len(), 15);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_and_not_waited_for() {
        let dir = temp("memory-fifo");
        let path = dir.join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let entries = [entry("r", 1, "a", true)];
            for result in [
                check_coverage(&path, None),
                load(&path).map(drop),
                append(&path, &entries).map(drop),
                append_new(&path, &entries),
            ] {
                tx.send(result.unwrap_err().to_string()).unwrap();
            }
        });
        for _ in 0..4 {
            let e = rx.recv_timeout(std::time::Duration::from_secs(10));
            let e = e.expect("waits for the other end of the FIFO");
            assert!(e.contains("is not a regular file"), "{e}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_failed_rounds_demote_unless_an_arm_succeeded_or_retry_is_asked() {
        let failed = [entry("r", 1, "a", false), entry("r", 1, "b", false)];
        assert_eq!(view(ON, &failed).hint_for("c").unwrap().failed_rounds, 1);
        assert!(!view(ON, &failed).is_demoted("c"));
        // the same round number of another run is another round
        let mut all = failed.to_vec();
        all.push(entry("s", 1, "a", false));
        let v = view(ON, &all);
        assert!(v.is_demoted("c") && !v.is_demoted("other"));
        assert_eq!(v.hint_for("c").unwrap().lessons[0], "s 1 a");
        let retry = MemoryPolicy {
            retry_memory: true,
            ..ON
        };
        let v = view(retry, &all);
        assert!(!v.is_demoted("c"));
        let hint = v.hint_for("c").unwrap();
        assert!(hint.demote && hint.lessons.len() == 3);
        assert!(view(MemoryPolicy::default(), &all).by_candidate.is_empty());
        all.push(entry("s", 1, "b", true));
        assert!(!view(ON, &all).is_demoted("c"));
    }

    #[test]
    fn entries_hold_training_results_only() {
        let v2 = |outcome: &str, reason: Option<&str>| {
            json!({"run":"r","round":1,"attempt":2,"candidate":{"id":"c"},"slot":"slot-0-9","stack":true,
                "identity":{},"outcome":outcome,"reason":reason,"workloads":[
                {"name":"demo","speedupPct":5.0},{"name":"hidden","speedupPct":-77.25}],
                "holdouts":[{"name":"hidden","speedupPct":-77.25}]})
        };
        let e = MemoryEntry::from_row(&v2("commit", None), &roles()).unwrap();
        assert_eq!(
            (e.arm_id.as_str(), e.attempt, e.reapply),
            ("slot-0-9", 2, true)
        );
        assert!(e.success);
        assert_eq!(e.lesson, "commit, demo speedup +5.00%");
        let raw = "holdout check failed: hidden: wall regressed by 77.25%, limit 2%";
        let e = MemoryEntry::from_row(&v2("reject", Some(raw)), &roles()).unwrap();
        assert!(!e.success);
        assert_eq!(e.lesson, "reject: holdout_regression, demo speedup +5.00%");
        let text = serde_json::to_string(&e).unwrap();
        assert!(!text.contains("hidden") && !text.contains("77.25"));

        let v1 = json!({"run":"atlas-harness/1","round":3,"beam":1,"candidate":"f","attempt":1,
            "outcome":"fail","stage":1,"reason":"tests failed\n  why","strategy":"cache"});
        let e = MemoryEntry::from_row(&v1, &roles()).unwrap();
        assert_eq!((e.candidate_id.as_str(), e.arm_id.as_str()), ("f", "1"));
        assert_eq!(e.lesson, "fail [cache]: tests failed; why");
        for outcome in ["baseline", "verify"] {
            assert_eq!(MemoryEntry::from_row(&v2(outcome, None), &roles()), None);
        }

        // what was a training workload then can be a holdout now
        let mut old = entry("r", 1, "a", false);
        old.lesson = "fail: slow, hidden speedup -77.25%".into();
        let v = view(ON, &[old, entry("r", 2, "a", false)]);
        assert_eq!(v.hint_for("c").unwrap().lessons, ["r 2 a"]);
        assert!(v.is_demoted("c"));
    }

    #[test]
    fn an_entry_has_the_edit_of_a_training_result_and_a_lesson_shows_it() {
        // the code may have the name of a holdout as a word
        let edit = "src/hidden.cc (+1 -0)\n  + int hidden = 1;";
        let row = |reason: &str| {
            json!({"run":"r","round":1,"attempt":1,"candidate":{"id":"c"},"slot":"slot-0-9",
                "identity":{},"outcome":"reject","reason":reason,"edit":edit,
                "workloads":[{"name":"demo","speedupPct":1.0}]})
        };
        let train = MemoryEntry::from_row(&row("no Runtime win at p < 0.05"), &roles()).unwrap();
        assert_eq!(train.edit, edit);
        let raw = "holdout check failed: hidden: wall regressed by 77.25%, limit 2%";
        let held = MemoryEntry::from_row(&row(raw), &roles()).unwrap();
        assert_eq!(held.edit, "");
        let text = serde_json::to_string(&held).unwrap();
        assert!(!text.contains("edit") && !text.contains("hidden"), "{text}");

        // a memory from before v0.12.0 is read and written as it was
        let old = r#"{"run":"r","round":1,"candidateId":"c","attempt":1,"armId":"a","reapply":false,"success":false,"lesson":"fail: slow"}"#;
        let e: MemoryEntry = serde_json::from_str(old).unwrap();
        assert_eq!(e, entry_of(1, "fail: slow", ""));
        assert_eq!(serde_json::to_string(&e).unwrap(), old);
        let new = serde_json::to_string(&train).unwrap();
        assert_eq!(serde_json::from_str::<MemoryEntry>(&new).unwrap(), train);

        // One lesson for each edit. Only the lesson tells of a workload that is a holdout now.
        let one = "a.cc (+1 -0)\n  + one();";
        let v = view(
            ON,
            &[
                entry_of(1, "fail: slow", one),
                entry_of(2, "fail: slow", one),
                entry_of(3, "fail: slow", edit),
                entry_of(4, "fail: slow, hidden speedup -1.00%", one),
                entry_of(5, "fail: slow", ""),
            ],
        );
        assert_eq!(
            v.hint_for("c").unwrap().lessons,
            [
                "fail: slow",
                "fail: slow\n  edit: src/hidden.cc (+1 -0)\n    + int hidden = 1;",
                "fail: slow\n  edit: a.cc (+1 -0)\n    + one();",
            ]
        );
    }

    #[test]
    fn resume_reuses_the_snapshot_and_checks_only_policy_and_path() {
        let dir = temp("memory-snapshot");
        let (file, path) = (dir.join(SNAPSHOT_FILE), dir.join(MEMORY_FILE));
        append(&path, &[entry("old", 1, "a", false)]).unwrap();
        let open = |policy, path: &Path, resume| MemorySnapshot::open(&file, policy, path, resume);
        // a run from before v0.8.0
        assert!(!open(ON, &path, true).unwrap().policy.enabled);
        let started = open(ON, &path, false).unwrap();
        assert_eq!(started.entries.len(), 1);
        let json: Value = serde_json::from_str(&crate::read(&file).unwrap()).unwrap();
        assert_eq!(
            json["policy"],
            json!({"enabled": true, "retryMemory": false})
        );
        assert_eq!(json["resolvedPath"], json!(path));
        // the run's own results do not get in the way
        append(&path, &[entry("new", 1, "a", false)]).unwrap();
        assert_eq!(open(ON, &path, true).unwrap(), started);
        assert!(open(MemoryPolicy::default(), &path, true).is_err());
        assert!(open(ON, &dir.join("other"), true).is_err());
        let off = open(MemoryPolicy::default(), &path, false).unwrap();
        assert!(off.entries.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn v1_memory_stays_out_of_worktrees_and_sources() {
        let dir = temp("memory-v1");
        let repo = dir.join("repo");
        let state = repo.join(".atlas-harness");
        for d in [".git", "src", "sub", ".atlas-harness/wt-1/src"] {
            fs::create_dir_all(repo.join(d)).unwrap();
        }
        let default = resolve_path(None, &state).unwrap();
        assert!(default.ends_with(".atlas-harness/rsi-memory.jsonl"));
        for ok in [default, state.join("shared/m.jsonl"), dir.join("m.jsonl")] {
            check_v1_path(&ok, &repo).unwrap();
        }
        for bad in [
            repo.join("m.jsonl"),
            repo.join("src/m.jsonl"),
            state.join("wt-1/m.jsonl"),
            state.join("wt-1-b0/m.jsonl"),
            state.join("runs/../wt-1/src/m.jsonl"),
            state.clone(),
        ] {
            assert!(check_v1_path(&bad, &repo).is_err(), "{}", bad.display());
        }
        // the run can be started in a folder of the repository
        assert!(check_v1_path(&repo.join("src/m.jsonl"), &repo.join("sub")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(repo.join("src"), dir.join("link")).unwrap();
            assert!(check_v1_path(&dir.join("link/m.jsonl"), &repo).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn memory_is_not_the_coverage_sidecar() {
        let dir = temp("memory-coverage");
        fs::create_dir(dir.join("sub")).unwrap();
        let coverage = dir.join("cov.json");
        fs::write(&coverage, "{}").unwrap();
        let same = [
            coverage.clone(),
            dir.join("sub/../cov.json"),
            #[cfg(unix)]
            {
                fs::hard_link(&coverage, dir.join("hard")).unwrap();
                dir.join("hard")
            },
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&coverage, dir.join("link")).unwrap();
                dir.join("link")
            },
        ];
        let mut cfg = ConfigV2::default();
        cfg.rsi.coverage = Some(coverage.clone());
        let source = dir.join("client");
        for memory in same {
            assert!(check_coverage(&memory, Some(&coverage)).is_err());
            let e = check_v2_path(&memory, &[&source], &cfg).unwrap_err();
            assert!(e.to_string().contains("is the coverage sidecar"), "{e}");
        }
        let other = dir.join("m.jsonl");
        check_v2_path(&other, &[&source], &cfg).unwrap();
        fs::write(&other, "{}").unwrap();
        check_coverage(&other, Some(&coverage)).unwrap();
        check_coverage(&coverage, None).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_hard_link_to_a_sidecar_is_no_memory() {
        let dir = temp("memory-hard-link");
        let (coverage, memory) = (dir.join("cov.json"), dir.join("m.jsonl"));
        let mut cfg = ConfigV2::default();
        cfg.rsi.coverage = Some(coverage.clone());
        for text in [
            r#"{"schema":"repo-atlas-coverage/1","symbols":[]}"#,
            "{\n  \"symbols\": [],\n  \"schema\": \"repo-atlas-coverage/1\"\n}\n",
            r#"{"schema":"repo-atlas-metrics/1"}"#,
            r#"{"schema":"atlas-harness-progress/1","runId":"r1","event":"run_start"}"#,
        ] {
            fs::write(&coverage, text).unwrap();
            fs::hard_link(&coverage, &memory).unwrap();
            assert!(check_coverage(&memory, Some(&coverage)).is_err());
            assert!(check_v2_path(&memory, &[&dir.join("client")], &cfg).is_err());
            // the text alone tells
            let new = [entry("r", 1, "a", false)];
            for refused in [
                check_coverage(&memory, None),
                append(&memory, &new).map(drop),
                append_new(&memory, &new),
            ] {
                let e = refused.unwrap_err().to_string();
                assert!(e.contains("sidecar, not a memory"), "{e}");
            }
            assert_eq!(fs::read_to_string(&coverage).unwrap(), text);
            fs::remove_file(&memory).unwrap();
        }
        append(&memory, &[entry("r", 1, "a", false)]).unwrap();
        check_coverage(&memory, Some(&coverage)).unwrap();
        assert_eq!(load(&memory).unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn v2_memory_stays_out_of_every_source() {
        let dir = temp("memory-v2");
        let source = dir.join("client");
        fs::create_dir_all(&source).unwrap();
        let mut cfg = ConfigV2::default();
        cfg.vcs.prepared_dir = Some(dir.join("prepared"));
        cfg.workspace.external_inputs = vec!["../ext".into()];
        cfg.workspace.static_generated_inputs = vec!["../generated".into()];
        let default = resolve_path(None, &dir.join("state")).unwrap();
        let cli = dir.join("cli");
        let sources = [cli.as_path(), source.as_path()];
        check_v2_path(&default, &sources, &cfg).unwrap();
        for bad in [
            "cli",
            "client",
            "prepared",
            "ext",
            "generated",
            "state/../client/a",
        ] {
            let err = check_v2_path(&dir.join(bad).join("m.jsonl"), &sources, &cfg);
            assert!(err.unwrap_err().to_string().contains("overlaps"), "{bad}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
