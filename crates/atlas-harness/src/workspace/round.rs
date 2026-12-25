//! v2 RSI round loop, parallel beam batch execution, candidate queueing, and optimization.

use super::{
    Bench, Current, FrozenSource, FsWorkspace, Learning, Slot, TRIAGE_ATLAS, adopt, bind,
    check_exit, check_file, completed, digest, execute, invoke, load, render, retry, save,
    stage_run::Clock, string, tree_hash, utc_now,
};
use crate::{
    RunArgs, agent,
    baseline::{self, Manifest},
    cdb_remap::{self, CandidateIdentity, Coverage, CoverageError},
    config::{self, CmdSpec, Sandbox},
    context, cpp, gate, ledger, load_atlas, patch,
    progress::{Attempt, ProgressWriter},
    report,
    sandbox::{self, Stage},
    test_runner,
    triage::{self, Candidate},
};
use anyhow::{Context, Error, Result, ensure};
use atlas_engine::{MetricsSidecar, TestMatch};
use atlas_model::Atlas;
use retry::{CarryOver, CarryOverKind, CarryOverMap};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

/// Lets `max_builds` slots build at once, and none while a benchmark is measured or waits to be:
/// a build would take the processors from the pair that is timed.
struct BuildGate {
    state: Mutex<GateState>,
    cv: Condvar,
}
#[derive(Default)]
struct GateState {
    active_builds: usize,
    bench_waiting: bool,
    bench_active: bool,
    max_builds: usize,
}
struct BuildPermit<'a>(&'a BuildGate);
struct BenchPermit<'a>(&'a BuildGate);
impl BuildGate {
    fn new(max_builds: usize) -> Self {
        let state = GateState {
            max_builds,
            ..Default::default()
        };
        Self {
            state: Mutex::new(state),
            cv: Condvar::new(),
        }
    }
    // The counters are whole between two statements: a worker that panicked broke none of them.
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn acquire_build(&self) -> BuildPermit<'_> {
        let busy = |g: &mut GateState| {
            g.bench_active || g.bench_waiting || g.active_builds >= g.max_builds
        };
        let waited = self.cv.wait_while(self.lock(), busy);
        waited.unwrap_or_else(PoisonError::into_inner).active_builds += 1;
        BuildPermit(self)
    }
    /// For the one thread that measures.
    fn acquire_bench(&self) -> BenchPermit<'_> {
        let mut state = self.lock();
        state.bench_waiting = true;
        let waited = self.cv.wait_while(state, |g| g.active_builds > 0);
        waited.unwrap_or_else(PoisonError::into_inner).bench_active = true;
        BenchPermit(self)
    }
}
impl Drop for BuildPermit<'_> {
    fn drop(&mut self) {
        self.0.lock().active_builds -= 1;
        self.0.cv.notify_all();
    }
}
impl Drop for BenchPermit<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        (state.bench_active, state.bench_waiting) = (false, false);
        drop(state);
        self.0.cv.notify_all();
    }
}

struct Round<'a> {
    fs: &'a FsWorkspace,
    learning: &'a Learning,
    args: &'a RunArgs,
    manifest: &'a Manifest,
    parent: &'a Current,
    corpus: &'a Path,
    clock: &'a Clock,
    round: u32,
    tournament: bool,
    progress: Option<&'a ProgressWriter>,
    /// The atlas of `parent`, read once for every slot and round on it.
    base: Arc<Atlas>,
    /// The profile that the agents of this round read, and the one of the round before it.
    sidecar: Option<&'a MetricsSidecar>,
    previous: Option<&'a MetricsSidecar>,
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
    arm_index: usize,
}
/// What a worker's `prepare` leaves besides its result, also when it fails.
#[derive(Default)]
struct Byproducts {
    /// The new files that workspace.new_files = "discard" removed.
    discarded: Vec<String>,
    /// The tests that reach the candidate: what the fast test runs.
    selected: Vec<TestMatch>,
    /// The frozen edits and the error of a build that failed, but not by its time limit.
    build_fail: Option<(FrozenSource, String)>,
    /// Usage parsed from the agent's NDJSON stdout, also when the agent timed out or failed.
    usage: Option<crate::usage::AgentUsage>,
}
/// Best first, and of two that score the same the arm that comes first: workers finish in any
/// order.
fn rank(passes: &mut [Pass]) {
    passes.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.arm_index.cmp(&b.arm_index))
    });
}
/// Gives `log` the rejects among the finished positions that come next in the batch's order.
/// `pending` has none for a position that passed.
fn flush_in_order(
    pending: &mut BTreeMap<usize, Option<Value>>,
    next_flush_pos: &mut usize,
    mut log: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    while let Some(entry) = pending.remove(next_flush_pos) {
        if let Some(row) = entry {
            log(row)?;
        }
        *next_flush_pos += 1;
    }
    Ok(())
}
fn format_carry_diff(stats: &patch::PatchStats, edit: &str) -> String {
    let mut out = retry::format_patch_stats(stats);
    if !edit.is_empty() {
        out.push('\n');
        out.push_str(edit);
    }
    out
}
impl Round<'_> {
    /// What the run has tried so far, for the prompt of `c`: its own failures, then the rest.
    /// The edits of the failure in `carried` are in the slot. `rows` is the log.
    fn history(&self, c: &Candidate, carried: Option<&CarryOver>, rows: &[Value]) -> String {
        let (fs, roles) = (self.fs, &self.learning.roles);
        let retry = match carried.map(|carry| (carry, &carry.kind)) {
            Some((carry, CarryOverKind::Bench(_))) => {
                ledger::v2_cumulative_retry_feedback(carry, rows, roles, fs.id(), &c.id)
            }
            Some((carry, CarryOverKind::Error { stage, detail })) => {
                ledger::v2_error_carry_over_feedback(
                    carry,
                    stage,
                    detail,
                    rows,
                    roles,
                    fs.id(),
                    &c.id,
                )
            }
            None => ledger::v2_retry_feedback(rows, roles, fs.id(), &c.id),
        };
        let mut rows = ledger::project_v2_rows_for_learning(rows, roles);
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
        format!("{}\n{others}", retry.trim_start())
            .trim_start()
            .into()
    }
    /// The error of a failed `stage` for the next attempt to fix, when the run carries errors over.
    fn error_kind(&self, stage: &'static str, detail: String) -> Option<CarryOverKind> {
        let on = self.fs.config.rsi.carry_over_on_error;
        on.then(|| CarryOverKind::error(stage, detail, &self.learning.roles))
            .flatten()
    }
    /// Under the run folder, where no sandbox stage can change it.
    fn agent_log(&self, s: &Slot) -> String {
        format!("reports/{}/attempt-{}/agent.log", s.name(), s.attempt)
    }
    /// The tests that reach `c`, by the context that the agent was given.
    fn agent(
        &self,
        s: &Slot,
        c: &Candidate,
        strategy: Option<&str>,
        carried: Option<&CarryOver>,
        rows: &[Value],
        usage_out: &mut Option<crate::usage::AgentUsage>,
    ) -> Result<Vec<TestMatch>> {
        let cfg = &self.fs.config;
        let src = s.edit_src();
        let parent = self.fs.snapshot(self.parent);
        let base = &*self.base;
        let root = parent.join("src").join(&cfg.workspace.source_subdir);
        let mut briefed = c.clone();
        let briefs = std::slice::from_mut(&mut briefed);
        let coverage = self.fs.coverage.as_ref().map(|(sidecar, _)| sidecar);
        triage::attach_briefs_with_coverage(base, briefs, self.sidecar, Some(&root), coverage)?;
        let pack = context::pack_with_memory_with_coverage(
            base,
            &root,
            &briefed,
            self.sidecar,
            self.previous,
            &self.history(c, carried, rows),
            self.learning.lessons(&c.id),
            coverage,
        )?;
        let (text, selected) = pack.map(|p| (p.text, p.tests)).unwrap_or_default();
        let hint = strategy.map_or(String::new(), |s| format!(" {s}"));
        let mut prompt = format!(
            "Optimize {:?} in {} {}:{} (analysis root {}). Preserve behavior, calls and tests. Edit existing writable files only. Arm {}.{hint}\n\
             The harness builds, runs tests, checks oracles, and runs A/B benchmarks after you exit. Do not run CMake, full builds, test suites, or benchmarks yourself; make focused edits to existing writable files and exit.\n{}",
            cfg.rsi.objective,
            c.id,
            c.file,
            c.line,
            cfg.workspace.source_subdir.display(),
            s.name(),
            text
        );
        let host = s.attempt();
        let bwrap = cfg.execution.sandbox == Sandbox::Bwrap;
        let inside = if bwrap { Path::new("/atlas") } else { &host };
        // Outside bwrap the MCP server runs the control binary and reads the parent's atlas where
        // they are: a copy would cost the time, and on Windows the binary its suffix.
        let (bin, base_json) = if bwrap {
            (inside.join("bin/repo-atlas"), inside.join("base.json"))
        } else {
            (self.fs.control(), parent.join("base.json"))
        };
        let host_metrics = [
            self.fs
                .private()
                .join(format!("metrics-{}.json", self.round)),
            self.fs.private().join("metrics-input.json"),
        ]
        .into_iter()
        .find(|p| p.is_file());
        let host_coverage = {
            let p = self.fs.private().join("coverage-sidecar.json");
            p.is_file().then_some(p)
        };
        let metrics_arg = if bwrap {
            host_metrics.as_ref().map(|_| inside.join("metrics.json"))
        } else {
            host_metrics.clone()
        };
        let coverage_arg = if bwrap {
            host_coverage.as_ref().map(|_| inside.join("coverage.json"))
        } else {
            host_coverage.clone()
        };
        if agent::has_mcp(self.args.agent) {
            prompt.push_str(agent::MCP_GUIDE);
        }
        let (cmd, stdin) = agent::command_with_options(
            self.args,
            inside,
            &src,
            Some(&bin),
            &base_json,
            &host,
            bwrap,
            agent::AgentOptions {
                stream_json: true,
                metrics: metrics_arg.as_deref(),
                coverage: coverage_arg.as_deref(),
            },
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
                let args =
                    agent::mcp_args(&base_json, metrics_arg.as_deref(), coverage_arg.as_deref());
                save(
                    &config,
                    &json!({"mcpServers":{"repo_atlas":{"command":bin,"args":args}}}),
                )?;
            }
            for (from, to) in [
                (self.fs.control(), bin),
                (parent.join("base.json"), base_json),
                (config, inside.join("mcp-config.json")),
            ] {
                bind(&mut inv, &from, &to, false);
            }
            if let (Some(from), Some(to)) = (&host_metrics, &metrics_arg) {
                bind(&mut inv, from, to, false);
            }
            if let (Some(from), Some(to)) = (&host_coverage, &coverage_arg) {
                bind(&mut inv, from, to, false);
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
        let log = self.fs.run_dir.join(self.agent_log(s));
        let out = sandbox::run_with_context_to_log(
            &cfg.execution,
            &self.fs.protected(),
            &inv,
            Some(&log),
        )?;
        *usage_out = crate::usage::parse_usage(&out.stdout);
        check_exit(&inv.stage, &out)?;
        Ok(selected)
    }
    /// `rows` is the log as it was before the batch, and `builds` what its builds wait at.
    fn prepare(
        &self,
        s: &Slot,
        (c, strategy): (&Candidate, Option<&str>),
        patch: Option<&[u8]>,
        carried: Option<&CarryOver>,
        (rows, builds): (&[Value], &BuildGate),
        left: &mut Byproducts,
    ) -> Result<(FrozenSource, CandidateIdentity)> {
        s.init()?;
        if let Some(diff) = patch {
            let src = s.edit_src();
            for (file, bytes) in patch::apply_patch_to_dir(&src, diff)? {
                fs::write(src.join(file), bytes)?;
            }
        } else {
            self.stage(s, c, "agent");
            left.selected = self.agent(s, c, strategy, carried, rows, &mut left.usage)?;
        }
        let is_macro = !c.members.is_empty();
        let discarded = &mut left.discarded;
        let frozen = (self.fs).freeze(self.parent, s, self.manifest, is_macro, discarded)?;
        self.clock.check(self.fs)?;
        let cdb = self.fs.generate(s)?;
        let generated = tree_hash(&s.work.join("gen"))?;
        self.clock.check(self.fs)?;
        let permit = builds.acquire_build();
        self.stage(s, c, "build");
        let built = self.fs.build(s);
        // Before the result is sent: the thread that measures waits for no build that is over.
        drop(permit);
        if let Err(e) = built {
            let detail = format!("{e:#}");
            if !detail.contains("timed out") {
                left.build_fail = Some((frozen, detail));
            }
            return Err(e);
        }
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
    /// `missed` gets what the next attempt may go on from: the training measurements of a change
    /// that only they reject, or the error of its tests. `selected` is for the fast test, none for
    /// a reapplied pass: only all the tests tell of it on its new parent.
    fn verify(
        &self,
        s: &Slot,
        c: &Candidate,
        (frozen, id): (&FrozenSource, &CandidateIdentity),
        row: &mut Value,
        (builds, selected): (&BuildGate, Option<&[TestMatch]>),
        missed: &mut Option<CarryOverKind>,
    ) -> Result<()> {
        let p = self.fs.snapshot(self.parent);
        let host = s.attempt();
        if let Some(selected) = selected {
            if self.fs.config.execution.fast_test.is_some() {
                self.stage(s, c, "fast_test");
            }
            if let Some(failed) = self.fs.fast_test(s, selected)? {
                *missed = self.error_kind("fast_test", failed.clone());
                return Err(Error::msg(failed));
            }
        }
        let bench = Bench {
            clock: Some(self.clock),
            fs: self.fs,
            slot: s,
            before: p.join("release-bin"),
            corpus: self.corpus,
            wall_only: Cell::default(),
        };
        self.stage(s, c, "benchmark");
        let measured = {
            // Only the pairs are timed: the other checks may share the processors with builds.
            let _alone = builds.acquire_bench();
            bench.measure(row)?
        };
        if measured.carry_over_eligible {
            *missed = Some(CarryOverKind::Bench(measured.train));
        }
        measured.verdict.map_err(Error::msg)?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "tests");
        let (_, outcome, tail) = self.fs.tests_with_output(s)?;
        let s0 = load(&self.fs.private().join("baseline/tests.json"))?;
        let before = load(&p.join("tests.json"))?;
        let tests = completed(outcome).and_then(|tests| {
            test_runner::compare(&s0, &before, &tests)?;
            Ok(tests)
        });
        let tests = tests.inspect_err(|e| {
            let mut detail = format!("{e:#}");
            if !tail.is_empty() && !detail.contains(&tail) {
                detail = format!("{detail}\n{tail}");
            }
            *missed = self.error_kind("tests", detail);
        })?;
        save(&host.join("tests.json"), &tests)?;
        save(&host.join("changed-files.json"), &frozen.changed_files)?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "index");
        let base = &*self.base;
        let s0 = load(&self.fs.s0().work.join("coverage.json"))?;
        let parent = load(&p.join("coverage.json"))?;
        let check =
            |cov: &Coverage| cdb_remap::check_coverage_v2(&s0, &parent, cov, &frozen.changed_files);
        let (delta, mut cov) = self.fs.index(s, &id.candidate_id, Some(&p), false, false)?;
        let mut head = match check(&cov) {
            Ok(()) => cpp::apply_update(base, &crate::read(&delta)?, &cov).map_err(Error::msg)?,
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
        gate::graph_gate(base, &head, true).map_err(Error::msg)?;
        row["graphPreserved"] = json!(true);
        if let Some(limits) = &self.fs.config.gate.complexity {
            gate::complexity_gate(base, &head, limits).map_err(Error::msg)?;
        }
        save(&host.join("base.json"), &head)?;
        save(&host.join("coverage.json"), &cov)
    }
    // Each worker sends its slot as soon as it is built, and this thread checks them as they come,
    // measuring one pair at a time while no build runs. The log and the passes keep the order of
    // the jobs all the same.
    // `reapply` puts an earlier pass on the current parent instead of calling the agent.
    // Each job has its arm of the group. One with a carry-over starts from what its last attempt
    // left. Returned with the passes: what this attempt leaves for the next one.
    fn batch(
        &self,
        jobs: &[(usize, Candidate)],
        attempt: u32,
        reapply: Option<&Pass>,
        carried: &[Option<CarryOver>],
        usage: &mut crate::usage::AgentUsage,
    ) -> Result<(Vec<Pass>, Vec<CarryOver>)> {
        let patch = reapply.map(|p| p.patch.as_slice());
        let mut slots = Vec::new();
        let seq = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let roles = &self.learning.roles;
        let done = |s: &Slot,
                    c: &Candidate,
                    row: &Value,
                    attempt_usage: Option<&crate::usage::AgentUsage>| {
            let event = |p: &ProgressWriter, a: &Attempt| {
                p.attempt_done_with_usage(a, row, roles, attempt_usage)
            };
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
        // Read here once: no worker reads the log while this thread appends to it.
        let base_rows = self.fs.log_rows()?;
        let max_builds = self.fs.config.rsi.build_concurrency;
        let builds = BuildGate::new(max_builds.unwrap_or(jobs.len()).max(1));
        let mut passes = Vec::new();
        let mut rejected = Vec::new();
        let mut kept = Vec::new();
        let mut pending_rejects = BTreeMap::new();
        let mut next_flush_pos = 0;
        std::thread::scope(|scope| -> Result<()> {
            let (tx, rx) = mpsc::channel();
            let shared = (base_rows.as_slice(), &builds);
            let threads = slots
                .into_iter()
                .zip(jobs)
                .enumerate()
                .map(|(pos, (s, (arm, c)))| {
                    let tx = tx.clone();
                    scope.spawn(move || {
                        let start = Instant::now();
                        let mut left = Byproducts::default();
                        let strategy = crate::beam::strategy_for_arm(self.tournament, *arm);
                        let result =
                            self.prepare(&s, (c, strategy), patch, carry(pos), shared, &mut left);
                        // No one listens after an error that ends the batch.
                        let _ = tx.send((pos, s, *arm, c, left, result, start.elapsed()));
                    })
                })
                .collect::<Vec<_>>();
            // Else the loop waits for a sender that sends nothing.
            drop(tx);
            let drained = rx.into_iter().try_for_each(|msg| -> Result<()> {
                let (pos, mut s, arm_index, c, left, prepared, preparing) = msg;
                let mut row = json!({
                    "run":self.fs.id(),"round":self.round,"attempt":attempt,"candidate":c,
                    "parentId":self.parent.snapshot_id,"graphCheck":"unverified",
                    "graphPreserved":false,"stack":patch.is_some(),"slot":s.name()
                });
                if let Some(resolved) = triage::resolve_candidate(&self.base, c) {
                    row["fnHash"] = json!(resolved.fn_hash);
                }
                if let Some(strategy) = crate::beam::strategy_for_arm(self.tournament, arm_index) {
                    row["strategy"] = json!(strategy);
                }
                let log = self.agent_log(&s);
                let agent_log = match reapply {
                    Some(pass) => pass.agent_log.clone(),
                    None => self.fs.run_dir.join(&log).is_file().then_some(log),
                };
                if let Some(log) = &agent_log {
                    row["agentLog"] = json!(log);
                }
                if let Some(u) = &left.usage {
                    row["agentUsage"] = json!(u);
                    usage.add(u);
                }
                if !left.discarded.is_empty() {
                    row["discardedFiles"] = json!(left.discarded);
                }
                let verifying = Instant::now();
                let (mut missed, mut diff_stat) = (None, String::new());
                if let Some((f, detail)) = left.build_fail {
                    row["changedFiles"] = json!(f.changed_files);
                    row["stats"] = json!(f.stats);
                    let edit = patch::digest(&f.unified_diff);
                    if !edit.is_empty() {
                        row["edit"] = json!(edit);
                    }
                    diff_stat = format_carry_diff(&f.stats, &edit);
                    missed = self.error_kind("build", detail);
                }
                let selected = reapply.is_none().then_some(left.selected.as_slice());
                let result = prepared.and_then(|(f, id)| {
                    row["identity"] = json!(id);
                    row["snapshotId"] = json!(id.candidate_id);
                    row["changedFiles"] = json!(f.changed_files);
                    row["stats"] = json!(f.stats);
                    let edit = patch::digest(&f.unified_diff);
                    if !edit.is_empty() {
                        row["edit"] = json!(edit);
                    }
                    diff_stat = format_carry_diff(&f.stats, &edit);
                    self.verify(&s, c, (&f, &id), &mut row, (&builds, selected), &mut missed)?;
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
                        done(&s, c, &row, left.usage.as_ref());
                        save(&s.attempt().join("row.json"), &row)?;
                        passes.push(Pass {
                            slot: s,
                            identity: id,
                            patch: f.unified_diff,
                            candidate: c.clone(),
                            score,
                            agent_log,
                            arm_index,
                        });
                        pending_rejects.insert(pos, None);
                    }
                    Err(e) => {
                        let reason = format!("{e:#}");
                        let holdouts = row["holdouts"].to_string();
                        let reason_timed_out = !reason.starts_with(ledger::FAST_TEST_FAIL_PREFIX)
                            && reason.contains("timed out");
                        s.tainted |= reason_timed_out || holdouts.contains("timed out");
                        row["tainted"] = json!(s.tainted);
                        row["outcome"] = json!("reject");
                        row["reason"] = json!(reason);
                        done(&s, c, &row, left.usage.as_ref());
                        if let Some(kind) = missed.filter(|_| !s.tainted && reapply.is_none()) {
                            kept.push(CarryOver {
                                parent_id: self.parent.snapshot_id.clone(),
                                round: self.round,
                                candidate_id: c.id.clone(),
                                arm_index,
                                attempt,
                                frozen_src: s.src(),
                                diff_stat,
                                kind,
                            });
                        }
                        pending_rejects.insert(pos, Some(row));
                    }
                }
                // What an error leaves unlogged, a resumed run tries again.
                flush_in_order(&mut pending_rejects, &mut next_flush_pos, |row| {
                    self.fs.append(&row)?;
                    rejected.push(row);
                    Ok(())
                })?;
                self.clock.save_with_usage(self.fs, self.round, usage)
            });
            // Every one of them, also after an error: the scope would panic for one left unjoined.
            let panicked = threads.into_iter().filter_map(|t| t.join().err()).count();
            drained?;
            ensure!(panicked == 0, "beam worker panicked");
            Ok(())
        })?;
        rank(&mut passes);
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
        let same_arm = |v: &Value| !tournament || ledger::slot_arm(v).is_none_or(|a| a == arm);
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
pub(super) fn disjoint(slots: &[Slot]) -> Result<()> {
    let mut paths = Vec::new();
    for s in slots {
        for dir in [
            "src",
            "edit-src",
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
    #[allow(clippy::too_many_arguments)]
    fn queue(
        &self,
        learning: &Learning,
        a: &RunArgs,
        m: &Manifest,
        parent: &Current,
        atlas: &Arc<Atlas>,
        corpus: &Path,
        round: u32,
    ) -> Result<Vec<Candidate>> {
        let p = self.snapshot(parent);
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
        let map = (supplied.as_ref()).map(|s| adopt::ParentMap::new(s, atlas));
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
        let exhausted = ledger::exhausted(&self.log_rows()?, self.id(), r.max_attempts);
        let found = triage::rsi_candidates_scoped_with_memory_with_coverage(
            supplied
                .as_ref()
                .filter(|_| chosen.is_some())
                .unwrap_or(atlas),
            &queue,
            r.objective,
            sidecar.as_ref(),
            &[],
            &exhausted,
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
    /// The atlas of the snapshot `of`. `last` keeps the one read last: it is read again only for
    /// another parent, which a promotion makes.
    fn parent_atlas(
        &self,
        last: &mut Option<(String, Arc<Atlas>)>,
        of: &Current,
    ) -> Result<Arc<Atlas>> {
        if let Some((_, atlas)) = last.as_ref().filter(|(id, _)| *id == of.snapshot_id) {
            return Ok(atlas.clone());
        }
        let atlas = Arc::new(load_atlas(&self.snapshot(of).join("base.json"))?);
        *last = Some((of.snapshot_id.clone(), atlas.clone()));
        Ok(atlas)
    }
    /// What the agents of `round` read of its profile, else of the one given to the run, and of
    /// the round before when both were measured.
    fn round_profiles(
        &self,
        a: &RunArgs,
        round: u32,
    ) -> Result<(Option<MetricsSidecar>, Option<MetricsSidecar>)> {
        let profile = |round: u32| {
            let mut queue = a.queue.clone();
            let file = self.private().join(format!("metrics-{round}.json"));
            let measured = file.is_file();
            if measured {
                queue.metrics = Some(file);
            }
            anyhow::Ok((queue.sidecar()?, measured))
        };
        let (sidecar, measured) = profile(round)?;
        let previous = match round.checked_sub(1) {
            Some(round) if measured => profile(round)?,
            _ => (None, false),
        };
        Ok((sidecar, previous.0.filter(|_| previous.1)))
    }
    /// The rounds. However they end, no candidate slot is left under `work`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn optimize(
        &self,
        learning: &Learning,
        a: &RunArgs,
        m: &Manifest,
        current: &mut Current,
        corpus: &Path,
        clock: &Clock,
        usage: &mut crate::usage::AgentUsage,
        progress: Option<&ProgressWriter>,
    ) -> Result<&'static str> {
        let end = self.optimize_inner(learning, a, m, current, corpus, clock, usage, progress);
        self.sweep_slots(&CarryOverMap::default());
        end
    }
    #[allow(clippy::too_many_arguments)]
    fn optimize_inner(
        &self,
        learning: &Learning,
        a: &RunArgs,
        m: &Manifest,
        current: &mut Current,
        corpus: &Path,
        clock: &Clock,
        usage: &mut crate::usage::AgentUsage,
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
        let mut parent_atlas = None;
        let profile = &self.config.profile;
        let has_profile = !(profile.cpu_cmd.is_empty() && profile.mem_cmd.is_empty());
        for round in first..=r.max_rounds {
            clock.save_with_usage(self, round, usage)?;
            if expired() {
                return Ok("max_wall_seconds");
            }
            if usage.cost_exceeded(r.max_cost_usd) {
                return Ok("max_cost_usd");
            }
            if usage.tokens_exceeded(r.max_tokens) {
                return Ok("max_tokens");
            }
            let path = self.private().join(format!("round-{round}.json"));
            let candidates: Vec<Candidate> = if path.is_file() {
                load(&path)?
            } else {
                let base = self.parent_atlas(&mut parent_atlas, current)?;
                let list = self.queue(learning, a, m, current, &base, corpus, round)?;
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
            let (sidecar, previous) = self.round_profiles(a, round)?;
            for group in candidates.chunks(r.beam_width) {
                // The next round profiles what was promoted and chooses its candidates by that,
                // in a run that goes on as well as in one resumed after the promotion.
                if r.reprofile_on_promote && has_profile && promoted > 0 && round < r.max_rounds {
                    break;
                }
                for attempt in 1..=r.max_attempts {
                    let jobs = pending_arms(group, r.beam_width, &rows, round, attempt);
                    if jobs.is_empty() {
                        continue;
                    }
                    if expired() {
                        return Ok("max_wall_seconds");
                    }
                    if usage.cost_exceeded(r.max_cost_usd) {
                        return Ok("max_cost_usd");
                    }
                    if usage.tokens_exceeded(r.max_tokens) {
                        return Ok("max_tokens");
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
                        tournament: group.len() == 1 && r.beam_width > 1,
                        progress,
                        base: self.parent_atlas(&mut parent_atlas, current)?,
                        sidecar: sidecar.as_ref(),
                        previous: previous.as_ref(),
                    };
                    let parent = current.snapshot_id.clone();
                    // No pass waits here: a slot is of use only for the source it carries over.
                    self.sweep_slots(&kept);
                    let carried: Vec<_> = (jobs.iter())
                        .map(|(arm, c)| kept.take_for_attempt(&parent, round, &c.id, *arm, attempt))
                        .collect();
                    let (passes, missed) = ctx.batch(&jobs, attempt, None, &carried, usage)?;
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
                                tournament: false,
                                progress,
                                base: self.parent_atlas(&mut parent_atlas, current)?,
                                sidecar: sidecar.as_ref(),
                                previous: previous.as_ref(),
                            };
                            let job = [(0, next.candidate.clone())];
                            if let Some(pass) =
                                ctx.batch(&job, attempt, Some(&next), &[], usage)?.0.pop()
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
            clock.save_with_usage(self, round.saturating_add(1), usage)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_gate_caps_the_builds_and_a_benchmark_runs_with_none() {
        let gate = &BuildGate::new(2);
        let state = || {
            let s = gate.lock();
            (s.active_builds, s.bench_waiting, s.bench_active)
        };
        // A wait this long without an answer is one that blocks. A slow host only makes it pass.
        let blocked = Duration::from_millis(50);
        let soon = Duration::from_secs(30);
        std::thread::scope(|scope| {
            let (first, second) = (gate.acquire_build(), gate.acquire_build());
            let (built, third_built) = mpsc::channel();
            let (release, third_release) = mpsc::channel::<()>();
            scope.spawn(move || {
                let _permit = gate.acquire_build();
                built.send(()).unwrap();
                third_release.recv().unwrap();
            });
            assert!(third_built.recv_timeout(blocked).is_err());
            drop(first);
            third_built.recv_timeout(soon).unwrap();
            assert_eq!(state(), (2, false, false));

            let (measuring, bench_measuring) = mpsc::channel();
            let (finish, bench_finish) = mpsc::channel::<()>();
            scope.spawn(move || {
                let _permit = gate.acquire_bench();
                measuring.send(()).unwrap();
                bench_finish.recv().unwrap();
            });
            let waiting = Instant::now();
            while !state().1 {
                assert!(waiting.elapsed() < soon);
                std::thread::yield_now();
            }
            // One build is over, and still none may start: the benchmark waits for the other.
            drop(second);
            let (built, fourth_built) = mpsc::channel();
            scope.spawn(move || {
                let _permit = gate.acquire_build();
                built.send(()).unwrap();
            });
            assert!(fourth_built.recv_timeout(blocked).is_err());
            assert!(bench_measuring.try_recv().is_err());
            assert_eq!(state(), (1, true, false));

            release.send(()).unwrap();
            bench_measuring.recv_timeout(soon).unwrap();
            assert_eq!(state(), (0, true, true));
            assert!(fourth_built.recv_timeout(blocked).is_err());
            finish.send(()).unwrap();
            fourth_built.recv_timeout(soon).unwrap();
        });
        assert_eq!(state(), (0, false, false));
    }

    #[test]
    fn passes_and_rejects_keep_the_order_of_the_jobs_whoever_finishes_first() -> Result<()> {
        let pass = |arm_index: usize, score: f64| -> Result<Pass> {
            Ok(Pass {
                slot: Slot {
                    work: PathBuf::new(),
                    host: PathBuf::new(),
                    attempt: 1,
                    tainted: false,
                },
                identity: CandidateIdentity::compute("p", "s", "g", "c", "b"),
                patch: vec![],
                candidate: serde_json::from_value(json!({"id":"c","kind":"profile","file":"f",
                    "line":1,"score":1.0,"reason":"","commands":0,"tests":0}))?,
                score,
                agent_log: None,
                arm_index,
            })
        };
        // As the workers finished: the last arm first.
        let mut passes = vec![pass(2, 1.0)?, pass(1, 3.0)?, pass(0, 1.0)?, pass(3, 3.0)?];
        rank(&mut passes);
        let arms: Vec<_> = passes.iter().map(|p| p.arm_index).collect();
        assert_eq!(arms, [1, 3, 0, 2]);

        let mut pending = BTreeMap::new();
        let (mut next, mut logged) = (0, Vec::<Value>::new());
        for (pos, reject, want) in [
            (2, true, vec![]),
            (1, false, vec![]),
            (0, true, vec!["slot-0-", "slot-2-"]),
            (4, true, vec!["slot-0-", "slot-2-"]),
            (3, true, vec!["slot-0-", "slot-2-", "slot-3-", "slot-4-"]),
        ] {
            pending.insert(pos, reject.then(|| json!(format!("slot-{pos}-"))));
            flush_in_order(&mut pending, &mut next, |row| {
                logged.push(row);
                Ok(())
            })?;
            assert_eq!(logged, want, "{pos}");
        }
        assert!(pending.is_empty() && next == 5);
        Ok(())
    }
}
