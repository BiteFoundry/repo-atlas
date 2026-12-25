//! v2 RSI round loop, parallel beam batch execution, candidate queueing, and optimization.

use super::{
    Bench, Current, FrozenSource, FsWorkspace, Learning, Slot, TRIAGE_ATLAS, TreeData, adopt, bind,
    check_exit, check_file, completed, digest, execute, invoke, load, render, retry, save,
    stage_run::Clock, string, tree_hash, utc_now,
};
use crate::{
    RunArgs, agent,
    baseline::{self, Manifest},
    cdb_remap::{self, CandidateIdentity, Coverage, CoverageError},
    config::{self, CmdSpec, Sandbox},
    context, cpp, gate, ledger, load_atlas,
    measure::WorkloadBench,
    patch,
    progress::{Attempt, ProgressWriter},
    report,
    sandbox::{self, Stage},
    test_runner,
    triage::{self, Candidate},
};
use anyhow::{Context, Error, Result, ensure};
use retry::{CarryOver, CarryOverMap};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

struct Round<'a> {
    fs: &'a FsWorkspace,
    learning: &'a Learning,
    args: &'a RunArgs,
    manifest: &'a Manifest,
    parent: &'a Current,
    corpus: &'a Path,
    clock: &'a Clock,
    round: u32,
    progress: Option<&'a ProgressWriter>,
}
/// Tells `progress` of what `candidate` did in `round` and the slot `s`.
fn tell(
    progress: Option<&ProgressWriter>,
    round: u32,
    s: &Slot,
    candidate: &str,
    event: impl FnOnce(&ProgressWriter, &Attempt),
) {
    if let Some(progress) = progress {
        let attempt = Attempt {
            round,
            attempt: s.attempt,
            slot: &s.name(),
            candidate,
        };
        event(progress, &attempt);
    }
}
struct Pass {
    slot: Slot,
    identity: CandidateIdentity,
    patch: Vec<u8>,
    candidate: Candidate,
    score: f64,
    agent_log: Option<String>,
}
impl Round<'_> {
    /// What the run has tried so far, for the prompt of `c`: its own failures, then the rest.
    /// The edits of the failure in `carried` are in the slot.
    fn history(&self, c: &Candidate, carried: Option<&CarryOver>) -> Result<String> {
        let (fs, roles) = (self.fs, &self.learning.roles);
        let rows = fs.log_rows()?;
        let retry = match carried {
            Some(carry) => {
                ledger::v2_cumulative_retry_feedback(carry, &rows, roles, fs.id(), &c.id)
            }
            None => ledger::v2_retry_feedback(&rows, roles, fs.id(), &c.id),
        };
        let mut rows = ledger::project_v2_rows_for_learning(&rows, roles);
        rows.retain(|r| r["outcome"] != "reject" || ledger::candidate_id(r) != Some(&c.id));
        // The section reads the columns of a version 1 log.
        for row in &mut rows {
            let of = row["candidate"].take();
            for (key, from) in [
                ("candidate", "id"),
                ("file", "file"),
                ("members", "members"),
            ] {
                row[key] = of[from].clone();
            }
            if row["outcome"] == "reject" {
                row["outcome"] = json!("fail");
                let verifying = !row["identity"].is_null();
                row["stage"] = json!(if verifying { "verify" } else { "prepare" });
            }
            if let stats @ Value::Object(_) = &row["stats"] {
                row["diffStat"] = json!(format!("+{} -{}", stats["added"], stats["deleted"]));
            }
        }
        let ids: Vec<&str> = std::iter::once(&c.id)
            .chain(&c.members)
            .map(String::as_str)
            .collect();
        let others = ledger::prompt_section_for_cluster(&rows, fs.id(), &ids, &[&c.file]);
        Ok(format!("{}\n{others}", retry.trim_start())
            .trim_start()
            .into())
    }
    /// Under the run folder, where no sandbox stage can change it.
    fn agent_log(&self, s: &Slot) -> String {
        format!("reports/{}/attempt-{}/agent.log", s.name(), s.attempt)
    }
    fn agent(&self, s: &Slot, c: &Candidate, carried: Option<&CarryOver>) -> Result<()> {
        let cfg = &self.fs.config;
        let src = s.work.join("src");
        let parent = self.fs.snapshot(self.parent);
        let base = load_atlas(&parent.join("base.json"))?;
        let profile = |round: u32| {
            let mut queue = self.args.queue.clone();
            let file = self.fs.private().join(format!("metrics-{round}.json"));
            let measured = file.is_file();
            if measured {
                queue.metrics = Some(file);
            }
            anyhow::Ok((queue.sidecar()?, measured))
        };
        let (sidecar, measured) = profile(self.round)?;
        let previous = match self.round.checked_sub(1) {
            Some(round) if measured => profile(round)?,
            _ => (None, false),
        };
        let root = parent.join("src").join(&cfg.workspace.source_subdir);
        let mut briefed = c.clone();
        let briefs = std::slice::from_mut(&mut briefed);
        let coverage = self.fs.coverage.as_ref().map(|(sidecar, _)| sidecar);
        triage::attach_briefs_with_coverage(
            &base,
            briefs,
            sidecar.as_ref(),
            Some(&root),
            coverage,
        )?;
        let pack = context::pack_with_memory_with_coverage(
            &base,
            &root,
            &briefed,
            sidecar.as_ref(),
            previous.0.as_ref().filter(|_| previous.1),
            &self.history(c, carried)?,
            self.learning.lessons(&c.id),
            coverage,
        )?;
        let mut prompt = format!(
            "Optimize {:?} in {} {}:{} (analysis root {}). Preserve behavior, calls and tests. Edit existing writable files only. Arm {}.\n{}",
            cfg.rsi.objective,
            c.id,
            c.file,
            c.line,
            cfg.workspace.source_subdir.display(),
            s.name(),
            pack.map(|p| p.text).unwrap_or_default()
        );
        let host = s.attempt();
        let inside = if cfg.execution.sandbox == Sandbox::Bwrap {
            Path::new("/atlas")
        } else {
            &host
        };
        let bin = inside.join("bin/repo-atlas");
        if agent::has_mcp(self.args.agent) {
            prompt.push_str(agent::MCP_GUIDE);
            if inside == host {
                fs::create_dir(host.join("bin"))?;
                fs::copy(self.fs.control(), &bin)?;
                fs::copy(parent.join("base.json"), host.join("base.json"))?;
            }
        }
        let (cmd, stdin) = agent::command_paths_for_sandbox(
            self.args,
            inside,
            &src,
            Some(&bin),
            &host,
            cfg.execution.sandbox == Sandbox::Bwrap,
        )?;
        #[cfg(unix)]
        let argv = vec!["sh".into(), "-c".into(), cmd];
        #[cfg(windows)]
        let argv = vec!["cmd".into(), "/S".into(), "/C".into(), cmd];
        let mut vars = s.vars();
        vars.insert("workspace", src.clone());
        let mut inv = invoke(self.fs, Stage::Agent, &CmdSpec::Args(argv), &vars)?;
        inv.cwd = src.clone();
        let prompt_file = host.join("prompt.md");
        fs::write(&prompt_file, &prompt)?;
        if stdin {
            inv.stdin = prompt.into_bytes();
        } else {
            let tmp = s.work.join("tmp");
            let target = tmp.join("prompt.md");
            *inv.argv.last_mut().unwrap() = inv
                .argv
                .last()
                .unwrap()
                .replace(&string(&inside.join("prompt.md")), &string(&target))
                .replace(&string(inside), &string(&tmp));
            fs::copy(prompt_file, target)?;
        }
        if agent::has_mcp(self.args.agent) {
            let config = host.join("mcp-config.json");
            if !config.exists() {
                save(
                    &config,
                    &json!({"mcpServers":{"repo_atlas":{"command":bin,"args":["mcp",inside.join("base.json")]}}}),
                )?;
            }
            for (from, to) in [
                (self.fs.control(), bin),
                (parent.join("base.json"), inside.join("base.json")),
                (config, inside.join("mcp-config.json")),
            ] {
                bind(&mut inv, &from, &to, false);
            }
        }
        let allowed = baseline::editable_baseline_files(cfg, self.manifest)?;
        let ws = &cfg.workspace;
        let mut protected = Vec::new();
        for name in ws
            .external_inputs
            .iter()
            .chain(&ws.static_generated_inputs)
            .map(PathBuf::from)
            .chain(
                self.manifest
                    .effective_readonly
                    .iter()
                    .map(|p| ws.source_subdir.join(p)),
            )
            .chain(
                self.manifest
                    .files
                    .iter()
                    .filter(|f| !allowed.contains_key(f.workspace_rel.as_str()))
                    .map(|f| PathBuf::from(&f.workspace_rel)),
            )
        {
            let path = src.join(name);
            if path.starts_with(&src) && path.symlink_metadata().is_ok_and(|m| !m.is_symlink()) {
                protected.push(path);
            }
        }
        protected.sort();
        let mut last = None;
        for p in protected {
            if last.as_ref().is_none_or(|q: &PathBuf| !p.starts_with(q)) {
                bind(&mut inv, &p, &p, false);
                last = Some(p);
            }
        }
        let out = sandbox::run_with_context(&cfg.execution, &self.fs.protected(), &inv)?;
        let log = self.fs.run_dir.join(self.agent_log(s));
        fs::create_dir_all(log.parent().unwrap())?;
        let parts: [&[u8]; 4] = [
            b"== stdout ==\n",
            &out.stdout,
            b"\n== stderr ==\n",
            &out.stderr,
        ];
        fs::write(log, parts.concat())?;
        check_exit(&inv.stage, &out)
    }
    fn prepare(
        &self,
        s: &Slot,
        c: &Candidate,
        patch: Option<&[u8]>,
        carried: Option<&CarryOver>,
        discarded: &mut Vec<String>,
    ) -> Result<(FrozenSource, CandidateIdentity)> {
        s.init()?;
        if let Some(diff) = patch {
            let src = s.work.join("src");
            let tree = TreeData::read(&src)?;
            for (file, bytes) in patch::apply_patch(&tree.files, diff)? {
                if tree.files[&file] != bytes {
                    fs::write(src.join(file), bytes)?;
                }
            }
        } else {
            self.stage(s, c, "agent");
            self.agent(s, c, carried)?;
        }
        let is_macro = !c.members.is_empty();
        let frozen = (self.fs).freeze(self.parent, s, self.manifest, is_macro, discarded)?;
        self.clock.check(self.fs)?;
        let cdb = self.fs.generate(s)?;
        let generated = tree_hash(&s.work.join("gen"))?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "build");
        self.fs.build(s)?;
        let id = CandidateIdentity::compute(
            &self.parent.snapshot_id,
            &frozen.source_sha256,
            &generated,
            &cdb,
            &digest(&s.bin())?,
        );
        Ok((frozen, id))
    }
    fn stage(&self, s: &Slot, c: &Candidate, name: &str) {
        let event = |p: &ProgressWriter, a: &Attempt| p.attempt_stage(a, name);
        tell(self.progress, self.round, s, &c.id, event);
    }
    /// `missed` gets the training measurements of a change that only they reject: the next attempt
    /// may go on from it.
    fn verify(
        &self,
        s: &Slot,
        c: &Candidate,
        (frozen, id): (&FrozenSource, &CandidateIdentity),
        row: &mut Value,
        missed: &mut Option<Vec<WorkloadBench>>,
    ) -> Result<()> {
        let p = self.fs.snapshot(self.parent);
        let host = s.attempt();
        let bench = Bench {
            clock: Some(self.clock),
            fs: self.fs,
            slot: s,
            before: p.join("release-bin"),
            corpus: self.corpus,
            wall_only: Cell::default(),
        };
        self.stage(s, c, "benchmark");
        let measured = bench.measure(row)?;
        if measured.carry_over_eligible {
            *missed = Some(measured.train);
        }
        measured.verdict.map_err(Error::msg)?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "tests");
        let tests = completed(self.fs.tests(s)?.1)?;
        test_runner::compare(
            &load(&self.fs.private().join("baseline/tests.json"))?,
            &load(&p.join("tests.json"))?,
            &tests,
        )?;
        save(&host.join("tests.json"), &tests)?;
        save(&host.join("changed-files.json"), &frozen.changed_files)?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "index");
        let base = load_atlas(&p.join("base.json"))?;
        let s0 = load(&self.fs.s0().work.join("coverage.json"))?;
        let parent = load(&p.join("coverage.json"))?;
        let check =
            |cov: &Coverage| cdb_remap::check_coverage_v2(&s0, &parent, cov, &frozen.changed_files);
        let (delta, mut cov) = self.fs.index(s, &id.candidate_id, Some(&p), false, false)?;
        let mut head = match check(&cov) {
            Ok(()) => cpp::apply_update(&base, &crate::read(&delta)?, &cov).map_err(Error::msg)?,
            // The same sources fail the same way in a full index.
            Err(e @ CoverageError::Regression(_)) => return Err(e.into()),
            Err(e) => {
                ensure!(
                    self.fs.config.cpp.allow_full_reindex,
                    "incomplete update coverage (cpp.allow_full_reindex = false): {e}"
                );
                let cache_errors = self.fs.config.cpp.cache_errors;
                let full = (self.fs).index(s, &id.candidate_id, None, false, cache_errors)?;
                cov = full.1;
                check(&cov)?;
                load_atlas(&full.0)?
            }
        };
        head.snapshot = Some(atlas_model::schema::SnapshotMeta {
            id: id.candidate_id.clone(),
            label: Some(format!("s{}", self.parent.chain.len())),
            tool_version: None,
        });
        row["graphCheck"] = json!("verified");
        gate::graph_gate(&base, &head, true).map_err(Error::msg)?;
        row["graphPreserved"] = json!(true);
        if let Some(limits) = &self.fs.config.gate.complexity {
            gate::complexity_gate(&base, &head, limits).map_err(Error::msg)?;
        }
        save(&host.join("base.json"), &head)?;
        save(&host.join("coverage.json"), &cov)
    }
    // Build in parallel, then measure one pair at a time to avoid competing benchmarks.
    // `reapply` puts an earlier pass on the current parent instead of calling the agent.
    // Each job has its arm of the group. One with a carry-over starts from what its last attempt
    // left. Returned with the passes: what this attempt leaves for the next one.
    fn batch(
        &self,
        jobs: &[(usize, Candidate)],
        attempt: u32,
        reapply: Option<&Pass>,
        carried: &[Option<CarryOver>],
    ) -> Result<(Vec<Pass>, Vec<CarryOver>)> {
        let patch = reapply.map(|p| p.patch.as_slice());
        let mut slots = Vec::new();
        let seq = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let roles = &self.learning.roles;
        let done = |s: &Slot, c: &Candidate, row: &Value| {
            let event = |p: &ProgressWriter, a: &Attempt| p.attempt_done(a, row, roles);
            tell(self.progress, self.round, s, &c.id, event);
        };
        let carry = |i: usize| carried.get(i).and_then(Option::as_ref);
        for (i, (arm, c)) in jobs.iter().enumerate() {
            let id = format!("slot-{arm}-{seq}");
            let s = match carry(i) {
                Some(last) => (self.fs).prepare_candidate_from(&last.frozen_src, &id, attempt)?,
                None => self.fs.prepare_candidate(self.parent, &id, attempt)?,
            };
            let start = |p: &ProgressWriter, a: &Attempt| p.attempt_start(a);
            tell(self.progress, self.round, &s, &c.id, start);
            slots.push(s);
        }
        disjoint(&slots)?;
        let mut passes = Vec::new();
        let mut rejected = Vec::new();
        let mut kept = Vec::new();
        std::thread::scope(|scope| -> Result<()> {
            let threads = slots
                .into_iter()
                .zip(jobs)
                .enumerate()
                .map(|(i, (s, (arm, c)))| {
                    scope.spawn(move || {
                        let start = Instant::now();
                        let mut discarded = vec![];
                        let result = self.prepare(&s, c, patch, carry(i), &mut discarded);
                        (s, *arm, c, discarded, result, start.elapsed())
                    })
                })
                .collect::<Vec<_>>();
            for thread in threads {
                let (mut s, arm_index, c, discarded, prepared, preparing) = thread
                    .join()
                    .map_err(|_| Error::msg("beam worker panicked"))?;
                let mut row = json!({
                    "run":self.fs.id(),"round":self.round,"attempt":attempt,"candidate":c,
                    "parentId":self.parent.snapshot_id,"graphCheck":"unverified",
                    "graphPreserved":false,"stack":patch.is_some(),"slot":s.name()
                });
                let log = self.agent_log(&s);
                let agent_log = match reapply {
                    Some(pass) => pass.agent_log.clone(),
                    None => self.fs.run_dir.join(&log).is_file().then_some(log),
                };
                if let Some(log) = &agent_log {
                    row["agentLog"] = json!(log);
                }
                if !discarded.is_empty() {
                    row["discardedFiles"] = json!(discarded);
                }
                let verifying = Instant::now();
                let (mut missed, mut diff_stat) = (None, String::new());
                let result = prepared.and_then(|(f, id)| {
                    row["identity"] = json!(id);
                    row["snapshotId"] = json!(id.candidate_id);
                    row["changedFiles"] = json!(f.changed_files);
                    row["stats"] = json!(f.stats);
                    diff_stat = retry::format_patch_stats(&f.stats);
                    self.verify(&s, c, (&f, &id), &mut row, &mut missed)?;
                    Ok((f, id))
                });
                row["ts"] = json!(utc_now());
                row["elapsedSeconds"] = json!((preparing + verifying.elapsed()).as_secs_f64());
                match result {
                    Ok((f, id)) => {
                        let cfg = &self.fs.config;
                        let score = crate::beam::score_workloads_weighted_objectives(
                            &row["workloads"],
                            cfg.rsi.objective,
                            Some(&config::workload_weights(&cfg.workloads)),
                            Some(&config::workload_objectives(&cfg.workloads)),
                        );
                        row["outcome"] = json!("pass");
                        done(&s, c, &row);
                        save(&s.attempt().join("row.json"), &row)?;
                        passes.push(Pass {
                            slot: s,
                            identity: id,
                            patch: f.unified_diff,
                            candidate: c.clone(),
                            score,
                            agent_log,
                        });
                    }
                    Err(e) => {
                        let reason = format!("{e:#}");
                        let holdouts = row["holdouts"].to_string();
                        s.tainted |= [&reason, &holdouts].iter().any(|t| t.contains("timed out"));
                        row["tainted"] = json!(s.tainted);
                        row["outcome"] = json!("reject");
                        row["reason"] = json!(reason);
                        self.fs.append(&row)?;
                        done(&s, c, &row);
                        rejected.push(row);
                        if let Some(workloads) = missed.filter(|_| !s.tainted && reapply.is_none())
                        {
                            kept.push(CarryOver {
                                parent_id: self.parent.snapshot_id.clone(),
                                round: self.round,
                                candidate_id: c.id.clone(),
                                arm_index,
                                attempt,
                                frozen_src: s.src(),
                                diff_stat,
                                kind: retry::CarryOverKind::Bench(workloads),
                            });
                        }
                    }
                }
                self.clock.save(self.fs, self.round)?;
            }
            Ok(())
        })?;
        passes.sort_by(|a, b| b.score.total_cmp(&a.score));
        self.learning.remember_new(&rejected)?;
        Ok((passes, kept))
    }
}
/// The arms of a group that `attempt` has still to try, each with its candidate. One candidate alone
/// has all `beam_width` arms, else an arm is the place in the whole group: a resumed run tries fewer
/// of them, and the next attempt finds its edits by the arm.
pub(super) fn pending_arms(
    group: &[Candidate],
    beam_width: usize,
    rows: &[Value],
    round: u32,
    attempt: u32,
) -> Vec<(usize, Candidate)> {
    let tournament = group.len() == 1;
    let width = if tournament { beam_width } else { group.len() };
    let tried = |arm: usize, c: &Candidate| {
        // Only the arms of a tournament share a candidate. A reapplied pass has another's slot.
        let same_arm = |v: &Value| !tournament || slot_arm(v).is_none_or(|a| a == arm);
        rows.iter().any(|v| {
            v["round"] == round
                && v["candidate"]["id"] == c.id
                && (v["outcome"] == "commit" || v["attempt"] == attempt && same_arm(v))
        })
    };
    let arms = group.iter().cycle().take(width).enumerate();
    arms.filter(|(arm, c)| !tried(*arm, c))
        .map(|(arm, c)| (arm, c.clone()))
        .collect()
}
/// The arm in the name of a log row's slot, `slot-<arm>-<time>`.
fn slot_arm(row: &Value) -> Option<usize> {
    let name = row["slot"].as_str()?.strip_prefix("slot-")?;
    name.split('-').next()?.parse().ok()
}
pub(super) fn disjoint(slots: &[Slot]) -> Result<()> {
    let mut paths = Vec::new();
    for s in slots {
        for dir in [
            "src",
            "frozen-src",
            "gen",
            "frozen-bin",
            "build",
            "tmp",
            "reports",
        ]
        .map(|k| s.work.join(k))
        .into_iter()
        .chain([s.cdb(), s.host.join("atlas-cache")])
        {
            let p = config::normalized(&dir)?;
            ensure!(
                paths
                    .iter()
                    .all(|q: &PathBuf| !q.starts_with(&p) && !p.starts_with(q)),
                "slot overlap {}",
                p.display()
            );
            paths.push(p);
        }
    }
    Ok(())
}

impl FsWorkspace {
    /// The root options of ingest-profile: the profile's own roots, else the seeds that candidates
    /// are reached from. A control binary from before v0.8.0 would refuse a profile without call
    /// stacks for a seed, so it gets none. `map` gives the parent's ids, whose atlas is profiled.
    fn profile_roots(&self, map: Option<&adopt::ParentMap>) -> Result<Vec<String>> {
        let (explicit, rsi) = (self.config.profile.effective_roots(), &self.config.rsi);
        let control = self.control();
        gate::check_multi_root(&control, &explicit)?;
        let callees = !matches!(rsi.seed_direction, Some(d) if d != triage::SeedDirection::Callees);
        let (flag, roots) = if !explicit.is_empty() {
            ("--root", explicit.as_slice())
        } else if callees
            && !rsi.seed.is_empty()
            && gate::Gate::control_bin_supports_multi_root(&control)?
        {
            ("--root-if-stacks", rsi.seed.as_slice())
        } else {
            return Ok(vec![]);
        };
        let id = |r| map.map_or(r, |m| m.to_parent(r)).to_owned();
        let args = roots.iter().flat_map(|r| [flag.to_owned(), id(r)]);
        Ok(args.collect())
    }
    fn queue(
        &self,
        learning: &Learning,
        a: &RunArgs,
        m: &Manifest,
        parent: &Current,
        corpus: &Path,
        round: u32,
    ) -> Result<Vec<Candidate>> {
        let p = self.snapshot(parent);
        let atlas = load_atlas(&p.join("base.json"))?;
        let allowed = baseline::editable_baseline_files(&self.config, m)?;
        let files = allowed
            .values()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        let mut queue = a.queue.clone();
        // Use triage's component-aware exclusions for both manifest and indexed paths.
        // The legacy readonly filter would also exclude math.cpp for a locked math.c.
        let paths = m
            .files
            .iter()
            .filter_map(|f| f.analysis_rel.as_deref())
            .chain(atlas.base.functions.iter().map(|f| f.file.as_str()));
        let excluded = paths
            .filter(|file| !files.contains(file))
            .collect::<std::collections::BTreeSet<_>>();
        queue
            .exclude_prefix
            .extend(excluded.into_iter().map(str::to_owned));
        let supplied = self.s0().work.join(TRIAGE_ATLAS);
        let supplied = (supplied.is_file().then(|| load_atlas(&supplied))).transpose()?;
        let map = (supplied.as_ref()).map(|s| adopt::ParentMap::new(s, &atlas));
        let profile = &self.config.profile;
        let mut roots = vec![];
        if !(profile.cpu_cmd.is_empty() && profile.mem_cmd.is_empty()) {
            roots = self.profile_roots(map.as_ref())?;
        }
        let mut merge = false;
        let out = self.private().join(format!("metrics-{round}.json"));
        for (label, cmds) in [("cpu", &profile.cpu_cmd), ("mem", &profile.mem_cmd)] {
            if cmds.is_empty() {
                continue;
            }
            let s = self.slot(
                &format!(
                    "profile-{round}-{label}-{}",
                    SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
                ),
                1,
            )?;
            s.init()?;
            let mut v = s.vars();
            v.extend([
                ("workspace", p.join("src")),
                ("gen_dir", p.join("gen")),
                ("cdb", p.join("cdb")),
                ("bin", p.join("release-bin")),
                ("profile_bin", p.join("release-bin")),
                ("corpus", corpus.into()),
            ]);
            let mut ingest = self.control_cmd();
            ingest.arg("ingest-profile").arg(p.join("base.json"));
            for (i, cmd) in cmds.iter().enumerate() {
                let raw = s.reports().join(format!("profile-{i}.json"));
                v.insert("out", raw.clone());
                v.insert("profile_out", raw.clone());
                let ran = execute(self, &invoke(self, Stage::Profile, cmd, &v)?)?;
                check_file("invalid profile", &raw, &ran)?;
                ingest.arg("--input").arg(raw);
            }
            for prefix in &profile.strip_prefix {
                ingest.arg("--strip-prefix").arg(render(prefix, &v));
            }
            ingest
                .arg("--strip-prefix")
                .arg(p.join("src").join(&self.config.workspace.source_subdir));
            ingest.args(&roots);
            if merge {
                ingest.arg("--merge").arg(&out);
            }
            gate::run(ingest.arg("--out").arg(&out)).map_err(Error::msg)?;
            merge = true;
            queue.metrics = Some(out.clone());
            // Check before the next channel merges: DHAT input also fills an empty CPU profile.
            let sidecar = queue.sidecar()?.context("missing profile metrics")?;
            let mapped = if label == "cpu" {
                !sidecar.profile.is_empty()
            } else {
                !sidecar.memory.is_empty()
            };
            ensure!(
                mapped,
                "{label} profile maps to no atlas function, check profile.{label}_cmd, strip_prefix and root"
            );
        }
        let r = &self.config.rsi;
        // A target is a function of the parent.
        let chosen = map.as_ref().filter(|_| a.target.is_none());
        let seed = |s: &String| match (chosen, &map) {
            (Some(map), _) => map.to_triage(s).to_owned(),
            (None, Some(map)) => map.to_parent(s).to_owned(),
            (None, None) => s.clone(),
        };
        let seeds: Vec<_> = r.seed.iter().map(seed).collect();
        let mut sidecar = queue.sidecar()?;
        if let Some(map) = chosen {
            sidecar = sidecar.map(|s| map.metrics(s));
        }
        let mut coverage = self.coverage.as_ref().map(|(sidecar, _)| sidecar.clone());
        if let Some(map) = chosen {
            coverage = coverage.map(|c| map.coverage(c));
        }
        let found = triage::rsi_candidates_scoped_with_memory_with_coverage(
            supplied
                .as_ref()
                .filter(|_| chosen.is_some())
                .unwrap_or(&atlas),
            &queue,
            r.objective,
            sidecar.as_ref(),
            &[],
            &Default::default(),
            &Default::default(),
            a.target.as_deref(),
            r.scope,
            &p.join("src").join(&self.config.workspace.source_subdir),
            &triage::run_scope(&seeds, r.seed_direction, r.seed_depth, &r.include_prefix),
            Some(&learning.memory),
            chosen,
            coverage.as_ref(),
        )?;
        Ok(match chosen {
            Some(map) => found.into_iter().filter_map(|c| map.candidate(c)).collect(),
            None => found,
        })
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn optimize(
        &self,
        learning: &Learning,
        a: &RunArgs,
        m: &Manifest,
        current: &mut Current,
        corpus: &Path,
        clock: &Clock,
        progress: Option<&ProgressWriter>,
    ) -> Result<&'static str> {
        let r = &self.config.rsi;
        let budget: Value = load(&self.private().join("budget.json"))?;
        let first = budget["round"].as_u64().unwrap_or(1) as u32;
        let expired = || clock.elapsed() >= r.max_wall_seconds;
        // What an interrupted run logged last may not be in the memory yet.
        learning.remember(&self.log_rows()?)?;
        // Of this process alone: a resumed run starts every attempt from the parent.
        let mut kept = CarryOverMap::default();
        for round in first..=r.max_rounds {
            clock.save(self, round)?;
            if expired() {
                return Ok("max_wall_seconds");
            }
            let path = self.private().join(format!("round-{round}.json"));
            let candidates: Vec<Candidate> = if path.is_file() {
                load(&path)?
            } else {
                let list = self.queue(learning, a, m, current, corpus, round)?;
                save(&path, &list)?;
                list
            };
            if candidates.is_empty() {
                return Ok("no_candidates");
            }
            let rows = report::rows(&crate::read(&self.private().join("log.jsonl"))?);
            let mut promoted = rows
                .iter()
                .filter(|v| v["round"] == round && v["outcome"] == "commit")
                .count();
            if let Some(p) = progress {
                p.round_start(round, candidates.len());
            }
            for group in candidates.chunks(r.beam_width) {
                for attempt in 1..=r.max_attempts {
                    let jobs = pending_arms(group, r.beam_width, &rows, round, attempt);
                    if jobs.is_empty() {
                        continue;
                    }
                    if expired() {
                        return Ok("max_wall_seconds");
                    }
                    let ctx = Round {
                        clock,
                        fs: self,
                        learning,
                        args: a,
                        manifest: m,
                        parent: current,
                        corpus,
                        round,
                        progress,
                    };
                    let parent = current.snapshot_id.clone();
                    let carried: Vec<_> = (jobs.iter())
                        .map(|(arm, c)| kept.take_for_attempt(&parent, round, &c.id, *arm, attempt))
                        .collect();
                    let (passes, missed) = ctx.batch(&jobs, attempt, None, &carried)?;
                    for carry in missed {
                        kept.insert(carry);
                    }
                    let mut passes = passes.into_iter();
                    let Some(best) = passes.next() else {
                        if expired() {
                            return Ok("max_wall_seconds");
                        }
                        continue;
                    };
                    if expired() {
                        return Ok("max_wall_seconds");
                    }
                    let row;
                    (*current, row) = self.promote(current, &best.slot, &best.identity)?;
                    kept.clear_for_parent(&parent);
                    learning.remember_new(&[row])?;
                    promoted += 1;
                    tell(progress, round, &best.slot, &best.candidate.id, |p, a| {
                        p.candidate_promote(a, &current.snapshot_id);
                    });
                    // One candidate alone: only the best of its arms is wanted.
                    if group.len() > 1 {
                        for next in passes {
                            if expired() {
                                return Ok("max_wall_seconds");
                            }
                            let ctx = Round {
                                clock,
                                fs: self,
                                learning,
                                args: a,
                                manifest: m,
                                parent: current,
                                corpus,
                                round,
                                progress,
                            };
                            let job = [(0, next.candidate.clone())];
                            if let Some(pass) = ctx.batch(&job, attempt, Some(&next), &[])?.0.pop()
                            {
                                if expired() {
                                    return Ok("max_wall_seconds");
                                }
                                let row;
                                (*current, row) =
                                    self.promote(current, &pass.slot, &pass.identity)?;
                                learning.remember_new(&[row])?;
                                promoted += 1;
                                tell(progress, round, &pass.slot, &pass.candidate.id, |p, a| {
                                    p.candidate_promote(a, &current.snapshot_id);
                                });
                            }
                        }
                    }
                    break;
                }
            }
            clock.save(self, round.saturating_add(1))?;
            if let Some(p) = progress {
                p.round_end(round, promoted);
            }
            if expired() {
                return Ok("max_wall_seconds");
            }
            if promoted == 0 {
                return Ok("no_winner");
            }
            if a.target.is_some() {
                return Ok("target");
            }
        }
        Ok("max_rounds")
    }
}
