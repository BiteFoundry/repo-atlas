//! The loop: a git worktree of the repository, and for each candidate the agent, the gates, and a
//! commit or a rollback. Every attempt is one line of `.atlas-harness/log.jsonl`.

use crate::context::{Pack, pack};
use crate::gate::{self, Before, Gate, NO_BENCH, shell};
use crate::triage::{Candidate, candidates};
use crate::{Mode, RunArgs, cpp, load_atlas};
use anyhow::{Context as _, Error};
use atlas_model::Atlas;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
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
    let stamp = now();
    let (wt, branch) = (
        state.join(format!("wt-{stamp}")),
        format!("atlas-harness/{stamp}"),
    );
    let mut add = Command::new("git");
    add.current_dir(&repo)
        .args(["worktree", "add", "-q", "-b", &branch])
        .arg(&wt)
        .arg("HEAD");
    gate::run(&mut add).map_err(Error::msg)?;
    let submodules = submodule_paths(&wt)?;
    a.queue.exclude_prefix.extend_from_slice(&submodules);
    let mut gate = Gate {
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

    let base_file = state.join("base.json");
    let mut base = match &a.atlas {
        Some(path) => {
            // base.json is the atlas of the last commit: what repo-atlas update compares with
            fs::copy(path, &base_file).with_context(|| path.display().to_string())?;
            load_atlas(path)?
        }
        None => gate.snapshot(&base_file).map_err(Error::msg)?,
    };
    gate.cpp = cpp::is_cpp(&base);
    let git = |args: &[&str]| gate.git(args).map_err(Error::msg);
    let queue = candidates(
        &base,
        &a.queue,
        sidecar.as_ref(),
        &a.readonly_prefix,
        a.target.as_deref(),
    )?;
    let log_file = state.join("log.jsonl");
    let mut log = File::options().create(true).append(true).open(&log_file)?;
    let prompt_file = state.join("prompt.md");
    let mut committed = 0;
    for cand in &queue {
        // an earlier commit may have removed the function; its lines are read from the new atlas
        let Some(pack) = pack(&base, &wt, cand, sidecar.as_ref())? else {
            continue;
        };
        let before = if perf {
            Some(gate.before().map_err(Error::msg)?)
        } else {
            None
        };
        let mut feedback = String::new();
        for attempt in 1..=a.max_attempts {
            let started = Instant::now();
            fs::write(
                &prompt_file,
                format!(
                    "{}{}{feedback}",
                    task(&gate, cand, before.as_ref()),
                    pack.text
                ),
            )?;
            let mut agent = shell(&a.agent_cmd);
            agent.current_dir(&wt).stdin(File::open(&prompt_file)?);
            agent
                .status()
                .with_context(|| format!("--agent-cmd {}", a.agent_cmd))?;

            let mut entry = json!({"ts": now(), "candidate": cand.id, "kind": cand.kind,
                "mode": a.queue.mode.name(), "attempt": attempt,
                "selectedTests": pack.tests.len()});
            let result = verify(&gate, &base, &pack, before.as_ref(), &mut entry);
            let stop = match result {
                Ok(head) => {
                    let message = format!("atlas-harness({}): {}", a.queue.mode.name(), cand.id);
                    git(&["commit", "-q", "-m", &message])?;
                    entry["outcome"] = json!("commit");
                    entry["commit"] = json!(git(&["rev-parse", "HEAD"])?.trim());
                    // the next candidate is read from, and compared with, the atlas of this commit
                    base = head;
                    fs::copy(state.join("head.json"), &base_file)?;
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
        // what was not committed goes, files git does not track included
        git(&["reset", "-q", "--hard"])?;
        git(&["clean", "-q", "-fd"])?;
        if wt.join(".gitmodules").is_file() {
            git(&[
                "submodule",
                "foreach",
                "--recursive",
                r#"git reset -q --hard "$sha1" && git clean -q -fd"#,
            ])?;
        }
    }
    println!(
        "{committed} of {} candidates committed on branch {branch} ({}); log: {}",
        queue.len(),
        wt.display(),
        log_file.display()
    );
    Ok(())
}
