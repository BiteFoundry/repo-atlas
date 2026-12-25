//! The loop: a git worktree of the repository, and for each candidate the agent, the gates, and a
//! commit or a rollback. Every attempt is one line of `.atlas-harness/log.jsonl`, with the `run` (the
//! worktree's branch) it belongs to: what `--resume` continues and `report` sums up.

use crate::agent::{self, AgentOptions};
use crate::beam;
use crate::config::{self, Config};
use crate::context::{Pack, pack_with_memory_with_coverage};
use crate::gate::{self, Before, Gate, NO_BENCH, shell};
use crate::measure::{self, HOLDOUT_FAILED, Stage2Verdict, WorkloadBench};
use crate::memory::{self, MemoryPolicy};
use crate::progress::{self, Attempt, ProgressWriter};
use crate::triage::{
    self, Candidate, ScopeFilter, TriageScope, candidates_with_coverage, rsi_candidates,
};
use crate::workspace::{self, Learning};
use crate::{Mode, Queue, RunArgs, cpp, ledger, load_atlas, report};
use anyhow::{Context as _, Error};
use atlas_engine::{CoverageSidecar, MetricsSidecar};
use atlas_model::Atlas;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    (SystemTime::now().duration_since(UNIX_EPOCH)).map_or(0, |d| d.as_secs())
}

/// What the agent is asked to do, above the context pack.
fn task(gate: &Gate, cand: &Candidate, before: Option<&Before>) -> String {
    let a = gate.args;
    let Candidate {
        id,
        kind,
        reason,
        file,
        ..
    } = cand;
    let goal = match a.queue.mode {
        Mode::Struct => format!(
            "Refactor the function `{id}` in {file}. It was found as {kind} ({reason}). Its behaviour \
             stays the same and every test still passes. The calls between the functions that \
             stay are kept as they are: extract, inline, move and rename, but do not drop or add \
             a call between existing functions."
        ),
        Mode::Perf => format!(
            "Make the function `{id}` in {file} faster. It was found as {kind} ({reason}). Its \
             behaviour stays the same and every test still passes. The change is kept when the \
             benchmark gets at least {}% faster.",
            a.min_speedup_pct
        ),
    };
    let benchmark = match before {
        Some(Before::Binary(bin, _)) if gate.cpp => format!(
            "\nBenchmark: {} {}",
            a.build_dir.join(bin).display(),
            a.bench_args
        ),
        Some(Before::Binary(bin, _)) => format!(
            "\nBenchmark: cargo build --release --bin {bin}, then {bin} {}",
            a.bench_args
        ),
        Some(Before::Number(cmd, _)) => format!("\nBenchmark: {cmd}"),
        Some(Before::Gbench(cmd, _)) => format!("\nBenchmark: {cmd} --benchmark_repetitions=9"),
        None => String::new(),
    };
    format!("{goal} Edit the files in the current folder and do not commit.{benchmark}\n\n")
}

/// Stages 0 to 3 of what the agent left in the worktree. The new atlas, or the stage that failed
/// and why. What was measured goes into `entry` either way.
fn verify(
    gate: &Gate,
    base: &Atlas,
    pack: &Pack,
    before: Option<&Before>,
    entry: &mut Value,
) -> Result<Atlas, (u8, String)> {
    let a = gate.args;
    let changed = gate.stage0().map_err(|e| (0, e))?;
    let ran_all_tests = gate.stage1(base, &pack.tests).map_err(|e| (1, e))?;
    if let Some(before) = before {
        let bench = gate.stage2(before).map_err(|e| (2, e))?;
        entry["bench"] = json!(bench);
        (bench.verdict(a.min_speedup_pct, a.max_rss_pct)).map_err(|e| (2, e))?;
    }
    let strict = a.queue.mode == Mode::Struct;
    let head_file = gate.state.join("head.json");
    let (head, violations) = gate
        .stage3(base, &head_file, &changed, strict, ran_all_tests)
        .map_err(|e| (3, e))?;
    entry["violations"] = json!(violations);
    Ok(head)
}

fn submodule_paths(wt: &Path) -> anyhow::Result<Vec<String>> {
    if !wt.join(".gitmodules").is_file() {
        return Ok(Vec::new());
    }
    let out = Command::new("git")
        .current_dir(wt)
        .args([
            "config",
            "-z",
            "--file",
            ".gitmodules",
            "--get-regexp",
            r"^submodule\..*\.path$",
        ])
        .output()?;
    // git config returns 1 when the file contains no matching keys.
    anyhow::ensure!(
        out.status.success() || out.status.code() == Some(1) && out.stderr.is_empty(),
        "git config .gitmodules: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?
        .split_terminator('\0')
        .filter_map(|pair| pair.split_once('\n').map(|(_, path)| path.to_owned()))
        .collect())
}

/// What was not committed goes, files git does not track included.
pub fn rollback(gate: &Gate) -> anyhow::Result<()> {
    let git = |args: &[&str]| gate.git(args).map_err(Error::msg);
    git(&["reset", "-q", "--hard"])?;
    git(&["clean", "-q", "-fd"])?;
    if gate.wt.join(".gitmodules").is_file() {
        git(&[
            "submodule",
            "foreach",
            "--recursive",
            r#"git reset -q --hard "$sha1" && git clean -q -fd"#,
        ])?;
    }
    Ok(())
}

const NO_RESUME: &str = "재개할 이전 실행이 없습니다";

fn add_worktree(repo: &Path, branch: &str, wt: &Path) -> anyhow::Result<()> {
    let mut add = Command::new("git");
    add.current_dir(repo)
        .args(["worktree", "add", "-q", "-b", branch])
        .arg(wt)
        .arg("HEAD");
    gate::run(&mut add).map_err(Error::msg)?;
    Ok(())
}

fn prepare_worktree(
    repo: &Path,
    state: &Path,
    log_file: &Path,
    base_file: &Path,
    resume: bool,
) -> anyhow::Result<(Vec<Value>, String, PathBuf)> {
    // Legacy runs share a base.json and never resume a per-run RSI worktree.
    let earlier = if resume {
        report::rows(&fs::read_to_string(log_file).unwrap_or_default())
    } else {
        Vec::new()
    };
    let branch = match ledger::last_run_for_kind(&earlier, false) {
        Some(run) => run.to_owned(),
        None if resume => anyhow::bail!(NO_RESUME),
        None => format!("atlas-harness/{}", now()),
    };
    let stamp = branch.trim_start_matches("atlas-harness/");
    let wt = state.join(format!("wt-{stamp}"));
    if resume {
        anyhow::ensure!(wt.is_dir() && base_file.is_file(), NO_RESUME);
    } else {
        add_worktree(repo, &branch, &wt)?;
    }
    Ok((earlier, branch, wt))
}

pub fn run(mut a: RunArgs) -> anyhow::Result<()> {
    let perf = a.queue.mode == Mode::Perf;
    anyhow::ensure!(
        !perf || a.bench_bin.is_some() || a.bench_cmd.is_some() || a.gbench.is_some(),
        NO_BENCH
    );
    let sidecar = a.queue.sidecar()?;
    let coverage = a.queue.coverage_sidecar()?;
    let (sidecar, coverage) = (sidecar.as_ref(), coverage.as_ref());
    let repo = std::path::absolute(&a.repo)?;
    // the harness's folder ignores itself, so the repository's own status stays clean
    let state = repo.join(".atlas-harness");
    fs::create_dir_all(&state)?;
    fs::write(state.join(".gitignore"), "*\n")?;
    let (log_file, base_file) = (state.join("log.jsonl"), state.join("base.json"));
    let (earlier, branch, wt) = prepare_worktree(&repo, &state, &log_file, &base_file, a.resume)?;
    let submodules = submodule_paths(&wt)?;
    a.queue.exclude_prefix.extend_from_slice(&submodules);
    let mut gate = Gate {
        control_bin_dir: None,
        submodules: &submodules,
        wt: &wt,
        run_state: &state,
        state: &state,
        target_dir: a
            .target_dir
            .as_deref()
            .map(std::path::absolute)
            .transpose()?,
        args: &a,
        cpp: cpp_language(&a.atlas_cmd),
    };

    let base = initial_atlas(&gate, &base_file)?;
    gate.start_reports(&base, !a.resume && a.atlas.is_none())
        .map_err(Error::msg)?;
    gate.cpp = cpp::is_cpp(&base);
    let queue = pending_candidates(&a, &base, sidecar, coverage, &earlier, &branch)?;
    let committed = run_queue(
        &gate, base, &base_file, &queue, sidecar, coverage, &branch, &log_file,
    )?;
    println!(
        "{committed} of {} candidates committed on branch {branch} ({}); log: {}",
        queue.len(),
        wt.display(),
        log_file.display()
    );
    Ok(())
}

fn initial_atlas(gate: &Gate, base_file: &Path) -> anyhow::Result<Atlas> {
    match &gate.args.atlas {
        _ if gate.args.resume => {
            // what the interrupted attempt left; base.json is the atlas of the run's last commit
            rollback(gate)?;
            let base = load_atlas(base_file)?;
            gate.check_base(&base)?;
            Ok(base)
        }
        Some(path) => {
            // base.json is the atlas of the last commit: what repo-atlas update compares with
            if atlas_model::binary::is_abin(path) {
                let base = load_atlas(path)?;
                gate.check_base(&base)?;
                crate::export::StagedTemp::from_writer(base_file, |w| {
                    atlas_model::json::write(w, &base, 4)?;
                    w.write_all(b"\n")
                })?
                .commit(base_file)?;
                Ok(base)
            } else {
                // Stage a streaming copy first and load from that exact temp file so memory and
                // disk bytes cannot diverge even if `path` is concurrently replaced.
                let staged = crate::export::StagedTemp::from_copy(path, base_file)?;
                let base = crate::load_atlas_with_cache_hint(staged.path(), Some(path))?;
                gate.check_base(&base)?;
                staged.commit(base_file)?;
                Ok(base)
            }
        }
        None => gate.snapshot(base_file).map_err(Error::msg),
    }
}

fn pending_candidates(
    a: &RunArgs,
    base: &Atlas,
    sidecar: Option<&MetricsSidecar>,
    coverage: Option<&CoverageSidecar>,
    earlier: &[Value],
    branch: &str,
) -> anyhow::Result<Vec<Candidate>> {
    let mut queue = candidates_with_coverage(
        base,
        &a.queue,
        sidecar,
        &a.readonly_prefix,
        a.target.as_deref(),
        coverage,
    )?;
    // a resumed run leaves out what it committed, what stage 3 ended and what used up its attempts
    let done: HashSet<&str> = (earlier.iter())
        .filter(|e| {
            e["run"] == branch
                && (e["outcome"] == "commit"
                    || e["stage"] == 3
                    || e["attempt"].as_u64() >= Some(a.max_attempts.into()))
        })
        .filter_map(|e| e["candidate"].as_str())
        .collect();
    queue.retain(|c| !done.contains(c.id.as_str()));
    Ok(queue)
}

/// Absolute, as the agent's MCP server needs it: the agent runs in the worktree, not here.
fn abs_path(p: Option<&Path>) -> std::io::Result<Option<PathBuf>> {
    p.map(std::path::absolute).transpose()
}

/// The agent's command, its MCP server reading the sidecars of this run. `profiled` is the metrics
/// file a round writes itself: when it is there, it is the one, and `--metrics` otherwise.
fn agent_command(
    gate: &Gate,
    control: Option<&Path>,
    profiled: Option<PathBuf>,
) -> std::io::Result<(String, bool)> {
    let queue = &gate.args.queue;
    let metrics = match profiled.filter(|p| p.is_file()) {
        Some(p) => Some(p),
        None => abs_path(queue.metrics.as_deref())?,
    };
    let coverage = abs_path(queue.coverage.as_deref())?;
    let opts = AgentOptions {
        // v1 leaves the agent's output on the terminal, where JSON lines are of no use
        stream_json: false,
        metrics: metrics.as_deref(),
        coverage: coverage.as_deref(),
    };
    let base = gate.state.join("base.json");
    agent::command_with_options(
        gate.args, gate.state, gate.wt, control, &base, gate.state, false, opts,
    )
}

fn run_agent(gate: &Gate, agent_cmd: &str, on_stdin: bool, prompt: &str) -> anyhow::Result<()> {
    let prompt_file = gate.state.join("prompt.md");
    fs::write(&prompt_file, prompt)?;
    let mut agent = shell(agent_cmd);
    if gate.state != gate.run_state
        && let Some(target) = &gate.target_dir
    {
        agent.env("CARGO_TARGET_DIR", target);
    }
    agent.current_dir(gate.wt).stdin(if on_stdin {
        Stdio::from(File::open(prompt_file)?)
    } else {
        Stdio::null()
    });
    let status = agent
        .status()
        .with_context(|| format!("agent command {agent_cmd}"))?;
    anyhow::ensure!(status.success(), "agent command exited with {status}");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_queue(
    gate: &Gate,
    mut base: Atlas,
    base_file: &Path,
    queue: &[Candidate],
    sidecar: Option<&MetricsSidecar>,
    coverage: Option<&CoverageSidecar>,
    branch: &str,
    log_file: &Path,
) -> anyhow::Result<usize> {
    let a = gate.args;
    let (agent_cmd, on_stdin) = agent_command(gate, None, None)?;
    let guide = if agent::has_mcp(a.agent) {
        agent::MCP_GUIDE
    } else {
        ""
    };
    let mut log = File::options().create(true).append(true).open(log_file)?;
    let mut committed = 0;
    for cand in queue {
        // an earlier commit may have removed the function; its lines are read from the new atlas
        let Some(pack) =
            pack_with_memory_with_coverage(&base, gate.wt, cand, sidecar, None, "", &[], coverage)?
        else {
            continue;
        };
        let before = if a.queue.mode == Mode::Perf {
            Some(gate.before().map_err(Error::msg)?)
        } else {
            None
        };
        let mut feedback = String::new();
        for attempt in 1..=a.max_attempts {
            let started = Instant::now();
            let agent_result = run_agent(
                gate,
                &agent_cmd,
                on_stdin,
                &format!(
                    "{}{}{guide}{feedback}",
                    task(gate, cand, before.as_ref()),
                    pack.text
                ),
            );

            let mut entry = json!({"ts": now(), "run": branch, "candidate": cand.id, "kind": cand.kind,
                "mode": a.queue.mode.name(), "attempt": attempt,
                "selectedTests": pack.tests.len()});
            let result = agent_result
                .map_err(|e| (0, e.to_string()))
                .and_then(|()| verify(gate, &base, &pack, before.as_ref(), &mut entry));
            let stop = match result {
                Ok(head) => {
                    commit(gate, cand, &mut entry)?;
                    // the next candidate is read from, and compared with, the atlas of this commit
                    base = head;
                    fs::copy(gate.state.join("head.json"), base_file)?;
                    gate.promote_report(gate.state)?;
                    committed += 1;
                    true
                }
                Err((stage, reason)) => {
                    entry["outcome"] = json!("fail");
                    entry["stage"] = json!(stage);
                    entry["reason"] = json!(reason);
                    feedback = format!(
                        "\n\n## The previous attempt failed\n\nYour changes are still in the \
                         folder. Fix this:\n\n{reason}\n"
                    );
                    stage == 3
                }
            };
            entry["seconds"] = json!(started.elapsed().as_secs_f64());
            writeln!(log, "{entry}")?;
            if stop {
                break;
            }
        }
        rollback(gate)?;
    }
    Ok(committed)
}

fn commit(gate: &Gate, cand: &Candidate, entry: &mut Value) -> anyhow::Result<()> {
    let git = |args: &[&str]| gate.git(args).map_err(Error::msg);
    let message = format!(
        "atlas-harness({}): {}",
        gate.args.queue.mode.name(),
        cand.id
    );
    git(&["commit", "-q", "-m", &message])?;
    entry["outcome"] = json!("commit");
    entry["commit"] = json!(git(&["rev-parse", "HEAD"])?.trim());
    Ok(())
}

fn active_run(root: &Path, rows: &[Value]) -> anyhow::Result<String> {
    let last = ledger::last_run_for_kind(rows, true);
    if let Ok(name) = fs::read_to_string(root.join("runs/latest-rsi")) {
        let branch = name.trim();
        if let Some(stamp) = branch
            .strip_prefix("atlas-harness/")
            .and_then(|s| s.parse::<u64>().ok())
        {
            let state = root.join("runs").join(stamp.to_string());
            let wt = root.join(format!("wt-{stamp}"));
            if wt.join(".git").is_file()
                && Gate::control_bin_exe(&state).is_file()
                && (state.join("beam/batch.json").is_file()
                    || !rows.iter().any(|r| r["run"] == branch)
                    || Some(stamp) > last.and_then(|b| b.rsplit('/').next()?.parse().ok()))
                && gate::run(
                    Command::new("git")
                        .current_dir(wt)
                        .args(["branch", "--show-current"]),
                )
                .is_ok_and(|b| b.trim() == branch)
            {
                return Ok(branch.into());
            }
        }
    }
    Ok(last.context(NO_RESUME)?.into())
}

pub fn head_sha(gate: &Gate) -> anyhow::Result<String> {
    Ok(gate
        .git(&["rev-parse", "HEAD"])
        .map_err(Error::msg)?
        .trim()
        .into())
}

fn save_before(state: &Path, bin: &Path, source_wt: &Path) -> anyhow::Result<()> {
    fs::copy(bin, config::before_bin(state))?;
    fs::write(
        state.join("before.wt"),
        format!("{}\n", source_wt.display()),
    )?;
    Ok(())
}

pub fn publish(gate: &Gate, head: &Path, after: &Path, source_wt: &Path) -> anyhow::Result<()> {
    fs::copy(head, gate.run_state.join("base.json"))?;
    gate.promote_report(head.parent().context("missing state folder")?)?;
    save_before(gate.run_state, after, source_wt)?;
    fs::write(gate.run_state.join("base.head"), head_sha(gate)?)?;
    Ok(())
}

fn cpp_language(cmd: &str) -> bool {
    let mut words = cmd.split_whitespace();
    while let Some(word) = words.next() {
        let lang = if word == "--lang" {
            words.next()
        } else {
            word.strip_prefix("--lang=")
        };
        if lang
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "c" | "cpp" | "c++" | "cxx"))
        {
            return true;
        }
    }
    false
}

pub fn run_rsi(a: RunArgs, cfg: Config) -> anyhow::Result<()> {
    let progress = OnceCell::new();
    let result = rsi_loop(a, cfg, &progress);
    if let Some(p) = progress.get() {
        p.run_end(result.as_ref().map_or("error", |reason| reason));
    }
    result.map(drop)
}

/// Runs the rounds and says why they ended. `progress` is filled in once the options are checked.
fn rsi_loop(
    mut a: RunArgs,
    mut cfg: Config,
    progress: &OnceCell<ProgressWriter>,
) -> anyhow::Result<&'static str> {
    // The roles of all workloads, whichever of them this run selects.
    let roles: BTreeMap<_, _> = cfg
        .workloads
        .iter()
        .map(|w| (w.name.clone(), w.holdout))
        .collect();
    config::select_train_workloads(&mut cfg.workloads, &a.workload)?;
    measure::check_rss_platform(cfg!(windows), cfg.target.objective, &cfg.workloads)
        .map_err(Error::msg)?;
    let repo = std::path::absolute(&a.repo)?;
    let root = repo.join(".atlas-harness");
    let policy = MemoryPolicy {
        enabled: !a.memory.no_memory,
        retry_memory: a.retry_memory,
    };
    let memory_file = memory::resolve_path(a.memory.memory.as_deref(), &root)?;
    if policy.enabled {
        memory::check_v1_path(&memory_file, &repo)?;
        memory::check_coverage(&memory_file, a.queue.coverage.as_deref())?;
    }
    let corpus = a.corpus.clone().unwrap_or_else(|| root.join("corpus"));
    let log_file = root.join("log.jsonl");
    progress::check_ledger(&log_file)?;
    let (earlier, branch) = if a.resume {
        let rows = report::rows(&fs::read_to_string(&log_file).unwrap_or_default());
        let branch = active_run(&root, &rows)?;
        (rows, branch)
    } else {
        fs::create_dir_all(&root)?;
        fs::write(root.join(".gitignore"), "*\n")?;
        (Vec::new(), format!("atlas-harness/{}", now()))
    };
    let stamp = branch.trim_start_matches("atlas-harness/");
    let wt = root.join(format!("wt-{stamp}"));
    let state = root.join("runs").join(stamp);
    let base_file = state.join("base.json");
    let before = config::before_bin(&state);
    let roles_file = state.join("workloads.json");
    let selected_file = state.join("workload-selection.json");
    let selected: BTreeSet<String> = a.workload.iter().cloned().collect();
    let coverage = a.queue.coverage_sidecar()?;
    // C and C++ build in a folder of the run.
    let cpp_target = |given: Option<PathBuf>| {
        given.map_or_else(|| state.join("target"), |p| p.join(format!("run-{stamp}")))
    };
    let open_progress = || {
        let Some(path) = &a.progress_jsonl else {
            return Ok(());
        };
        let given = [
            &a.config,
            &a.control_bin,
            &a.atlas,
            &a.queue.metrics,
            &a.queue.coverage,
        ];
        // `.atlas-harness`, or a part of it, may be a link that leads out of the repository.
        let mut forbidden = vec![
            repo.clone(),
            root.clone(),
            root.join(".gitignore"),
            log_file.clone(),
            root.join("runs"),
            root.join("runs/latest-rsi"),
            wt.clone(),
            corpus.clone(),
            memory_file.clone(),
        ];
        // The repository may be given by one of its folders.
        let real = config::normalized(&repo)?;
        let top = real.ancestors().find(|d| d.join(".git").exists());
        forbidden.extend(top.map(Path::to_owned));
        // The arms of an interrupted batch too, which may have been wider.
        let saved = fs::read_dir(state.join("beam")).map_or(0, Iterator::count);
        let arms = cfg.target.beam_width.max(saved);
        let target = a.target_dir.as_deref().map(std::path::absolute);
        let target = target.transpose()?;
        forbidden.extend(target.clone());
        // The language may not be known before there is a worktree.
        for (cpp, target_dir) in [
            (false, target.clone()),
            (true, Some(cpp_target(target.clone()))),
        ] {
            let gate = Gate {
                control_bin_dir: None,
                submodules: &[],
                wt: &wt,
                run_state: &state,
                state: &state,
                target_dir,
                args: &a,
                cpp,
            };
            forbidden.extend(beam::build_outputs(&gate, &cfg.build, arms));
        }
        forbidden.extend(given.into_iter().flatten().cloned());
        let writer = ProgressWriter::open(path, &branch, a.resume, &forbidden)?;
        progress.get_or_init(|| writer);
        anyhow::Ok(())
    };
    let control = if a.resume {
        anyhow::ensure!(
            wt.join(".git").is_file() && Gate::control_bin_exe(&state).is_file(),
            NO_RESUME
        );
        let saved: BTreeSet<String> = if selected_file.is_file() {
            serde_json::from_slice(&fs::read(&selected_file)?)?
        } else {
            BTreeSet::new()
        };
        anyhow::ensure!(
            saved == selected,
            "--resume needs the --workload options the run started with: {saved:?}"
        );
        let mut pinned: BTreeMap<String, bool> = if roles_file.is_file() {
            serde_json::from_slice(&fs::read(&roles_file)?)?
        } else {
            let mut legacy = BTreeMap::new();
            for entry in fs::read_dir(state.join("baseline"))? {
                let path = entry?.path();
                if path.is_file() && path.extension().is_some_and(|ext| ext == "out") {
                    legacy.insert(
                        path.file_stem().unwrap().to_string_lossy().into_owned(),
                        false,
                    );
                }
            }
            fs::write(&roles_file, serde_json::to_vec(&legacy)?)?;
            legacy
        };
        for (name, holdout) in &pinned {
            anyhow::ensure!(
                roles.get(name).copied().unwrap_or(false) == *holdout,
                "cannot change workload role or drop a holdout on resume: {name}; start a new run"
            );
        }
        for w in &cfg.workloads {
            let golden = state.join("baseline").join(format!("{}.out", w.name));
            anyhow::ensure!(
                golden.is_file(),
                "missing Round-0 baseline: {}",
                golden.display()
            );
        }
        if roles.keys().any(|k| !pinned.contains_key(k)) {
            pinned.extend(roles.clone());
            fs::write(&roles_file, serde_json::to_vec(&pinned)?)?;
        }
        open_progress()?;
        state.join("control-bin")
    } else {
        open_progress()?;
        add_worktree(&repo, &branch, &wt)?;
        let control = Gate::freeze_control_bin(&state, a.control_bin.as_deref());
        if !selected.is_empty() {
            fs::write(&selected_file, serde_json::to_vec(&selected)?)?;
        }
        control.map_err(Error::msg)?
    };
    let learning = Learning::open(&state, policy, memory_file, a.resume, &cfg.workloads)?;
    // What an interrupted run logged last may not be in the memory yet.
    let own = earlier.iter().filter(|r| r["run"] == branch).cloned();
    learning.remember(&own.collect::<Vec<_>>())?;
    let setup = Gate {
        control_bin_dir: Some(control),
        submodules: &[],
        wt: &wt,
        run_state: &state,
        state: &state,
        target_dir: a
            .target_dir
            .as_deref()
            .map(std::path::absolute)
            .transpose()?,
        args: &a,
        cpp: false,
    };
    if a.resume {
        // A missing worktree .git file would otherwise let reset/clean reach the parent repo.
        let current = setup
            .git(&["branch", "--show-current"])
            .map_err(Error::msg)?;
        anyhow::ensure!(current.trim() == branch, NO_RESUME);
        rollback(&setup)?;
    }
    let sha = head_sha(&setup)?;
    let marker = state.join("base.head");
    let marker_matches = a.resume && fs::read_to_string(&marker).is_ok_and(|s| s.trim() == sha);
    // An interrupted publish can leave a partial atlas for a different HEAD.
    let saved = if marker_matches {
        let base = load_atlas(&base_file)?;
        setup.check_base(&base)?;
        Some(base)
    } else if !a.resume && a.atlas.is_some() {
        Some(initial_atlas(&setup, &base_file)?)
    } else {
        None
    };
    let hint = saved.as_ref().map(cpp::is_cpp).or_else(|| {
        if a.resume && base_file.is_file() {
            atlas_model::header::read_repo_only(&base_file)
                .ok()
                .map(|r| r.lang().is_c_family())
        } else {
            None
        }
    });
    let cmake = wt.join("CMakeLists.txt").is_file();
    let cdb = ["compile_commands.json", "build/compile_commands.json"]
        .into_iter()
        .find(|p| wt.join(p).is_file());
    let cpp = if let Some(cpp) = hint {
        cpp
    } else if let Some(path) = &a.atlas {
        atlas_model::header::read_repo_only(path)
            .with_context(|| path.display().to_string())?
            .lang()
            .is_c_family()
    } else {
        cpp_language(&a.atlas_cmd)
            || cfg.build.compile_commands.is_some()
            || (!wt.join("Cargo.toml").is_file() && (cmake || cdb.is_some()))
    };
    let mut target_dir = setup.target_dir;
    let control_bin_dir = setup.control_bin_dir;
    let submodules = submodule_paths(&wt)?;
    a.queue.exclude_prefix.extend_from_slice(&submodules);
    if cpp {
        target_dir = Some(cpp_target(target_dir));
        if cfg.build.build_dir.is_none() {
            if !cmake
                && cfg.build.compile_commands.is_none()
                && let Some(path) = cdb
            {
                a.compile_commands = Some(path.into());
                cfg.build.build_dir = Some(a.build_dir.to_string_lossy().into_owned());
            } else {
                a.build_dir = config::CPP_BUILD_DIR.into();
            }
        }
    }
    let mut gate = Gate {
        target_dir,
        args: &a,
        submodules: &submodules,
        cpp,
        wt: &wt,
        state: &state,
        run_state: &state,
        control_bin_dir,
    };
    gate.ensure_submodules().map_err(Error::msg)?;
    let release = gate.build_rsi_release(&cfg.build).map_err(Error::msg)?;
    save_before(&state, &release, &wt)?;
    if !a.resume {
        fs::copy(&release, config::round0_bin(&state))?;
        fs::write(state.join("round0.head"), &sha)?;
        gate.capture_rsi_baselines(&cfg, &corpus, &before)
            .map_err(Error::msg)?;
        fs::write(&roles_file, serde_json::to_vec(&roles)?)?;
    }
    let built = saved.is_none();
    let mut base = match saved {
        Some(base) => base,
        None => gate.snapshot(&base_file).map_err(Error::msg)?,
    };
    gate.start_reports(&base, built).map_err(Error::msg)?;
    fs::write(marker, sha)?;
    if !a.resume {
        fs::write(root.join("runs/latest-rsi"), &branch)?;
    }
    gate.cpp = cpp::is_cpp(&base);
    let roots_file = state.join("metrics.roots");
    let roots_hash = |roots: &[String]| workspace::sha(json!(roots).to_string().as_bytes());
    let roots = roots_hash(&cfg.profile.effective_roots());
    let reprofile = || {
        gate.run_rsi_profile(&cfg, &corpus, &before)
            .map_err(Error::msg)?;
        anyhow::Ok(fs::write(&roots_file, &roots)?)
    };
    if !a.resume {
        reprofile()?;
    }
    let mut resume = ledger::resume_round_state(&earlier, &branch, cfg.target.max_attempts);
    let mut slots = beam::Slots::open(&gate)?;
    let mut batch = beam::Batch::load(&gate)?;
    let start_metrics = state.join("round-start-metrics.json");
    let start_marker = state.join("round-start-metrics.round");
    let previous = state.join("metrics.prev.json");
    let saved_round: u32 = fs::read_to_string(&start_marker)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let latest_round = saved_round.max(batch.as_ref().map_or(0, |b| b.round));
    if latest_round > resume.start_round {
        resume = ledger::RoundResume {
            start_round: latest_round,
            ..Default::default()
        };
    }
    let profile = !cfg.profile.cpu_cmd.is_empty() || !cfg.profile.mem_cmd.is_empty();
    let metrics = state.join("metrics.json");
    let progress = progress.get();
    let mut stop = "max_rounds";
    let mut log = File::options().create(true).append(true).open(&log_file)?;
    for round in resume.start_round..=cfg.target.max_rounds {
        if profile {
            let head = gate.git(&["rev-parse", "HEAD"]).map_err(Error::msg)?;
            let recorded = fs::read_to_string(state.join("metrics.head")).unwrap_or_default();
            // A run from before v0.8.0 did not record its roots.
            let profiled = fs::read_to_string(&roots_file).unwrap_or_else(|_| roots_hash(&[]));
            if !metrics.is_file() || recorded.trim() != head.trim() || profiled != roots {
                reprofile()?;
            }
        }
        let mut queue = a.queue.clone();
        if metrics.is_file() {
            if saved_round != round {
                fs::copy(&metrics, &start_metrics)?;
                fs::write(&start_marker, round.to_string())?;
            }
            queue.metrics = Some(metrics.clone());
        }
        let sidecar = queue.sidecar()?;
        let rows = report::rows(&crate::read(&log_file)?);
        let mut current = RsiRound {
            gate: &gate,
            cfg: &cfg,
            corpus: &corpus,
            branch: &branch,
            round,
            sidecar,
            prev_sidecar: if previous.is_file() {
                Some(MetricsSidecar::from_json(&crate::read(&previous)?).map_err(Error::msg)?)
            } else {
                None
            },
            rows,
            log: &mut log,
            learning: &learning,
            coverage: coverage.as_ref(),
            progress,
        };
        let resumed = batch.is_some();
        if let Some(active) = batch.take() {
            if let Some(p) = progress {
                p.round_start(round, active.arms());
            }
            active.resume(&mut current, &mut base, &mut slots)?;
            resume = ledger::resume_round_state(&current.rows, &branch, a.max_attempts);
        }
        let pending = current.candidates(&base, queue, std::mem::take(&mut resume))?;
        if let Some(p) = progress.filter(|_| !resumed) {
            p.round_start(round, pending.len());
        }
        if cfg.target.beam_width > 1 {
            beam::run(&mut current, &mut base, &mut slots, pending)?;
        } else {
            current.run_queue(&mut base, pending)?;
        }
        let wins = current
            .rows
            .iter()
            .filter(|r| r["run"] == branch && r["round"] == round && r["outcome"] == "commit")
            .count();
        if let Some(p) = progress {
            p.round_end(round, wins);
        }
        if wins == 0 {
            stop = "no_winner";
            break;
        }
        if round < cfg.target.max_rounds && profile {
            if start_metrics.is_file() {
                fs::copy(&start_metrics, &previous)?;
            }
            reprofile()?;
        }
    }
    slots.cleanup()?;
    let rows = report::rows(&crate::read(&log_file)?);
    let committed = rows
        .iter()
        .filter(|r| r["run"] == branch && r["outcome"] == "commit")
        .count();
    println!(
        "{committed} committed on branch {branch} ({}); log: {}",
        wt.display(),
        log_file.display()
    );
    if cfg.gate.final_verify && committed > 0 {
        if let Some(p) = progress {
            p.final_verify_start();
        }
        let verified = final_verify(gate, &cfg, &corpus, &branch, &rows, &mut log);
        if let Some(p) = progress {
            p.final_verify_done(verified.as_ref().map_or(Some(false), |passed| *passed));
        }
        verified?;
    }
    Ok(stop)
}

/// Whether the run's result was reproduced. None when there was nothing to check.
fn final_verify(
    gate: Gate,
    cfg: &Config,
    corpus: &Path,
    branch: &str,
    rows: &[Value],
    log: &mut File,
) -> anyhow::Result<Option<bool>> {
    let baseline = config::round0_bin(gate.state);
    let initial = gate.state.join("round0.head");
    anyhow::ensure!(
        baseline.is_file() && initial.is_file(),
        "final_verify requires Round-0 baseline binary and round0.head; start a new run"
    );
    let initial = fs::read_to_string(initial)?;
    let head = head_sha(&gate)?;
    if head == initial.trim() {
        return Ok(None);
    }
    let fp = config::verify_fingerprint(cfg, corpus);
    let latest = rows
        .iter()
        .rev()
        .find(|r| r["run"] == branch && r["outcome"] == "verify");
    if let Some(row) = latest.filter(|r| r["toCommit"] == head && r["verifyConfig"] == fp) {
        let last = rows.iter().rev().find(|r| r["run"] == branch);
        if last.is_some_and(|r| r["outcome"] != "verify") {
            // Attempts since then promoted nothing. The run ends with its verification again.
            let mut again = row.clone();
            again["ts"] = json!(now());
            writeln!(log, "{again}")?;
        }
        return verify_summary(row);
    }

    let target = gate.state.join("final-verify-target");
    if target.exists() {
        if let Some(user) = &gate.target_dir {
            let resolved = |p: &Path| p.canonicalize().unwrap_or_else(|_| beam::lex_norm(p));
            anyhow::ensure!(
                !resolved(user).starts_with(resolved(&target)),
                "final_verify requires --target-dir outside {}",
                target.display()
            );
        }
        fs::remove_dir_all(&target)?;
    }
    fs::create_dir_all(&target)?;
    let gate = Gate {
        target_dir: Some(target.clone()),
        ..gate
    };
    anyhow::ensure!(
        beam::lex_norm(&gate.release_bin(&cfg.build)).starts_with(beam::lex_norm(&target)),
        "final_verify requires release_bin to resolve inside {{target_dir}} for an isolated clean rebuild"
    );
    let bin = gate.build_rsi_release(&cfg.build).map_err(Error::msg)?;
    let started = Instant::now();
    let bench = gate
        .verify_rsi_final(cfg, corpus, &baseline, &bin)
        .map_err(Error::msg)?;
    let (failure, reason) = match bench.verdict {
        Stage2Verdict::Pass => (None, String::new()),
        Stage2Verdict::TrainThreshold(r) => (Some("threshold"), r),
        Stage2Verdict::Oracle(r) => (Some("oracle"), r),
        Stage2Verdict::TrainRegression(r) => (Some("regression"), r),
        Stage2Verdict::Holdout => (Some("holdout"), HOLDOUT_FAILED.into()),
    };
    let mut row = json!({
        "ts":now(),"run":branch,"round":0,"candidate":"final_verify","kind":"final_verify",
        "mode":gate.args.queue.mode.name(),"objective":cfg.target.objective,"outcome":"verify",
        "fromCommit":initial.trim(),"toCommit":head,"verifyConfig":fp,"reproduced":failure.is_none(),
        "failureKind":failure,"reason":reason,"workloads":bench.workloads,"seconds":started.elapsed().as_secs_f64()
    });
    if !bench.holdouts.is_empty() {
        row["holdouts"] = json!(bench.holdouts);
    }
    writeln!(log, "{row}")?;
    verify_summary(&row)
}

fn verify_summary(row: &Value) -> anyhow::Result<Option<bool>> {
    let reproduced = row["reproduced"] == true;
    if reproduced {
        println!("final_verify: reproduced");
    } else {
        let reason = row["reason"].as_str().unwrap_or_default();
        println!("final_verify: NOT reproduced ({reason})");
        anyhow::ensure!(row["failureKind"] == "threshold", "{reason}");
    }
    Ok(Some(reproduced))
}

pub struct RsiRound<'a> {
    pub gate: &'a Gate<'a>,
    pub cfg: &'a Config,
    corpus: &'a Path,
    pub branch: &'a str,
    pub round: u32,
    sidecar: Option<MetricsSidecar>,
    prev_sidecar: Option<MetricsSidecar>,
    pub rows: Vec<Value>,
    log: &'a mut File,
    learning: &'a Learning,
    coverage: Option<&'a CoverageSidecar>,
    progress: Option<&'a ProgressWriter>,
}

impl RsiRound<'_> {
    /// Tells the progress of an attempt of the job `id`, which a beam or the main worktree has.
    pub fn tell(&self, id: &Value, attempt: u32, event: impl FnOnce(&ProgressWriter, &Attempt)) {
        if let Some(progress) = self.progress {
            let beam = id["beam"].as_u64();
            let attempt = Attempt {
                round: self.round,
                attempt,
                slot: &beam.map_or("main".into(), |i| format!("b{i}")),
                candidate: id["candidate"].as_str().unwrap_or_default(),
            };
            event(progress, &attempt);
        }
    }

    /// Tells that an attempt ended as the row logged last says.
    fn tell_done(&self, id: &Value, attempt: u32) {
        if let Some(row) = self.rows.last() {
            self.tell(id, attempt, |p, a| {
                p.attempt_done(a, row, self.learning.roles());
                if let Some(sha) = row["commit"].as_str() {
                    p.candidate_promote(a, sha);
                }
            });
        }
    }

    pub fn scope(&self) -> TriageScope {
        let t = &self.cfg.target;
        triage::run_scope(&t.seed, t.seed_direction, t.seed_depth, &t.include_prefix)
    }

    fn candidates(
        &self,
        base: &Atlas,
        mut queue: Queue,
        resume: ledger::RoundResume,
    ) -> anyhow::Result<Vec<(Candidate, u32)>> {
        let a = self.gate.args;
        let target = &self.cfg.target;
        let scope = self.scope();
        let exhausted = ledger::exhausted(&self.rows, self.branch, target.max_attempts);
        let mut skip = resume.completed_in_round;
        let mut pending = Vec::new();
        let pick = |queue: &Queue, skip: &HashSet<String>, id: Option<&str>| {
            triage::rsi_candidates_scoped_with_memory_with_coverage(
                base,
                queue,
                target.objective,
                self.sidecar.as_ref(),
                &a.readonly_prefix,
                &exhausted,
                skip,
                id,
                target.scope,
                self.gate.wt,
                &scope,
                Some(&self.learning.memory),
                None,
                self.coverage,
            )
        };
        if let Some((id, attempt)) = resume.interrupted {
            let row = self
                .rows
                .iter()
                .rev()
                .find(|r| {
                    r["run"] == self.branch && r["round"] == self.round && r["candidate"] == id
                })
                .unwrap();
            let mut cand = restore(base, self.gate.wt, row)?;
            let resolved = triage::resolve_candidate(base, &cand);
            let filter = ScopeFilter::new(base, &scope)?;
            // A candidate the scope now leaves out gives its slot back.
            let in_scope = resolved.as_ref().is_none_or(|r| filter.candidate(r));
            if let Some(resolved) = resolved.filter(|_| in_scope) {
                if cand.members.is_empty() && row["stageSeconds"].is_null() {
                    // Rebuild the original Phase 1 micro target, including its triage reason.
                    cand = rsi_candidates(
                        base,
                        &a.queue,
                        target.objective,
                        self.sidecar.as_ref(),
                        &a.readonly_prefix,
                        &exhausted,
                        &skip,
                        Some(&id),
                    )?
                    .pop()
                    .context("missing interrupted target")?;
                }
                let unchanged = row["fnHash"]
                    .as_str()
                    .is_none_or(|hash| hash == resolved.fn_hash);
                pending.push((cand, if unchanged { attempt + 1 } else { 1 }));
            }
            if in_scope {
                skip.insert(id);
            }
        }
        queue.limit = target.candidates_per_round.saturating_sub(skip.len());
        // An explicit target overrides triage filters, but cannot spend a second slot on resume.
        if queue.limit > 0 && !a.target.as_ref().is_some_and(|id| skip.contains(id)) {
            pending.extend(
                pick(&queue, &skip, a.target.as_deref())?
                    .into_iter()
                    .map(|c| (c, 1)),
            );
        }
        Ok(pending)
    }
}

fn task_rsi_macro(cfg: &Config, cand: &Candidate, strategy_hint: &str) -> String {
    format!(
        "Refactor this cluster as a whole. You may change multiple functions, data layout and structure across its members.\n{}",
        task_rsi(cfg, cand, strategy_hint)
    )
}

fn task_rsi(cfg: &Config, cand: &Candidate, strategy_hint: &str) -> String {
    let mut limits = String::new();
    if let Some(c) = &cfg.gate.complexity {
        limits.push_str("[gate.complexity] Keep changed lines within the applicable limit. Functions over a limit must not grow on that metric.\n");
        for (key, value) in [
            ("max_changed_loc", c.max_changed_loc),
            ("max_macro_changed_loc", c.max_macro_changed_loc),
            ("max_fn_lines", c.max_fn_lines.map(|n| n as usize)),
            ("max_fn_cyclomatic", c.max_fn_cyclomatic.map(|n| n as usize)),
            ("max_fn_nesting", c.max_fn_nesting.map(|n| n as usize)),
        ] {
            if let Some(v) = value {
                limits.push_str(&format!("{key} = {v}\n"));
            }
        }
    }
    let g = &cfg.gate;
    let mut workloads = cfg
        .workloads
        .iter()
        .filter(|w| !w.holdout)
        .map(|w| format!("- `{}`: `{}`", w.name, w.cmd))
        .collect::<Vec<_>>()
        .join("\n");
    if cfg.workloads.iter().any(|w| w.holdout) {
        workloads.push_str("\nAdditional unseen holdout workloads are checked for identical output and non-regression.");
    }
    format!(
        "Optimize `{}` in {} for the {:?} objective. Edit the current worktree and do not commit. \
         Keep all tests passing and match the Round-0 output byte-for-byte for every workload. \
         At least one workload must win on the requested axis (either for Pareto) at p < 0.05. \
         Minimum speedup {}%, minimum peak RSS reduction {}%. No workload may regress by more \
         than {}% in runtime or {}% in peak RSS when measured. \
         Focus on code executed by these workloads; the harness runs tests, oracle checks, and \
         A/B benchmarks after you exit.\n{limits}{strategy_hint}\nWorkloads:\n{workloads}\n\n",
        cand.id,
        cand.file,
        cfg.target.objective,
        g.min_speedup_pct,
        g.min_rss_reduction_pct,
        g.max_speed_regression_pct,
        g.max_rss_regression_pct
    )
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StageSeconds {
    pub agent: f64,
    pub stage0: f64,
    pub stage1: f64,
    pub stage2_build: f64,
    pub stage2_oracle: f64,
    pub stage2_bench: f64,
    pub stage3: f64,
}

#[derive(Default)]
pub struct PhaseAOutcome {
    pub ran_all_tests: bool,
    pub after_bin: Option<PathBuf>,
    pub changed_files: Vec<String>,
    pub changed_loc: usize,
    pub stage_seconds: StageSeconds,
    pub error: Option<(u8, String)>,
}

#[derive(Default)]
pub struct PhaseBOutcome {
    pub head: Option<Atlas>,
    pub workloads: Vec<WorkloadBench>,
    pub holdouts: Vec<WorkloadBench>,
    pub violations: Vec<Value>,
    pub stage_seconds: StageSeconds,
    pub error: Option<(u8, String, bool)>,
}

fn timed<T>(
    seconds: &mut f64,
    stage: u8,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, (u8, String)> {
    let start = Instant::now();
    let result = f();
    *seconds = start.elapsed().as_secs_f64();
    result.map_err(|e| (stage, e))
}

pub struct Job {
    pub id: Value,
    pub attempt: u32,
    pack: Pack,
    prompt: String,
    feedback: String,
}

impl Job {
    pub fn resume_feedback(&mut self, last: Option<&Value>) {
        if let Some(reason) = last.and_then(|row| row["reason"].as_str()) {
            self.feedback = format!(
                "\nPrevious attempt failed. Reapply your fix on the clean worktree.\n{reason}\n"
            );
        }
    }
}

pub fn restore(base: &Atlas, root: &Path, row: &Value) -> anyhow::Result<Candidate> {
    let id = row["candidate"]
        .as_str()
        .context("missing candidate")?
        .to_owned();
    let kind = row["kind"].as_str().unwrap_or("target").to_owned();
    let type_def = if kind == "macro_type" {
        triage::resolve_macro_type_def(base, root, &id)
    } else {
        None
    };
    let members = if kind.starts_with("macro_") {
        serde_json::from_value(row["members"].clone())?
    } else {
        Vec::new()
    };
    Ok(Candidate {
        id,
        kind,
        file: String::new(),
        line: 0,
        score: 0.,
        reason: "resumed".into(),
        commands: 0,
        tests: 0,
        members,
        type_def,
        brief: None,
    })
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Evidence {
    pub attempts_used: u32,
    pub selected_tests: usize,
    pub changed_loc: usize,
    pub stage_seconds: StageSeconds,
    pub workloads: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holdouts: Vec<WorkloadBench>,
    pub violations: Vec<Value>,
    pub diff_stat: String,
    /// `patch::digest` of the staged change, empty when nothing is staged.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub edit: String,
    pub seconds: f64,
}

impl RsiRound<'_> {
    pub fn job(
        &self,
        base: &Atlas,
        mut cand: Candidate,
        attempt: u32,
        hint: &str,
    ) -> anyhow::Result<Option<Job>> {
        let Some(r) = triage::resolve_candidate(base, &cand) else {
            return Ok(None);
        };
        cand.file.clone_from(&r.file);
        let mut id = json!({"candidate":r.id,"kind":r.kind,"file":r.file,"fnHash":r.fn_hash});
        let (mut task, history) = if cand.members.is_empty() {
            (
                task_rsi(self.cfg, &cand, hint),
                ledger::prompt_section(&self.rows, self.branch, &r.id, &r.file),
            )
        } else {
            id["members"] = json!(r.members);
            id["memberFiles"] = json!(r.member_files);
            let ids = r
                .members
                .iter()
                .chain([&r.id])
                .map(String::as_str)
                .collect::<Vec<_>>();
            let files = r
                .member_files
                .iter()
                .chain([&r.file])
                .map(String::as_str)
                .collect::<Vec<_>>();
            (
                task_rsi_macro(self.cfg, &cand, hint),
                ledger::prompt_section_for_cluster(&self.rows, self.branch, &ids, &files),
            )
        };
        if self.gate.cpp {
            task.push_str("Avoid C/C++ undefined behavior (out-of-bounds access, uninitialized reads, strict aliasing violations, memory leaks) and keep public header/ABI compatibility with callers.\n");
        }
        let (sidecar, wt) = (self.sidecar.as_ref(), self.gate.wt);
        let briefs = std::slice::from_mut(&mut cand);
        triage::attach_briefs_with_coverage(base, briefs, sidecar, Some(wt), self.coverage)?;
        let Some(pack) = pack_with_memory_with_coverage(
            base,
            wt,
            &cand,
            sidecar,
            self.prev_sidecar.as_ref(),
            &history,
            self.learning.lessons(&r.id),
            self.coverage,
        )?
        else {
            return Ok(None);
        };
        let guide = if agent::has_mcp(self.gate.args.agent) {
            agent::MCP_GUIDE
        } else {
            ""
        };
        let prompt = format!("{task}{}{guide}", pack.text);
        Ok(Some(Job {
            id,
            attempt,
            pack,
            prompt,
            feedback: String::new(),
        }))
    }

    pub fn run_phase_a(
        &self,
        gate: &Gate,
        base: &Atlas,
        job: &Job,
        run_agent_flag: bool,
    ) -> PhaseAOutcome {
        let mut out = PhaseAOutcome::default();
        let t = &mut out.stage_seconds;
        let cfg = self.cfg;
        let stage = |name| self.tell(&job.id, job.attempt, |p, a| p.attempt_stage(a, name));
        out.error = (|| {
            if run_agent_flag {
                stage("agent");
                timed(&mut t.agent, 0, || {
                    let control = Gate::control_bin_exe(gate.run_state);
                    let profiled = gate.run_state.join("metrics.json");
                    let (cmd, stdin) = agent_command(gate, Some(&control), Some(profiled))
                        .map_err(|e| e.to_string())?;
                    run_agent(
                        gate,
                        &cmd,
                        stdin,
                        &format!("{}{}", job.prompt, job.feedback),
                    )
                    .map_err(|e| e.to_string())
                })?;
            }
            stage("stage0");
            timed(&mut t.stage0, 0, || {
                if gate.state != gate.run_state {
                    beam::verify_owned_detached_worktree(&gate.args.repo, gate.wt)
                        .map_err(|e| e.to_string())?;
                }
                out.changed_files = gate.changed_paths()?;
                let limit = cfg
                    .gate
                    .complexity
                    .as_ref()
                    .and_then(|c| c.loc_limit(job.id["members"].is_array()));
                out.changed_loc = gate.check_changed_loc(limit)?;
                gate.check_build()
            })?;
            stage("stage1");
            out.ran_all_tests = timed(&mut t.stage1, 1, || {
                gate.stage1_rsi(base, &job.pack.tests, Some(&cfg.build))
            })?;
            stage("stage2_build");
            let bin = timed(&mut t.stage2_build, 2, || {
                if gate.cpp {
                    gate.verify_rsi_release(&cfg.build)
                } else {
                    gate.build_rsi_release(&cfg.build)
                }
            })?;
            stage("stage2_oracle");
            let oracle = timed(&mut t.stage2_oracle, 2, || {
                gate.verify_rsi_stage2a_oracle(cfg, self.corpus, &bin)
            });
            out.after_bin = Some(bin);
            oracle
        })()
        .err();
        out
    }

    fn run_phase_b(
        &self,
        gate: &Gate,
        base: &Atlas,
        job: &Job,
        a: &PhaseAOutcome,
    ) -> PhaseBOutcome {
        let mut out = PhaseBOutcome {
            stage_seconds: a.stage_seconds.clone(),
            ..Default::default()
        };
        let t = &mut out.stage_seconds;
        let cfg = self.cfg;
        let stage = |name| self.tell(&job.id, job.attempt, |p, a| p.attempt_stage(a, name));
        let result = (|| {
            if let Some(error) = &a.error {
                return Err(error.clone());
            }
            stage("stage2_bench");
            timed(&mut t.stage2_bench, 2, || {
                let bench = gate.verify_rsi_stage2b_with_holdouts(
                    cfg,
                    self.corpus,
                    &config::before_bin(gate.run_state),
                    a.after_bin.as_ref().unwrap(),
                )?;
                out.workloads = bench.workloads;
                out.holdouts = bench.holdouts;
                match bench.verdict {
                    Stage2Verdict::Pass => Ok(()),
                    Stage2Verdict::TrainThreshold(r)
                    | Stage2Verdict::TrainRegression(r)
                    | Stage2Verdict::Oracle(r) => Err(r),
                    Stage2Verdict::Holdout => Err(HOLDOUT_FAILED.into()),
                }
            })?;
            stage("stage3");
            timed(&mut t.stage3, 3, || {
                gate.run_extra_check(a.after_bin.as_deref())?;
                let (head, violations) = gate.stage3(
                    base,
                    &gate.state.join("head.json"),
                    &a.changed_files,
                    false,
                    a.ran_all_tests,
                )?;
                out.violations = violations;
                if let Some(lim) = &cfg.gate.complexity {
                    gate::complexity_gate(base, &head, lim)?;
                }
                out.head = Some(head);
                Ok(())
            })
        })();
        out.error = result.err().map(|(stage, reason)| {
            (
                stage,
                reason,
                stage == 3 && job.attempt < cfg.target.max_attempts,
            )
        });
        out
    }

    pub fn finish(
        &self,
        gate: &Gate,
        base: &Atlas,
        job: &Job,
        a: &PhaseAOutcome,
    ) -> anyhow::Result<(PhaseBOutcome, Evidence)> {
        let b = self.run_phase_b(gate, base, job, a);
        let t = &b.stage_seconds;
        let evidence = Evidence {
            attempts_used: job.attempt,
            selected_tests: job.pack.tests.len(),
            changed_loc: a.changed_loc,
            stage_seconds: t.clone(),
            workloads: json!(b.workloads),
            holdouts: b.holdouts.clone(),
            violations: b.violations.clone(),
            diff_stat: if b.error.is_none() {
                gate.staged_diff_shortstat().map_err(Error::msg)?
            } else {
                String::new()
            },
            edit: gate.staged_diff_digest().unwrap_or_default(),
            seconds: t.agent
                + t.stage0
                + t.stage1
                + t.stage2_build
                + t.stage2_oracle
                + t.stage2_bench
                + t.stage3,
        };
        Ok((b, evidence))
    }

    pub fn record(&mut self, id: &Value, e: &Evidence, outcome: Value) -> anyhow::Result<()> {
        let mut row = json!({
            "ts": now(), "run": self.branch, "round": self.round, "mode": self.gate.args.queue.mode.name(),
            "objective": self.cfg.target.objective, "attempt": e.attempts_used, "selectedTests": e.selected_tests,
            "workloads": e.workloads, "violations": e.violations, "diffStat": e.diff_stat,
            "stageSeconds": e.stage_seconds, "seconds": e.seconds
        });
        if !e.holdouts.is_empty() {
            row["holdouts"] = json!(e.holdouts);
        }
        if !e.edit.is_empty() {
            row["edit"] = json!(e.edit);
        }
        let fields = row.as_object_mut().unwrap();
        fields.extend(id.as_object().unwrap().clone());
        fields.extend(outcome.as_object().unwrap().clone());
        if id["members"].as_array().is_some_and(Vec::is_empty) {
            fields.remove("members");
            fields.remove("memberFiles");
        }
        writeln!(self.log, "{row}")?;
        self.learning.remember_new(std::slice::from_ref(&row))?;
        self.rows.push(row);
        self.tell_done(id, e.attempts_used);
        Ok(())
    }

    pub fn fail(
        &mut self,
        gate: &Gate,
        job: &mut Job,
        e: &Evidence,
        ran_all_tests: bool,
        (stage, reason, retryable): (u8, String, bool),
    ) -> anyhow::Result<()> {
        let mut row = json!({"outcome":"fail","stage":stage,"reason":reason});
        if retryable {
            row["retryable"] = json!(true);
        }
        self.record(&job.id, e, row)?;
        // Nothing is staged yet when the agent itself failed.
        let kept = gate.staged_diff_shortstat().unwrap_or_default();
        let kept = if kept.is_empty() {
            kept
        } else {
            format!("Kept edits in worktree:\n{kept}\n\n")
        };
        let mut hint = String::new();
        if stage == 2
            && reason != HOLDOUT_FAILED
            && let Some(train) = e.workloads.as_array().filter(|w| !w.is_empty())
        {
            let passed = if ran_all_tests || e.selected_tests > 0 {
                "Build, executed tests, and Round-0 byte-identical oracle passed."
            } else {
                "Build and Round-0 byte-identical oracle passed (no Stage 1 tests ran; full tests run at Stage 3)."
            };
            hint = format!(
                "{passed}\nYour edits remain in the worktree; you may build a second optimization step on top of this change or revert and try another approach.\nTrain measurements:\n"
            );
            for w in train {
                hint.push_str(&format!(
                    "- {} ({}): speedup {}% (p={})",
                    w["name"], w["timeMetric"], w["speedupPct"], w["pTime"]
                ));
                if !w["rssReductionPct"].is_null() {
                    hint.push_str(&format!(
                        ", RSS reduction {}% (p={})",
                        w["rssReductionPct"], w["pRss"]
                    ));
                }
                hint.push('\n');
            }
        }
        job.feedback = format!(
            "\n\n## The previous attempt failed\n\nYour changes are still in the folder. Fix this:\n\n{kept}{hint}{reason}\n"
        );
        job.attempt += 1;
        Ok(())
    }

    fn run_queue(&mut self, base: &mut Atlas, queue: Vec<(Candidate, u32)>) -> anyhow::Result<()> {
        let gate = self.gate;
        for (cand, start) in queue {
            let Some(mut job) = self.job(base, cand, start, "")? else {
                continue;
            };
            if start > 1 {
                let last = self.rows.iter().rev().find(|row| {
                    row["run"] == self.branch && row["candidate"] == job.id["candidate"]
                });
                job.resume_feedback(last);
            }
            while job.attempt <= self.cfg.target.max_attempts {
                self.tell(&job.id, job.attempt, |p, a| p.attempt_start(a));
                let a = self.run_phase_a(gate, base, &job, true);
                let (b, e) = self.finish(gate, base, &job, &a)?;
                if let Some(err) = b.error {
                    self.fail(gate, &mut job, &e, a.ran_all_tests, err)?;
                    continue;
                }
                let sha = commit_rsi(gate, &job.id, "")?;
                publish(
                    gate,
                    &gate.state.join("head.json"),
                    a.after_bin.as_ref().unwrap(),
                    gate.wt,
                )?;
                self.record(&job.id, &e, json!({"outcome":"commit","commit":sha}))?;
                *base = b.head.unwrap();
                break;
            }
            rollback(gate)?;
        }
        Ok(())
    }
}

pub fn commit_rsi(gate: &Gate, id: &Value, trailer: &str) -> anyhow::Result<String> {
    let message = format!(
        "atlas-harness({}): {}{trailer}",
        gate.args.queue.mode.name(),
        id["candidate"].as_str().unwrap()
    );
    gate.git(&["commit", "-q", "-m", &message])
        .map_err(Error::msg)?;
    head_sha(gate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{atlas, run_args, temp};

    #[test]
    fn interrupted_candidate_outside_the_scope_gives_its_slot_back() {
        let dir = temp("interrupted-scope");
        let base = atlas(
            &[("a", 1, ""), ("b", 2, ""), ("c", 3, ""), ("d", 4, "")],
            &[("a", "b", 0), ("c", "d", 0)],
            &[],
            &["a", "c"],
        );
        let sidecar = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":8},"b":{"selfPct":7},"c":{"selfPct":3},"d":{"selfPct":2}}}"#,
        )
        .unwrap();
        let args = run_args(&[]);
        let gate = Gate {
            wt: &dir,
            run_state: &dir,
            state: &dir,
            target_dir: None,
            control_bin_dir: None,
            args: &args,
            submodules: &[],
            cpp: false,
        };
        let mut log = File::create(dir.join("log")).unwrap();
        let memory = dir.join("memory.jsonl");
        let none: [config::Workload; 0] = [];
        let learning = Learning::open(&dir, Default::default(), memory, false, &none).unwrap();
        for (seed, want) in [("a", [("a", 2), ("b", 1)]), ("c", [("c", 1), ("d", 1)])] {
            let cfg: Config = toml::from_str(&format!(
                "version = 1\n[build]\nrelease_bin = 'x'\n[target]\nobjective = 'runtime'\ncandidates_per_round = 2\nseed = ['{seed}']"
            ))
            .unwrap();
            let round = RsiRound {
                gate: &gate,
                cfg: &cfg,
                corpus: &dir,
                branch: "run",
                round: 1,
                sidecar: Some(sidecar.clone()),
                prev_sidecar: None,
                rows: vec![
                    json!({"run":"run","round":1,"candidate":"a","kind":"profile","fnHash":"a","attempt":1}),
                ],
                log: &mut log,
                learning: &learning,
                coverage: None,
                progress: None,
            };
            let resume = ledger::RoundResume {
                interrupted: Some(("a".into(), 1)),
                ..Default::default()
            };
            let found = round.candidates(&base, args.queue.clone(), resume).unwrap();
            let found: Vec<_> = found.iter().map(|(c, n)| (c.id.as_str(), *n)).collect();
            assert_eq!(found, want);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn agent_command_gives_the_mcp_server_absolute_sidecars_and_a_rounds_own_metrics_first() {
        use clap::Parser as _;
        let dir = temp("agent-command-sidecars");
        let line =
            "atlas-harness run . --mode struct --agent claude --metrics m.json --coverage c.json";
        let crate::Cmd::Run(args) = crate::Cli::parse_from(line.split(' ')).command else {
            unreachable!()
        };
        let gate = Gate {
            wt: &dir,
            run_state: &dir,
            state: &dir,
            target_dir: None,
            control_bin_dir: None,
            args: &args,
            submodules: &[],
            cpp: false,
        };
        let mcp_args = |profiled: Option<PathBuf>| {
            agent_command(&gate, None, profiled).unwrap();
            let written = fs::read(dir.join("mcp-config.json")).unwrap();
            let written: Value = serde_json::from_slice(&written).unwrap();
            written["mcpServers"]["repo_atlas"]["args"].clone()
        };
        let abs = |p: &str| std::path::absolute(p).unwrap();
        let (base, profiled) = (dir.join("base.json"), dir.join("metrics.json"));
        // v1, and a round that has not profiled yet: the sidecars of the command line, absolute
        let given = json!([
            "mcp",
            base,
            "--metrics",
            abs("m.json"),
            "--coverage",
            abs("c.json")
        ]);
        assert_eq!(mcp_args(None), given);
        assert_eq!(mcp_args(Some(profiled.clone())), given);
        fs::write(&profiled, "{}").unwrap();
        let own = json!([
            "mcp",
            base,
            "--metrics",
            profiled,
            "--coverage",
            abs("c.json")
        ]);
        assert_eq!(mcp_args(Some(profiled.clone())), own);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn c_family_atlas_flags() {
        for arg in ["--lang c", "--lang=CPP", "--lang C++", "--lang=cXx"] {
            assert!(cpp_language(&format!("repo-atlas build . {arg} --no-ir")));
        }
        for arg in ["--lang rust", "--lang=cuda", "--lang", "x--lang=c"] {
            assert!(!cpp_language(arg));
        }
    }
}
