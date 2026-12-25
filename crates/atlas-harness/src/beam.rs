//! Isolated agent waves with a serial benchmark and promotion barrier.
use crate::config::{self, Objective};
use crate::gate::{self, Gate};
use crate::ratchet::{Evidence, Job, RsiRound, commit_rsi, head_sha, publish, restore, rollback};
use crate::{
    ledger, load_atlas,
    triage::{Candidate, ScopeFilter, resolve_candidate},
};
use anyhow::{Context, Error, Result, ensure};
use atlas_model::Atlas;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const STRATEGIES: &[&str] = &[
    "Strategy: reduce repeated computation.",
    "Strategy: improve locality and avoid allocations.",
    "Strategy: simplify the algorithm.",
    "Strategy: batch work across calls.",
];

/// The strategy of an arm when all arms try one candidate. None for a batch of several.
pub(crate) fn strategy_for_arm(tournament: bool, arm_index: usize) -> Option<&'static str> {
    tournament.then(|| STRATEGIES[arm_index % STRATEGIES.len()])
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    gate::run(Command::new("git").current_dir(dir).args(args)).map_err(Error::msg)
}

pub fn verify_owned_detached_worktree(repo: &Path, wt: &Path) -> Result<()> {
    ensure!(
        wt.join(".git").is_file(),
        "missing .git file in {}",
        wt.display()
    );
    let canonical = wt.canonicalize()?;
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let owned = list.split("\0\0").any(|entry| {
        let mut fields = entry.split('\0');
        fields
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .is_some_and(|p| Path::new(p).canonicalize().as_ref().ok() == Some(&canonical))
            && fields.clone().any(|s| s == "detached")
            && !fields.any(|s| s.starts_with("prunable"))
    });
    ensure!(
        owned
            && Path::new(git(wt, &["rev-parse", "--show-toplevel"])?.trim()).canonicalize()?
                == canonical,
        "refusing to reset or remove {}: expected a registered detached worktree",
        wt.display()
    );
    Ok(())
}

pub struct Slots {
    repo: PathBuf,
    paths: Vec<PathBuf>,
}

impl Slots {
    pub fn open(main: &Gate) -> Result<Self> {
        let root = main.wt.parent().unwrap();
        let repo = root.parent().unwrap().to_owned();
        let prefix = format!("{}-b", main.wt.file_name().unwrap().to_string_lossy());
        let mut paths = Vec::new();
        if main.args.resume {
            for entry in fs::read_dir(root)? {
                let wt = entry?.path();
                if wt
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .strip_prefix(&prefix)
                    .is_some_and(|i| i.parse::<usize>().is_ok())
                {
                    verify_owned_detached_worktree(&repo, &wt)?;
                    paths.push(wt);
                }
            }
        }
        Ok(Self { repo, paths })
    }

    fn reset(&mut self, main: &Gate, i: usize, sha: &str) -> Result<(PathBuf, PathBuf)> {
        let wt = arm_wt(main, i);
        let state = main.state.join(format!("beam/b{i}"));
        fs::create_dir_all(&state)?;
        if !wt.exists() {
            gate::run(
                Command::new("git")
                    .current_dir(&self.repo)
                    .args(["worktree", "add", "-q", "--detach"])
                    .arg(&wt)
                    .arg(sha),
            )
            .map_err(Error::msg)?;
            self.paths.push(wt.clone());
        }
        verify_owned_detached_worktree(&self.repo, &wt)?;
        let gate = arm(main, &wt, &state, i);
        rollback(&gate)?;
        git(&wt, &["checkout", "-q", "--detach", sha])?;
        gate.ensure_submodules().map_err(Error::msg)?;
        fs::copy(main.state.join("base.json"), state.join("base.json"))?;
        Ok((wt, state))
    }

    pub fn cleanup(&mut self) -> Result<()> {
        let mut result = Ok(());
        for wt in self.paths.drain(..) {
            if let Err(e) = verify_owned_detached_worktree(&self.repo, &wt).and_then(|()| {
                gate::run(
                    Command::new("git")
                        .current_dir(&self.repo)
                        .args(["worktree", "remove", "--force"])
                        .arg(&wt),
                )
                .map_err(Error::msg)
            }) {
                result = Err(e);
            }
        }
        result
    }
}

impl Drop for Slots {
    fn drop(&mut self) {
        if let Err(e) = self.cleanup() {
            eprintln!("{e}");
        }
    }
}

fn arm_wt(main: &Gate, i: usize) -> PathBuf {
    PathBuf::from(format!("{}-b{i}", main.wt.display()))
}

pub(crate) fn lex_norm(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            _ => out.push(component),
        }
    }
    out
}

/// The build folder of an arm, next to that of the main worktree.
fn arm_target(main: &Path, i: usize) -> PathBuf {
    PathBuf::from(format!("{}-beam-{i}", main.display()))
}

fn arm<'a>(main: &'a Gate, wt: &'a Path, state: &'a Path, i: usize) -> Gate<'a> {
    let dir = main.target_dir.as_ref().map_or_else(
        || main.wt.parent().unwrap().join(format!("target-beam-{i}")),
        |p| arm_target(p, i),
    );
    Gate {
        wt,
        state,
        target_dir: Some(dir),
        control_bin_dir: main.control_bin_dir.clone(),
        ..*main
    }
}

/// Where builds write, in the main worktree and in those of the first `arms` arms.
pub(crate) fn build_outputs(main: &Gate, build: &config::Build, arms: usize) -> Vec<PathBuf> {
    let of = |g: &Gate| {
        let target = g.target_dir.as_deref();
        let profiled = |cpu| config::resolve_channel_profile_bin(g.wt, g.state, target, build, cpu);
        let dir = g.resolved_build_dir();
        let mut paths = vec![
            // cmake writes this one, also when another is given
            dir.join("compile_commands.json"),
            dir,
            g.resolved_compile_commands(),
            g.release_bin(build),
            // workloads may run the shared one, also when both channels have their own
            config::resolve_profile_bin(g.wt, g.state, target, build),
            profiled(true),
            profiled(false),
        ];
        paths.extend(g.target_dir.clone());
        paths
    };
    let mut paths = of(main);
    for i in 0..arms {
        let state = main.state.join(format!("beam/b{i}"));
        paths.extend(of(&arm(main, &arm_wt(main, i), &state, i)));
    }
    paths
}

#[derive(Default, Serialize, Deserialize)]
pub struct Batch {
    pub round: u32,
    tournament: bool,
    assigned: Vec<Value>,
    passed: Vec<Passed>,
    winner_beam: Option<usize>,
    finalized: Vec<usize>,
    pending_stack: Option<Stack>,
}

#[derive(Serialize, Deserialize)]
struct Passed {
    beam: usize,
    sha: String,
    #[serde(default)]
    head_json: PathBuf,
    #[serde(default)]
    after_bin: PathBuf,
    /// Empty in a state file from before 0.6.0.
    #[serde(default)]
    changed_files: Vec<String>,
    #[serde(flatten)]
    evidence: Evidence,
}

impl Passed {
    fn changed_files(&self, wt: &Path) -> Result<Vec<String>> {
        if !self.changed_files.is_empty() {
            return Ok(self.changed_files.clone());
        }
        let parent = format!("{}^", self.sha);
        let args = [
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            &parent,
            &self.sha,
        ];
        let paths = git(wt, &args)?;
        Ok(paths.split_terminator('\0').map(str::to_owned).collect())
    }
}

#[derive(Serialize, Deserialize)]
struct Stack {
    beam: usize,
    parent_sha: String,
    marker: String,
    #[serde(flatten)]
    evidence: Evidence,
}

/// The weighted mean of the significant gains, each on its workload's own objective. A weight or
/// an objective comes from the maps, else from the measurement itself, else is 1 or `objective`.
pub fn score_workloads_weighted_objectives(
    workloads: &Value,
    objective: Objective,
    weights: Option<&BTreeMap<String, f64>>,
    objectives: Option<&BTreeMap<String, Objective>>,
) -> f64 {
    let (mut sum, mut total) = (0., 0.);
    for w in workloads.as_array().into_iter().flatten() {
        let name = w["name"].as_str().unwrap_or_default();
        let weight = weights.and_then(|m| m.get(name).copied());
        let weight = weight.or_else(|| w["weight"].as_f64()).unwrap_or(1.);
        let own = objectives.and_then(|m| m.get(name).copied());
        let own = own.or_else(|| Objective::deserialize(&w["objective"]).ok());
        let gain = |key: &str, p: &str| {
            if w[p].as_f64().is_some_and(|x| x < 0.05) {
                w[key].as_f64().unwrap_or_default().max(0.)
            } else {
                0.
            }
        };
        let speed = gain("speedupPct", "pTime");
        let memory = gain("rssReductionPct", "pRss");
        sum += weight
            * match own.unwrap_or(objective) {
                Objective::Runtime => speed,
                Objective::Memory => memory,
                Objective::Pareto => speed + memory,
            };
        total += weight;
    }
    if total > 0. { sum / total } else { 0. }
}

fn rank(passes: &mut [Passed], score: impl Fn(&Value) -> f64) {
    let score = |p: &Passed| score(&p.evidence.workloads);
    passes.sort_by(|a, b| {
        score(b)
            .total_cmp(&score(a))
            .then(a.evidence.changed_loc.cmp(&b.evidence.changed_loc))
            .then(a.beam.cmp(&b.beam))
    });
}

pub fn run(
    r: &mut RsiRound,
    base: &mut Atlas,
    slots: &mut Slots,
    queue: Vec<(Candidate, u32)>,
) -> Result<()> {
    let t = &r.cfg.target;
    let tournament =
        r.gate.args.target.is_some() || (t.candidates_per_round == 1 && queue.len() == 1);
    for chunk in queue.chunks(t.beam_width) {
        let mut batch = Batch {
            round: r.round,
            tournament,
            ..Default::default()
        };
        let mut jobs = Vec::new();
        let width = if tournament {
            t.beam_width
        } else {
            chunk.len()
        };
        for (i, (c, attempt)) in chunk.iter().cycle().take(width).enumerate() {
            let hint = batch.hint(i);
            if let Some(mut job) = r.job(base, c.clone(), *attempt, hint)? {
                if !hint.is_empty() {
                    job.id["strategy"] = json!(hint);
                }
                job.id["beam"] = json!(i);
                let mut assignment = job.id.clone();
                if c.members.is_empty() {
                    assignment["members"] = json!([]);
                    assignment["memberFiles"] = json!([assignment["file"]]);
                }
                batch.assigned.push(assignment);
                jobs.push(job);
            }
        }
        if !jobs.is_empty() {
            batch.run(r, base, slots, jobs)?;
        }
    }
    Ok(())
}

fn matches_arm(row: &Value, r: &RsiRound, id: &Value) -> bool {
    row["run"] == r.branch
        && row["round"] == r.round
        && ["candidate", "fnHash", "beam"]
            .iter()
            .all(|&k| row[k] == id[k])
}

impl Batch {
    /// How many candidates or strategies the batch tries.
    pub fn arms(&self) -> usize {
        self.assigned.len()
    }

    fn hint(&self, i: usize) -> &'static str {
        strategy_for_arm(self.tournament, i).unwrap_or("")
    }

    fn path(main: &Gate) -> PathBuf {
        main.state.join("beam/batch.json")
    }
    pub fn load(main: &Gate) -> Result<Option<Self>> {
        let path = Self::path(main);
        if path.exists() {
            Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
        } else {
            Ok(None)
        }
    }

    fn save(&self, main: &Gate) -> Result<()> {
        let path = Self::path(main);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(self)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    fn log(&mut self, r: &mut RsiRound, i: usize, e: &Evidence, row: Value) -> Result<()> {
        let id = self
            .assigned
            .iter()
            .find(|a| a["beam"] == i)
            .context("missing assigned beam")?;
        r.record(id, e, row)?;
        self.finalized.push(i);
        self.pending_stack = None;
        self.save(r.gate)
    }

    fn recover(&mut self, r: &mut RsiRound, sha: &str) -> Result<()> {
        let main = r.gate;
        for row in &r.rows {
            if self.assigned.iter().any(|id| matches_arm(row, r, id)) {
                let i = row["beam"].as_u64().unwrap() as usize;
                if row["outcome"] == "commit" {
                    self.winner_beam.get_or_insert(i);
                }
                if (row["outcome"] == "commit"
                    || row["outcome"] == "pruned"
                    || ledger::terminal_failure(row, r.cfg.target.max_attempts))
                    && !self.finalized.contains(&i)
                {
                    self.finalized.push(i);
                }
            }
        }
        if let Some(ps) = self.pending_stack.take()
            && !self.finalized.contains(&ps.beam)
            && ps.parent_sha != sha
            && git(main.wt, &["log", "-1", "--format=%B", "HEAD"])?
                .lines()
                .any(|l| l == format!("Atlas-Beam-Stack: {}", ps.marker))
            && !r.rows.iter().any(|row| row["commit"] == sha)
        {
            self.log(
                r,
                ps.beam,
                &ps.evidence,
                json!({"outcome":"commit","commit":sha}),
            )?;
        }
        self.passed.retain(|p| {
            git(
                main.wt,
                &["cat-file", "-e", &format!("{}^{{commit}}", p.sha)],
            )
            .is_ok()
        });
        for n in 0..self.passed.len() {
            let p = &self.passed[n];
            if !self.finalized.contains(&p.beam)
                && git(main.wt, &["merge-base", "--is-ancestor", &p.sha, "HEAD"]).is_ok()
                && !r.rows.iter().any(|row| row["commit"] == p.sha)
            {
                self.winner_beam = Some(p.beam);
                self.log(
                    r,
                    p.beam,
                    &p.evidence.clone(),
                    json!({"outcome":"commit","commit":p.sha}),
                )?;
            }
        }
        Ok(())
    }

    /// Finalizes the beams that `filter` leaves out, so none of them runs again or is promoted.
    fn drop_out_of_scope(&mut self, base: &Atlas, wt: &Path, filter: &ScopeFilter) -> Result<()> {
        for id in &self.assigned {
            let i = id["beam"].as_u64().context("missing beam")? as usize;
            if self.finalized.contains(&i)
                || resolve_candidate(base, &restore(base, wt, id)?)
                    .is_none_or(|c| filter.candidate(&c))
            {
                continue;
            }
            self.finalized.push(i);
            self.passed.retain(|p| p.beam != i);
            self.winner_beam.take_if(|w| *w == i);
        }
        Ok(())
    }

    pub fn resume(mut self, r: &mut RsiRound, base: &mut Atlas, slots: &mut Slots) -> Result<()> {
        let main = r.gate;
        let sha = head_sha(main)?;
        self.recover(r, &sha)?;
        self.drop_out_of_scope(base, main.wt, &ScopeFilter::new(base, &r.scope())?)?;
        let mut jobs = Vec::new();
        for id in &self.assigned {
            let i = id["beam"].as_u64().context("missing beam")? as usize;
            if self.finalized.contains(&i) || self.passed.iter().any(|p| p.beam == i) {
                continue;
            }
            let last = r.rows.iter().rev().find(|row| matches_arm(row, r, id));
            let attempt = last
                .and_then(|row| row["attempt"].as_u64())
                .unwrap_or_default() as u32
                + 1;
            let cand = restore(base, main.wt, id)?;
            let mut job = r
                .job(base, cand, attempt, self.hint(i))?
                .context("assigned candidate no longer resolves")?;
            job.id["beam"] = json!(i);
            job.id["fnHash"] = id["fnHash"].clone();
            if let Some(strategy) = id.get("strategy") {
                job.id["strategy"] = strategy.clone();
            }
            job.resume_feedback(last);
            jobs.push(job);
        }
        self.run(r, base, slots, jobs)
    }

    fn run(
        mut self,
        r: &mut RsiRound,
        base: &mut Atlas,
        slots: &mut Slots,
        jobs: Vec<Job>,
    ) -> Result<()> {
        let main = r.gate;
        let sha = head_sha(main)?;
        let mut owners = std::collections::HashMap::new();
        for id in &self.assigned {
            let i = id["beam"].as_u64().context("missing beam")? as usize;
            let wt = arm_wt(main, i);
            let state = main.state.join(format!("beam/b{i}"));
            let gate = arm(main, &wt, &state, i);
            let mut paths = vec![gate.release_bin(&r.cfg.build)];
            if main.cpp {
                paths.extend([gate.resolved_build_dir(), gate.resolved_compile_commands()]);
            }
            for p in &self.passed {
                if p.beam == i && !p.after_bin.as_os_str().is_empty() {
                    paths.push(p.after_bin.clone());
                }
            }
            for path in paths {
                let path = lex_norm(&path);
                ensure!(
                    *owners.entry(path.clone()).or_insert(i) == i,
                    "Beam arms share {}. Include {{target_dir}}, {{worktree}} or {{state}} in paths or use beam_width = 1",
                    path.display()
                );
            }
        }
        let mut active = Vec::new();
        for job in jobs {
            let i = job.id["beam"].as_u64().unwrap() as usize;
            let (wt, state) = slots.reset(main, i, &sha)?;
            active.push((i, wt, state, job));
        }
        self.save(main)?;
        while !active.is_empty() {
            for (.., job) in &active {
                r.tell(&job.id, job.attempt, |p, a| p.attempt_start(a));
            }
            let results = std::thread::scope(|scope| {
                let handles = active
                    .iter()
                    .map(|(i, wt, state, job)| {
                        scope.spawn(|| r.run_phase_a(&arm(main, wt, state, *i), base, job, true))
                    })
                    .collect::<Vec<_>>();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap())
                    .collect::<Vec<_>>()
            });
            for ((i, wt, state, job), a) in active.iter_mut().zip(results) {
                let gate = arm(main, wt, state, *i);
                let (b, evidence) = r.finish(&gate, base, job, &a)?;
                if let Some(err) = b.error {
                    r.fail(&gate, job, &evidence, a.ran_all_tests, err)?;
                    if job.attempt > r.cfg.target.max_attempts {
                        self.finalized.push(*i);
                    }
                } else {
                    verify_owned_detached_worktree(&slots.repo, wt)?;
                    let sha = commit_rsi(&gate, &job.id, "")?;
                    self.passed.push(Passed {
                        beam: *i,
                        sha,
                        head_json: state.join("head.json"),
                        after_bin: a.after_bin.unwrap(),
                        changed_files: a.changed_files,
                        evidence,
                    });
                }
                self.save(main)?;
            }
            active.retain(|(i, ..)| {
                !self.finalized.contains(i) && !self.passed.iter().any(|p| p.beam == *i)
            });
        }
        self.promote(r, base)?;
        fs::remove_file(Self::path(main))?;
        Ok(())
    }

    fn promote(&mut self, r: &mut RsiRound, base: &mut Atlas) -> Result<()> {
        let main = r.gate;
        let objective = r.cfg.target.objective;
        let weights = config::workload_weights(&r.cfg.workloads);
        let own = config::workload_objectives(&r.cfg.workloads);
        rank(&mut self.passed, |w| {
            score_workloads_weighted_objectives(w, objective, Some(&weights), Some(&own))
        });
        self.winner_beam = self
            .winner_beam
            .filter(|i| self.finalized.contains(i) || self.passed.iter().any(|p| p.beam == *i))
            .or_else(|| self.passed.first().map(|p| p.beam));
        let Some(w) = self.winner_beam else {
            return Ok(());
        };
        self.passed.sort_by_key(|p| p.beam != w);
        self.save(main)?;
        for n in 0..self.passed.len() {
            let p = &self.passed[n];
            let i = p.beam;
            if self.finalized.contains(&i) {
                continue;
            }
            let mut e = p.evidence.clone();
            let reason = if i == w {
                let parent = head_sha(main)?;
                git(main.wt, &["merge", "--ff-only", &p.sha])?;
                let head = &p.head_json;
                let after = &p.after_bin;
                let report = head.with_file_name(gate::CANDIDATE_REPORT);
                if head.is_file() && after.is_file() && (!main.cpp || report.is_file()) {
                    publish(main, head, after, &arm_wt(main, i))?;
                    *base = load_atlas(&main.state.join("base.json"))?;
                    None
                } else {
                    main.ensure_submodules().map_err(Error::msg)?;
                    let bin = main.build_rsi_release(&r.cfg.build).map_err(Error::msg)?;
                    let head = main.state.join("head.json");
                    let fresh = main.snapshot(&head).map_err(Error::msg)?;
                    if let Err(e) = main.check_coverage(&p.changed_files(main.wt)?) {
                        // A resumed run would take the merged commit for a promoted one.
                        git(main.wt, &["reset", "-q", "--hard", &parent])?;
                        rollback(main)?;
                        Some(e)
                    } else {
                        publish(main, &head, &bin, main.wt)?;
                        *base = fresh;
                        None
                    }
                }
            } else if self.tournament {
                Some(format!("outscored by beam {w}"))
            } else {
                let id = self.assigned.iter().find(|id| id["beam"] == i).unwrap();
                let cand = restore(base, main.wt, id)?;
                let mut job = r.job(base, cand, e.attempts_used, "")?;
                if let Some(job) = &mut job {
                    // its progress is still that of the arm
                    job.id["beam"] = json!(i);
                }
                if git(main.wt, &["cherry-pick", "--no-commit", &p.sha]).is_err() {
                    Some(format!("cherry-pick conflict with beam {w}"))
                } else if let Some(job) = job {
                    let a = r.run_phase_a(main, base, &job, false);
                    let (b, verified) = r.finish(main, base, &job, &a)?;
                    e = verified;
                    if let Some((stage, reason, _)) = b.error {
                        Some(format!("stack stage {stage}: {reason}"))
                    } else {
                        let marker = format!("{}-{}-{i}", r.round, p.sha);
                        self.pending_stack = Some(Stack {
                            beam: i,
                            parent_sha: head_sha(main)?,
                            marker: marker.clone(),
                            evidence: e.clone(),
                        });
                        self.save(main)?;
                        commit_rsi(main, id, &format!("\n\nAtlas-Beam-Stack: {marker}"))?;
                        publish(
                            main,
                            &main.state.join("head.json"),
                            a.after_bin.as_ref().unwrap(),
                            main.wt,
                        )?;
                        *base = b.head.unwrap();
                        None
                    }
                } else {
                    Some("candidate removed by earlier promotion".into())
                }
            };
            let row = if let Some(reason) = reason {
                if !self.tournament {
                    rollback(main)?;
                }
                json!({"outcome":"pruned","reason":reason})
            } else {
                json!({"outcome":"commit","commit":head_sha(main)?})
            };
            self.log(r, i, &e, row)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_arms_of_a_tournament_have_a_strategy_and_they_take_turns() {
        let n = STRATEGIES.len();
        for arm in 0..2 * n {
            assert_eq!(strategy_for_arm(true, arm), Some(STRATEGIES[arm % n]));
            assert_eq!(strategy_for_arm(false, arm), None);
        }
        assert_ne!(strategy_for_arm(true, 0), strategy_for_arm(true, 1));
        assert_eq!(strategy_for_arm(true, 0), strategy_for_arm(true, n));
    }

    #[test]
    fn relative_build_aliases_collide() {
        let root = std::env::temp_dir();
        assert_eq!(
            lex_norm(&root.join("wt-b0/../build")),
            lex_norm(&root.join("wt-b1/./../build"))
        );
    }

    #[test]
    fn ownership_requires_detached_registration_and_git_file() -> Result<()> {
        let repo = crate::fixture::temp("beam ownership");
        git(&repo, &["init", "-q"])?;
        git(
            &repo,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--no-gpg-sign",
                "--allow-empty",
                "-qm",
                "start",
            ],
        )?;
        let wt = repo.join("arm");
        git(&repo, &["worktree", "add", "-q", "--detach", "arm"])?;
        verify_owned_detached_worktree(&repo, &wt)?;
        fs::write(wt.join("draft"), "user edit")?;
        git(&wt, &["switch", "-c", "user-branch"])?;
        let mut slots = Slots {
            repo: repo.clone(),
            paths: vec![wt.clone()],
        };
        assert!(verify_owned_detached_worktree(&repo, &wt).is_err());
        assert!(slots.cleanup().is_err());
        git(&wt, &["checkout", "--detach"])?;
        fs::remove_file(wt.join(".git"))?;
        assert!(verify_owned_detached_worktree(&repo, &wt).is_err());
        slots.paths.push(wt.clone());
        drop(slots);
        assert_eq!(fs::read_to_string(wt.join("draft"))?, "user edit");
        fs::remove_dir_all(repo)?;
        Ok(())
    }

    #[test]
    fn resume_drops_beams_outside_the_scope_even_after_they_passed() -> Result<()> {
        let base = crate::fixture::atlas(
            &[("a", 1, ""), ("b", 2, ""), ("c", 3, "")],
            &[("a", "b", 0)],
            &[],
            &["a"],
        );
        let scope = crate::triage::run_scope(&["a".into()], None, None, &[]);
        let filter = ScopeFilter::new(&base, &scope)?;
        let mut batch: Batch = serde_json::from_value(json!({
            "round": 1, "tournament": false, "winner_beam": 0, "finalized": [3], "pending_stack": null,
            "assigned": (["c", "b", "c", "c"].iter().enumerate())
                .map(|(i, id)| json!({"beam": i, "candidate": id, "kind": "profile"}))
                .collect::<Vec<_>>(),
            "passed": [{"beam": 0, "sha": "0"}, {"beam": 1, "sha": "1"}, {"beam": 3, "sha": "3"}],
        }))?;
        batch.drop_out_of_scope(&base, Path::new("."), &filter)?;
        assert_eq!(batch.finalized, [3, 0, 2]);
        assert_eq!(
            batch.passed.iter().map(|p| p.beam).collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(batch.winner_beam, None);
        Ok(())
    }

    fn score_workloads(workloads: &Value, objective: Objective) -> f64 {
        score_workloads_weighted_objectives(workloads, objective, None, None)
    }

    #[test]
    fn rank_uses_significant_positive_axes_per_workload_then_loc_and_slot() {
        let pass = |beam: usize, loc: usize, workloads: Value| {
            serde_json::from_value::<Passed>(
                json!({"beam":beam,"sha":"123","changed_loc":loc,"workloads":workloads}),
            )
            .unwrap()
        };
        let split = json!([{"speedupPct":8,"pTime":0.01,"rssReductionPct":80,"pRss":0.05},
                         {"speedupPct":-10,"pTime":0.01,"rssReductionPct":9,"pRss":0.01}]);
        let mut passes = [
            pass(0, 8, split.clone()),
            pass(2, 4, split.clone()),
            pass(1, 4, split),
            pass(
                3,
                9,
                json!([{"speedupPct":5,"pTime":0.01,"rssReductionPct":5,"pRss":0.01}]),
            ),
        ];
        // the mean of both workloads, a loss or an insignificant change counting as 0
        let score = |objective| score_workloads(&passes[0].evidence.workloads, objective);
        assert_eq!(score(Objective::Runtime), 4.);
        assert_eq!(score(Objective::Memory), 4.5);
        assert_eq!(score(Objective::Pareto), 8.5);
        rank(&mut passes, |w| score_workloads(w, Objective::Pareto));
        assert_eq!(passes.map(|p| p.beam), [3, 1, 2, 0]);
    }

    #[test]
    fn scores_weigh_each_workload_on_its_own_objective() {
        let mut runs = json!([
            {"name":"a","speedupPct":8,"pTime":0.01,"rssReductionPct":2,"pRss":0.01},
            {"name":"b","speedupPct":4,"pTime":0.01,"rssReductionPct":20,"pRss":0.01}]);
        let score = |runs: &Value, weights: &[(&str, f64)], own: &[(&str, Objective)]| {
            let weights = weights.iter().map(|(n, w)| (n.to_string(), *w)).collect();
            let own = own.iter().map(|(n, o)| (n.to_string(), *o)).collect();
            let runtime = Objective::Runtime;
            score_workloads_weighted_objectives(runs, runtime, Some(&weights), Some(&own))
        };
        assert_eq!(score(&runs, &[], &[]), 6.);
        assert_eq!(score(&runs, &[("a", 3.)], &[]), 7.);
        assert_eq!(score(&runs, &[("a", 3.)], &[("b", Objective::Memory)]), 11.);
        // a measurement can carry both itself, the maps come first
        runs[0]["weight"] = json!(3.);
        runs[1]["objective"] = json!("memory");
        assert_eq!(score(&runs, &[], &[]), 11.);
        assert_eq!(score(&runs, &[("a", 1.)], &[("b", Objective::Runtime)]), 6.);
        for empty in [json!([]), Value::Null] {
            assert_eq!(score_workloads(&empty, Objective::Pareto), 0.);
        }
    }
}
