//! The loop: a git worktree of the repository, and for each candidate the agent, the gates, and a
//! commit or a rollback. Every attempt is one line of `.atlas-harness/log.jsonl`, with the `run` (the
//! worktree's branch) it belongs to: what `--resume` continues and `report` sums up.

use crate::config::{self, Config, Objective};
use crate::context::{Pack, pack, pack_with_ledger};
use crate::gate::{self, Before, Gate, NO_BENCH, shell};
use crate::triage::{Candidate, candidates, rsi_candidates};
use crate::{Mode, Queue, RunArgs, agent, cpp, ledger, load_atlas, report};
use anyhow::{Context as _, Error};
use atlas_engine::MetricsSidecar;
use atlas_model::Atlas;
use serde_json::{Value, json};
use std::collections::HashSet;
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
    gate.stage0().map_err(|e| (0, e))?;
    let ran_all_tests = gate.stage1(base, &pack.tests).map_err(|e| (1, e))?;
    if let Some(before) = before {
        let bench = gate.stage2(before).map_err(|e| (2, e))?;
        entry["bench"] = json!(bench);
        (bench.verdict(a.min_speedup_pct, a.max_rss_pct)).map_err(|e| (2, e))?;
    }
    let strict = a.queue.mode == Mode::Struct;
    let head_file = gate.state.join("head.json");
    let (head, violations) = gate
        .stage3(base, &head_file, strict, ran_all_tests)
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
fn rollback(gate: &Gate) -> anyhow::Result<()> {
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
        state: &state,
        target_dir: a
            .target_dir
            .as_deref()
            .map(std::path::absolute)
            .transpose()?,
        args: &a,
        cpp: false,
    };

    let base = initial_atlas(&gate, &base_file)?;
    gate.cpp = cpp::is_cpp(&base);
    let queue = pending_candidates(&a, &base, sidecar.as_ref(), &earlier, &branch)?;
    let committed = run_queue(
        &gate,
        base,
        &base_file,
        &queue,
        sidecar.as_ref(),
        &branch,
        &log_file,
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
            load_atlas(base_file)
        }
        Some(path) => {
            // base.json is the atlas of the last commit: what repo-atlas update compares with
            fs::copy(path, base_file).with_context(|| path.display().to_string())?;
            load_atlas(path)
        }
        None => gate.snapshot(base_file).map_err(Error::msg),
    }
}

fn pending_candidates(
    a: &RunArgs,
    base: &Atlas,
    sidecar: Option<&MetricsSidecar>,
    earlier: &[Value],
    branch: &str,
) -> anyhow::Result<Vec<Candidate>> {
    let mut queue = candidates(
        base,
        &a.queue,
        sidecar,
        &a.readonly_prefix,
        a.target.as_deref(),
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

fn run_agent(gate: &Gate, agent_cmd: &str, on_stdin: bool, prompt: &str) -> anyhow::Result<()> {
    let prompt_file = gate.state.join("prompt.md");
    fs::write(&prompt_file, prompt)?;
    let mut agent = shell(agent_cmd);
    agent.current_dir(gate.wt).stdin(if on_stdin {
        Stdio::from(File::open(prompt_file)?)
    } else {
        Stdio::null()
    });
    agent
        .status()
        .with_context(|| format!("agent command {agent_cmd}"))?;
    Ok(())
}

fn run_queue(
    gate: &Gate,
    mut base: Atlas,
    base_file: &Path,
    queue: &[Candidate],
    sidecar: Option<&MetricsSidecar>,
    branch: &str,
    log_file: &Path,
) -> anyhow::Result<usize> {
    let a = gate.args;
    let (agent_cmd, on_stdin) = agent::command(a, gate.state, gate.wt)?;
    let guide = if agent::has_mcp(a.agent) {
        agent::MCP_GUIDE
    } else {
        ""
    };
    let mut log = File::options().create(true).append(true).open(log_file)?;
    let mut committed = 0;
    for cand in queue {
        // an earlier commit may have removed the function; its lines are read from the new atlas
        let Some(pack) = pack(&base, gate.wt, cand, sidecar)? else {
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
            run_agent(
                gate,
                &agent_cmd,
                on_stdin,
                &format!(
                    "{}{}{guide}{feedback}",
                    task(gate, cand, before.as_ref()),
                    pack.text
                ),
            )?;

            let mut entry = json!({"ts": now(), "run": branch, "candidate": cand.id, "kind": cand.kind,
                "mode": a.queue.mode.name(), "attempt": attempt,
                "selectedTests": pack.tests.len()});
            let result = verify(gate, &base, &pack, before.as_ref(), &mut entry);
            let stop = match result {
                Ok(head) => {
                    commit(gate, cand, &mut entry)?;
                    // the next candidate is read from, and compared with, the atlas of this commit
                    base = head;
                    fs::copy(gate.state.join("head.json"), base_file)?;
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

pub fn run_rsi(mut a: RunArgs, cfg: Config) -> anyhow::Result<()> {
    if cfg!(windows) && matches!(cfg.target.objective, Objective::Memory | Objective::Pareto) {
        anyhow::bail!("peak RSS requires Linux/macOS or WSL2");
    }
    let repo = std::path::absolute(&a.repo)?;
    let root = repo.join(".atlas-harness");
    let corpus = a.corpus.clone().unwrap_or_else(|| root.join("corpus"));
    let log_file = root.join("log.jsonl");
    let (earlier, branch) = if a.resume {
        let rows = report::rows(&fs::read_to_string(&log_file).unwrap_or_default());
        let branch = ledger::last_run_for_kind(&rows, true)
            .context(NO_RESUME)?
            .to_owned();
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
    let control = if a.resume {
        anyhow::ensure!(
            wt.is_dir() && base_file.is_file() && Gate::control_bin_exe(&state).is_file(),
            NO_RESUME
        );
        for w in &cfg.workloads {
            let golden = state.join("baseline").join(format!("{}.out", w.name));
            anyhow::ensure!(
                golden.is_file(),
                "missing Round-0 baseline: {}",
                golden.display()
            );
        }
        state.join("control-bin")
    } else {
        add_worktree(&repo, &branch, &wt)?;
        Gate::freeze_control_bin(&state, a.control_bin.as_deref()).map_err(Error::msg)?
    };
    let submodules = submodule_paths(&wt)?;
    a.queue.exclude_prefix.extend_from_slice(&submodules);
    let mut gate = Gate {
        control_bin_dir: Some(control),
        submodules: &submodules,
        wt: &wt,
        state: &state,
        target_dir: a
            .target_dir
            .as_deref()
            .map(std::path::absolute)
            .transpose()?,
        args: &a,
        cpp: false,
    };
    let resumed_base = if a.resume {
        // A missing worktree .git file would otherwise let reset/clean reach the parent repo.
        let current = gate
            .git(&["branch", "--show-current"])
            .map_err(Error::msg)?;
        anyhow::ensure!(current.trim() == branch, NO_RESUME);
        Some(initial_atlas(&gate, &base_file)?)
    } else {
        None
    };
    let release = gate.build_rsi_release(&cfg.build).map_err(Error::msg)?;
    fs::copy(release, &before)?;
    let mut base = if let Some(base) = resumed_base {
        base
    } else {
        gate.capture_rsi_baselines(&cfg, &corpus, &before)
            .map_err(Error::msg)?;
        initial_atlas(&gate, &base_file)?
    };
    gate.cpp = cpp::is_cpp(&base);
    let reprofile = || {
        gate.run_rsi_profile(&cfg, &corpus, &before)
            .map_err(Error::msg)
    };
    if !a.resume {
        reprofile()?;
    }
    let mut resume = ledger::resume_round_state(&earlier, &branch, cfg.target.max_attempts);
    let mut committed = earlier
        .iter()
        .filter(|r| r["run"] == branch && r["outcome"] == "commit")
        .count();
    let profile = cfg.profile.cpu_cmd.is_some() || cfg.profile.mem_cmd.is_some();
    let metrics = state.join("metrics.json");
    let mut log = File::options().create(true).append(true).open(&log_file)?;
    for round in resume.start_round..=cfg.target.max_rounds {
        if profile {
            let head = gate.git(&["rev-parse", "HEAD"]).map_err(Error::msg)?;
            let recorded = fs::read_to_string(state.join("metrics.head")).unwrap_or_default();
            if !metrics.is_file() || recorded.trim() != head.trim() {
                reprofile()?;
            }
        }
        let mut queue = a.queue.clone();
        if metrics.is_file() {
            queue.metrics = Some(metrics.clone());
        }
        let sidecar = queue.sidecar()?;
        let rows = report::rows(&crate::read(&log_file)?);
        let current = RsiRound {
            gate: &gate,
            cfg: &cfg,
            corpus: &corpus,
            branch: &branch,
            round,
            sidecar,
            rows,
        };
        let round_commits = resume.round_commits;
        let pending = current.candidates(&base, queue, std::mem::take(&mut resume))?;
        let added;
        (base, added) = current.run_queue(base, pending, &mut log)?;
        committed += added;
        if round_commits + added == 0 {
            break;
        }
        if round < cfg.target.max_rounds && profile {
            reprofile()?;
        }
    }
    println!(
        "{committed} committed on branch {branch} ({}); log: {}",
        wt.display(),
        log_file.display()
    );
    Ok(())
}

struct RsiRound<'a> {
    gate: &'a Gate<'a>,
    cfg: &'a Config,
    corpus: &'a Path,
    branch: &'a str,
    round: u32,
    sidecar: Option<MetricsSidecar>,
    rows: Vec<Value>,
}

impl RsiRound<'_> {
    fn candidates(
        &self,
        base: &Atlas,
        mut queue: Queue,
        resume: ledger::RoundResume,
    ) -> anyhow::Result<Vec<(Candidate, u32)>> {
        let a = self.gate.args;
        let target = &self.cfg.target;
        let exhausted = ledger::exhausted(&self.rows, self.branch, target.max_attempts);
        let mut skip = resume.completed_in_round;
        let mut pending = Vec::new();
        let pick = |queue: &Queue, skip: &HashSet<String>, id: Option<&str>| {
            rsi_candidates(
                base,
                queue,
                target.objective,
                self.sidecar.as_ref(),
                &a.readonly_prefix,
                &exhausted,
                skip,
                id,
            )
        };
        if let Some((id, attempt)) = resume.interrupted {
            if base.base.functions.iter().any(|f| f.id == id) {
                pending.extend(
                    pick(&a.queue, &skip, Some(&id))?
                        .into_iter()
                        .map(|c| (c, attempt + 1)),
                );
            }
            skip.insert(id);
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

    fn verify(
        &self,
        base: &Atlas,
        pack: &Pack,
        entry: &mut Value,
    ) -> Result<(Atlas, PathBuf), (u8, String)> {
        let gate = self.gate;
        gate.stage0().map_err(|e| (0, e))?;
        let ran_all = gate.stage1(base, &pack.tests).map_err(|e| (1, e))?;
        let after = gate
            .build_rsi_release(&self.cfg.build)
            .map_err(|e| (2, e))?;
        let (workloads, verdict) = gate
            .verify_rsi_stage2(
                self.cfg,
                self.corpus,
                &config::before_bin(gate.state),
                &after,
            )
            .map_err(|e| (2, e))?;
        entry["workloads"] = json!(workloads);
        verdict.map_err(|e| (2, e))?;
        let (head, violations) = gate
            .stage3(base, &gate.state.join("head.json"), false, ran_all)
            .map_err(|e| (3, e))?;
        entry["violations"] = json!(violations);
        Ok((head, after))
    }

    fn run_queue(
        mut self,
        mut base: Atlas,
        queue: Vec<(Candidate, u32)>,
        log: &mut File,
    ) -> anyhow::Result<(Atlas, usize)> {
        let gate = self.gate;
        let a = gate.args;
        let control = Gate::control_bin_exe(gate.state);
        let (cmd, stdin) = agent::command_with_control(a, gate.state, gate.wt, Some(&control))?;
        let guide = if agent::has_mcp(a.agent) {
            agent::MCP_GUIDE
        } else {
            ""
        };
        let mut added = 0;
        for (mut cand, start_attempt) in queue {
            let Some(f) = base.base.functions.iter().find(|f| f.id == cand.id) else {
                continue;
            };
            cand.file.clone_from(&f.file);
            let ledger = ledger::prompt_section(&self.rows, self.branch, &cand.id, &cand.file);
            let Some(pack) =
                pack_with_ledger(&base, gate.wt, &cand, self.sidecar.as_ref(), &ledger)?
            else {
                continue;
            };
            let task = task_rsi(self.cfg, &cand);
            let mut feedback = String::new();
            for attempt in start_attempt..=self.cfg.target.max_attempts {
                let started = Instant::now();
                run_agent(
                    gate,
                    &cmd,
                    stdin,
                    &format!("{task}{}{guide}{feedback}", pack.text),
                )?;
                let mut entry = json!({"ts": now(), "run": self.branch, "round": self.round,
                    "candidate": cand.id, "kind": cand.kind, "mode": a.queue.mode.name(),
                    "file": cand.file, "fnHash": f.hash, "objective": self.cfg.target.objective,
                    "attempt": attempt, "selectedTests": pack.tests.len()});
                let result = self.verify(&base, &pack, &mut entry);
                match &result {
                    Ok(_) => {
                        entry["diffStat"] =
                            json!(gate.staged_diff_shortstat().map_err(Error::msg)?);
                        commit(gate, &cand, &mut entry)?;
                    }
                    Err((stage, reason)) => {
                        entry["outcome"] = json!("fail");
                        entry["stage"] = json!(stage);
                        entry["reason"] = json!(reason);
                        feedback = format!(
                            "\n\n## The previous attempt failed\n\nYour changes are still in the folder. Fix this:\n\n{reason}\n"
                        );
                    }
                }
                entry["seconds"] = json!(started.elapsed().as_secs_f64());
                writeln!(log, "{entry}")?;
                self.rows.push(entry);
                match result {
                    Ok((head, after)) => {
                        base = head;
                        fs::copy(gate.state.join("head.json"), gate.state.join("base.json"))?;
                        fs::copy(after, config::before_bin(gate.state))?;
                        added += 1;
                        break;
                    }
                    Err((3, _)) => break,
                    Err(_) => {}
                }
            }
            rollback(gate)?;
        }
        Ok((base, added))
    }
}

fn task_rsi(cfg: &Config, cand: &Candidate) -> String {
    let g = &cfg.gate;
    let workloads = cfg
        .workloads
        .iter()
        .map(|w| format!("- `{}`: `{}`", w.name, w.cmd))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Optimize `{}` in {} for the {:?} objective. Edit the current worktree and do not commit. \
         Keep all tests passing and match the Round-0 output byte-for-byte for every workload. \
         At least one workload must win on the requested axis (either for Pareto) at p < 0.05. \
         Minimum speedup {}%, minimum peak RSS reduction {}%. No workload may regress by more \
         than {}% in runtime or {}% in peak RSS when measured. \
         Focus on code executed by these workloads; the harness runs tests, oracle checks, and \
         A/B benchmarks after you exit.\n\nWorkloads:\n{workloads}\n\n",
        cand.id,
        cand.file,
        cfg.target.objective,
        g.min_speedup_pct,
        g.min_rss_reduction_pct,
        g.max_speed_regression_pct,
        g.max_rss_regression_pct
    )
}
