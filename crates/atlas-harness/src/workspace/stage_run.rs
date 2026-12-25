//! Partial S0 runs and their resume, and what a candidate changed besides file contents.
use super::{
    FsWorkspace, digest, load, remove_tree, save,
    tree::{hash_shape_and_files, scan_shape},
    tree_hash, unseal_tree,
};
use crate::{
    RunArgs,
    baseline::{self, Manifest},
    config::{self, CmdSpec, OracleV2},
    sandbox::Stage,
    test_runner::{TestReport, TestStatus},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Instant,
};

/// The flag that ends a run before optimization.
#[allow(clippy::enum_variant_names)] // They are the flags' names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StageStop {
    IndexOnly,
    BuildOnly,
    TestOnly,
    BenchmarkOnly,
    BaselineOnly,
}
impl StageStop {
    /// The last stage to run.
    pub(crate) fn last_stage(self) -> S0Stage {
        match self {
            Self::IndexOnly => S0Stage::Index,
            Self::BuildOnly => S0Stage::Build,
            Self::TestOnly => S0Stage::Tests,
            Self::BenchmarkOnly | Self::BaselineOnly => S0Stage::MeasureBaseline,
        }
    }
}
pub(crate) fn stage_stop_reason(stop: StageStop) -> &'static str {
    match stop {
        StageStop::IndexOnly => "index_only",
        StageStop::BuildOnly => "build_only",
        StageStop::TestOnly => "test_only",
        StageStop::BenchmarkOnly => "benchmark_only",
        StageStop::BaselineOnly => "baseline_only",
    }
}
/// Whether S0 stays unfinished: no current.json is written.
pub(crate) fn is_partial_stop(stop: StageStop) -> bool {
    stop.last_stage() < S0Stage::MeasureBaseline
}

/// In the order they run, named as in baseline-summary.json.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum S0Stage {
    CollectS0,
    GenerateCdb,
    Index,
    Build,
    Tests,
    MeasureBaseline,
}
impl S0Stage {
    pub(crate) const ALL: [Self; 6] = [
        Self::CollectS0,
        Self::GenerateCdb,
        Self::Index,
        Self::Build,
        Self::Tests,
        Self::MeasureBaseline,
    ];
}

/// The inputs and artifacts of one stage by name. A stage lists only what the ones before it do not.
pub(crate) type StageDigests = BTreeMap<String, String>;
/// Starts the name of each file that the build left in its folder. The tests may add others.
const BUILD_FILE: &str = "build_dir/";

/// `private/s0-progress.json`. Only current.json says that S0 is finished.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct S0Progress {
    pub completed_stages: Vec<S0Stage>,
    pub stage_digests: BTreeMap<S0Stage, StageDigests>,
    pub durations_ms: BTreeMap<S0Stage, u64>,
    pub elapsed_seconds: u64,
    pub test_exit_code: Option<i32>,
    /// Files under `s0/build` that the `Tests` stage itself created (present only after `Tests` ran).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_added_build_files: Option<BTreeSet<String>>,
}
impl S0Progress {
    /// What a finished S0 shows, from the files it keeps. s0-progress.json has no say any more.
    pub(crate) fn finished(ws: &FsWorkspace, elapsed_seconds: u64) -> Result<Self> {
        let mut summary: Value = load(&ws.private().join("baseline-summary.json"))?;
        Ok(Self {
            completed_stages: S0Stage::ALL.into(),
            durations_ms: serde_json::from_value(summary["durationsMs"].take())?,
            elapsed_seconds,
            test_exit_code: serde_json::from_value(summary["testExitCode"].take())?,
            ..Self::default()
        })
    }
    /// Adds the stage that just ran.
    pub(crate) fn complete(&mut self, stage: S0Stage, digests: StageDigests, ms: u64) {
        self.completed_stages.push(stage);
        self.stage_digests.insert(stage, digests);
        self.durations_ms.insert(stage, ms);
    }
    /// Records files newly created under `s0/build` by the `Tests` stage so subsequent resumes allow
    /// only those test outputs while still rejecting arbitrary additions or tampered build artifacts.
    pub(crate) fn record_test_added_build_files(&mut self, ws: &FsWorkspace) -> Result<()> {
        let Some(build_digests) = self.stage_digests.get(&S0Stage::Build) else {
            return Ok(());
        };
        let shape = scan_shape(&ws.s0().work.join("build"))?.entries;
        let added = self.test_added_build_files.get_or_insert_default();
        for name in shape
            .iter()
            .filter(|(_, (k, _))| k != "dir")
            .map(|(n, _)| n)
        {
            if !build_digests.contains_key(&format!("{BUILD_FILE}{name}")) {
                added.insert(name.clone());
            }
        }
        Ok(())
    }
}

fn progress_file(ws: &FsWorkspace) -> PathBuf {
    ws.private().join("s0-progress.json")
}
/// None for a run that recorded no progress.
pub(crate) fn load_progress(ws: &FsWorkspace) -> Result<Option<S0Progress>> {
    let path = progress_file(ws);
    path.try_exists()?.then(|| load(&path)).transpose()
}
pub(crate) fn save_progress(ws: &FsWorkspace, progress: &S0Progress) -> Result<()> {
    save(&progress_file(ws), progress)
}

/// What a run was started with, for the digests.
pub(crate) struct StageInputs<'a> {
    pub args: &'a RunArgs,
    pub control: &'a Path,
    pub corpus: &'a Path,
}

/// The digests of a stage whose artifacts are on disk, made as `FsWorkspace::fingerprint` makes them.
pub(crate) fn stage_digests(
    ws: &FsWorkspace,
    inputs: &StageInputs,
    stage: S0Stage,
) -> Result<StageDigests> {
    let (cfg, a, s, p) = (&ws.config, inputs.args, ws.s0(), ws.private());
    let v = s.vars();
    let mut d = StageDigests::new();
    let mut add = |key: &str, value: String| d.insert(key.into(), value);
    match stage {
        S0Stage::CollectS0 => {
            let file = p.join("baseline.json");
            let id = baseline::s0_snapshot_id(&load::<Manifest>(&file)?)?;
            add("s0_snapshot_id", id);
            add("baseline_json_sha256", digest(&file)?);
            add("s0_src_tree_sha256", tree_hash(&s.src())?);
            add("s0_config_sha256", ws.s0_config(a, inputs.corpus)?.0);
            add("control_bin_sha256", digest(inputs.control)?);
            add("frozen_control_sha256", digest(&ws.control())?);
        }
        S0Stage::GenerateCdb => {
            if let Some([cdb, with_rsp]) = ws.input_cdb()? {
                add("input_cdb_sha256", cdb);
                add("input_cdb_and_rsp_sha256", with_rsp);
            }
            add("cdb_and_rsp_sha256", tree_hash(&s.cdb())?);
            add("generated_inputs_sha256", tree_hash(&s.work.join("gen"))?);
        }
        S0Stage::Index => {
            if let Some(atlas) = &a.atlas {
                add("atlas_sha256", digest(atlas)?);
                if let Some(report) = ws.supplied_report(a) {
                    add("atlas_report_sha256", digest(report)?);
                }
            } else if let Some(cmd) = &cfg.cpp.index_cmd {
                let id = load::<Manifest>(&p.join("baseline.json"))?.snapshot_id;
                let v = ws.index_vars(&s, &id);
                add(
                    "index_cmd_sha256",
                    ws.program_digest(Stage::Index, cmd, &v)?,
                );
            }
            add("base_json_sha256", digest(&s.work.join("base.json"))?);
            add(
                "coverage_json_sha256",
                digest(&s.work.join("coverage.json"))?,
            );
            let triage = s.work.join("triage-atlas.json");
            if triage.try_exists()? {
                add("triage_atlas_sha256", digest(&triage)?);
            }
        }
        S0Stage::Build => {
            add("release_bin_sha256", digest(&s.bin())?);
            let build_dir = s.work.join("build");
            // One reading of each file gives both the hash of the tree and the file's own.
            let (tree, files) = hash_shape_and_files(&build_dir, &scan_shape(&build_dir)?)?;
            add("build_dir_tree_sha256", tree);
            for (name, value) in files {
                add(&format!("{BUILD_FILE}{name}"), value);
            }
        }
        S0Stage::Tests => {
            let test = (cfg.execution.test.as_ref()).context("missing execution.test")?;
            add(
                "test_validator_sha256",
                ws.validator_digest(Stage::Test, test, &v)?,
            );
            if let Some(cmd) = &cfg.execution.extra_check {
                add(
                    "extra_check_validator_sha256",
                    ws.validator_digest(Stage::Test, cmd, &v)?,
                );
            }
            add("tests_json_sha256", digest(&s.work.join("tests.json"))?);
            add(
                "baseline_tests_json_sha256",
                digest(&p.join("baseline/tests.json"))?,
            );
        }
        S0Stage::MeasureBaseline => {
            if !cfg.workloads.is_empty() {
                let hyperfine = CmdSpec::Args(vec!["hyperfine".into()]);
                let cmd = cfg.execution.benchmark.as_ref().unwrap_or(&hyperfine);
                add(
                    "benchmark_validator_sha256",
                    ws.validator_digest(Stage::Measure, cmd, &v)?,
                );
            }
            for w in &cfg.workloads {
                if w.oracle == OracleV2::Custom {
                    let cmd = w.comparator.as_ref().context("missing comparator")?;
                    add(
                        &format!("comparator_validator_sha256.{}", w.name),
                        ws.validator_digest(Stage::Compare, cmd, &v)?,
                    );
                }
            }
            let roles = config::workload_roles(&cfg.workloads);
            add("workload_roles", serde_json::to_string(&roles)?);
            add("corpus_sha256", tree_hash(inputs.corpus)?);
            add("golden_tree_sha256", tree_hash(&p.join("baseline"))?);
        }
    }
    Ok(d)
}

/// The completed stages, which a resumed run can skip. Fails when anything they read or wrote is not
/// what they recorded.
pub(crate) fn verify_completed_stages(
    ws: &FsWorkspace,
    inputs: &StageInputs,
    progress: &S0Progress,
) -> Result<Vec<S0Stage>> {
    let done = &progress.completed_stages;
    ensure!(
        S0Stage::ALL.starts_with(done),
        "s0-progress.json lists stages out of order: {done:?}"
    );
    for stage in done {
        let name = json!(stage);
        let restart = "start a new run without --resume";
        let saved = (progress.stage_digests.get(stage))
            .with_context(|| format!("S0 stage {name} has no digests, {restart}"))?;
        let now = stage_digests(ws, inputs, *stage)
            .with_context(|| format!("S0 stage {name} cannot be verified, {restart}"))?;
        for key in saved.keys().chain(now.keys()) {
            let (old, new) = (saved.get(key), now.get(key));
            let after_tests = *stage == S0Stage::Build && progress.test_added_build_files.is_some();
            let allowed_tree_shift = after_tests && key == "build_dir_tree_sha256";
            let allowed_test_addition = after_tests
                && old.is_none()
                && key.strip_prefix(BUILD_FILE).is_some_and(|rel| {
                    progress
                        .test_added_build_files
                        .as_ref()
                        .is_some_and(|added| added.contains(rel))
                });
            ensure!(
                allowed_tree_shift || allowed_test_addition || old == new,
                "S0 stage {name} changed since it completed: {key} was {}, now {}; {restart}",
                old.map_or("absent", String::as_str),
                new.map_or("absent", String::as_str)
            );
        }
    }
    Ok(done.clone())
}

fn remove(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(m) if m.is_dir() => remove_tree(path),
        Ok(_) => {
            unseal_tree(path)?;
            Ok(fs::remove_file(path)?)
        }
    }
}

/// Removes what a failed or interrupted stage left, so that it can run again. The outputs of the
/// stages before it stay sealed, and the index cache keeps the units it has.
pub(crate) fn cleanup_failed_stage_artifacts(ws: &FsWorkspace, stage: S0Stage) -> Result<()> {
    let (s, p) = (ws.s0(), ws.private());
    let reports = s.reports();
    let mut paths = match stage {
        S0Stage::CollectS0 => vec![s.src(), p.join("baseline.json")],
        S0Stage::GenerateCdb => vec![s.work.join("gen"), s.cdb(), reports.join("raw-cdb.json")],
        S0Stage::Index => vec![
            s.attempt().join("build.json"),
            s.host.join("build-report.json"),
            reports.join("index-atlas.json"),
            reports.join("index-report.json"),
            s.work.join("base.json"),
            s.work.join("coverage.json"),
            s.work.join("triage-atlas.json"),
        ],
        S0Stage::Build => vec![s.work.join("build"), s.bin()],
        S0Stage::Tests => vec![
            reports.join("tests.json"),
            s.work.join("tests.json"),
            p.join("baseline/tests.json"),
        ],
        S0Stage::MeasureBaseline => vec![],
    };
    if stage == S0Stage::MeasureBaseline {
        for (dir, trials) in [(p.join("baseline"), false), (reports, true)] {
            for e in fs::read_dir(dir)? {
                let e = e?;
                let name = e.file_name();
                if if trials {
                    name.to_string_lossy().starts_with("trial-")
                } else {
                    name != "tests.json"
                } {
                    paths.push(e.path());
                }
            }
        }
    }
    paths.iter().try_for_each(|path| remove(path))?;
    if stage > S0Stage::CollectS0 {
        s.init()?;
    }
    Ok(())
}

/// The run's wall clock: the time of the processes before it and that since `start`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    prior: u64,
    start: Instant,
}
impl Clock {
    pub(crate) fn from_elapsed(prior_elapsed_secs: u64, start: Instant) -> Self {
        Self {
            prior: prior_elapsed_secs,
            start,
        }
    }
    pub(crate) fn elapsed(&self) -> u64 {
        self.prior + self.start.elapsed().as_secs()
    }
    /// budget.json of a run that stops here.
    pub(crate) fn budget(&self, stop: StageStop) -> Value {
        json!({"elapsedSeconds": self.elapsed(), "stopReason": stage_stop_reason(stop)})
    }
    pub(crate) fn check(&self, ws: &FsWorkspace) -> Result<()> {
        ensure!(
            self.elapsed() < ws.config.rsi.max_wall_seconds,
            "max_wall_seconds"
        );
        Ok(())
    }
    pub(crate) fn save(&self, ws: &FsWorkspace, round: u32) -> Result<()> {
        save(
            &ws.private().join("budget.json"),
            &json!({"elapsedSeconds":self.elapsed(),"round":round}),
        )
    }
    /// As [`Self::save`], with what the agents used. The file is the same while they told nothing.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn save_with_usage(
        &self,
        ws: &FsWorkspace,
        round: u32,
        usage: &crate::usage::AgentUsage,
    ) -> Result<()> {
        let mut budget = json!({"elapsedSeconds": self.elapsed(), "round": round});
        if let Some(obj) = budget.as_object_mut() {
            usage.write_into(obj);
        }
        save(&ws.private().join("budget.json"), &budget)
    }
}

/// What a partial run prints. `tests` is s0/tests.json, for a stop at the tests.
pub(crate) fn partial_summary(
    ws: &FsWorkspace,
    stop: StageStop,
    progress: &S0Progress,
    tests: Option<&TestReport>,
) -> Value {
    let mut v = json!({
        "run": ws.id(),
        "stopReason": stage_stop_reason(stop),
        "completedStages": progress.completed_stages,
        "durationsMs": progress.durations_ms,
        "elapsedSeconds": progress.elapsed_seconds,
        "testExitCode": progress.test_exit_code,
    });
    if let Some(report) = tests {
        use TestStatus::{Error, Fail, Pass, Timeout};
        let failing: Vec<_> = (report.tests.iter())
            .filter(|t| matches!(t.status, Fail | Timeout | Error))
            .map(|t| {
                let parts = [&t.suite, &t.classname, &t.name].map(String::as_str);
                let parts: Vec<_> = parts.into_iter().filter(|s| !s.is_empty()).collect();
                parts.join("::")
            })
            .collect();
        let pass = report.tests.iter().filter(|t| t.status == Pass).count();
        v["verdict"] = json!(if failing.is_empty() { "pass" } else { "fail" });
        v["tests"] = json!({"total": report.tests.len(), "pass": pass, "failing": failing});
    }
    v
}

/// `TreeData.shape`: the kind and the executable bits of each path.
pub(crate) type Shape = BTreeMap<String, (String, u32)>;

/// The paths whose shape differs. Permissions other than the executable bits are not in a shape, so
/// the writable files of a slot are no difference.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ShapeDiff {
    pub created: Vec<String>,
    pub created_dir: Vec<String>,
    pub created_link: Vec<String>,
    pub deleted: Vec<String>,
    /// Another kind of entry, or a symlink with another target.
    pub link_or_type: Vec<String>,
    pub exec: Vec<String>,
}
impl ShapeDiff {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

pub(crate) fn diff_shape(base: &Shape, edited: &Shape) -> ShapeDiff {
    let mut d = ShapeDiff::default();
    for (path, (kind, bits)) in edited {
        let list = match base.get(path) {
            None if kind == "file" => &mut d.created,
            None if kind == "dir" => &mut d.created_dir,
            None => &mut d.created_link,
            Some((old, _)) if old != kind => &mut d.link_or_type,
            Some((_, old)) if old != bits => &mut d.exec,
            Some(_) => continue,
        };
        list.push(path.clone());
    }
    let gone = base.keys().filter(|p| !edited.contains_key(*p));
    d.deleted = gone.cloned().collect();
    d
}

pub(crate) fn format_shape_rejection(d: &ShapeDiff) -> String {
    const SHOWN: usize = 5;
    let kinds = [
        ("created", &d.created),
        ("created_dir", &d.created_dir),
        ("created_link", &d.created_link),
        ("deleted", &d.deleted),
        ("link_or_type", &d.link_or_type),
        ("exec", &d.exec),
    ];
    let parts: Vec<_> = (kinds.iter())
        .filter(|(_, paths)| !paths.is_empty())
        .map(|(kind, paths)| {
            let shown = paths[..paths.len().min(SHOWN)].join(", ");
            if paths.len() > SHOWN {
                format!("{kind}: {shown}, ... ({} total)", paths.len())
            } else {
                format!("{kind}: {shown}")
            }
        })
        .collect();
    format!(
        "creation, deletion, link, type or executable bit changed ({})",
        parts.join("; ")
    )
}

/// Deletes the regular files a candidate created, then its new folders that are empty. Any other
/// change stays for `diff_shape` to reject. `files` gets the deleted files, sorted, on an error too.
/// Returns whether it removed anything.
pub(crate) fn discard_new_files(
    work_src: &Path,
    base: &Shape,
    edited: &Shape,
    files: &mut Vec<String>,
) -> Result<bool> {
    let new = diff_shape(base, edited);
    let is_dir = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir());
    // A link in place of a parent folder would lead out of the slot.
    let inside = |rel: &str| {
        let mut parents = Path::new(rel).ancestors().skip(1);
        parents.all(|dir| is_dir(&work_src.join(dir)))
    };
    let mut removed = false;
    for rel in new.created {
        let path = work_src.join(&rel);
        if inside(&rel) && path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            #[cfg(windows)] // which deletes no read-only file
            super::permissions(&path, 0o644)?;
            fs::remove_file(&path).with_context(|| format!("discard {rel}"))?;
            files.push(rel);
            removed = true;
        }
    }
    // A folder sorts before what is in it.
    for rel in new.created_dir.iter().rev() {
        let path = work_src.join(rel);
        if inside(rel) && is_dir(&path) && fs::read_dir(&path)?.next().is_none() {
            fs::remove_dir(&path).with_context(|| format!("discard {rel}"))?;
            removed = true;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::permissions;
    use super::super::{TreeData, sha};
    use super::*;
    use crate::{
        config::{self, ConfigV2, Sandbox, WorkloadV2},
        fixture::{run_args, temp},
        test_runner::TestCase,
    };
    use std::time::Duration;

    struct Run {
        ws: FsWorkspace,
        args: RunArgs,
        control: PathBuf,
        corpus: PathBuf,
    }
    impl Run {
        /// A run whose six stages left their artifacts.
        fn new(name: &str) -> Result<Self> {
            let run_dir = config::normalized(&temp(name))?;
            let tool = |name: &str| -> Result<CmdSpec> {
                let path = run_dir.join(name);
                fs::write(&path, name)?;
                Ok(CmdSpec::Args(vec![path.to_str().unwrap().into()]))
            };
            let mut config = ConfigV2::default();
            config.execution.sandbox = Sandbox::Custom;
            config.execution.test = Some(tool("test-tool")?);
            config.execution.extra_check = Some(tool("extra-tool")?);
            config.execution.benchmark = Some(tool("bench-tool")?);
            config.workloads = vec![WorkloadV2 {
                name: "w".into(),
                cmd: "{bin}".into(),
                cwd: None,
                oracle: OracleV2::Custom,
                comparator: Some(tool("compare-tool")?),
                comparator_version: None,
                comparator_version_cmd: None,
                holdout: true,
                weight: 1.0,
                objective: None,
            }];
            let ws = FsWorkspace {
                cli_root: run_dir.join("original"),
                original_root: run_dir.join("original"),
                run_dir: run_dir.clone(),
                config,
                memory_file: None,
                coverage: None,
            };
            let (s, p) = (ws.s0(), ws.private());
            for dir in [
                s.src().join("core"),
                s.cdb(),
                p.join("baseline"),
                p.join("control-bin"),
                run_dir.join("corpus"),
            ] {
                fs::create_dir_all(dir)?;
            }
            s.init()?;
            for (path, text) in [
                (s.src().join("core/a.c"), "int a;"),
                (s.cdb().join("compile_commands.json"), "[]"),
                (s.work.join("base.json"), "{}"),
                (s.work.join("coverage.json"), "{}"),
                (s.work.join("build/app"), "app"),
                (s.bin(), "app"),
                (s.work.join("tests.json"), "{}"),
                (p.join("baseline/tests.json"), "{}"),
                (p.join("baseline/w.out"), "golden"),
                (ws.control(), "control"),
                (run_dir.join("control"), "control"),
            ] {
                fs::write(path, text)?;
            }
            save(&p.join("baseline.json"), &Manifest::default())?;
            TreeData::read(&s.src())?.seal_dirs(&s.src())?;
            Ok(Self {
                ws,
                args: run_args(&[]),
                control: run_dir.join("control"),
                corpus: run_dir.join("corpus"),
            })
        }
        fn inputs(&self) -> StageInputs<'_> {
            StageInputs {
                args: &self.args,
                control: &self.control,
                corpus: &self.corpus,
            }
        }
        fn progress(&self, stages: &[S0Stage]) -> Result<S0Progress> {
            let mut progress = S0Progress::default();
            for stage in stages {
                let digests = stage_digests(&self.ws, &self.inputs(), *stage)?;
                progress.complete(*stage, digests, 7);
            }
            Ok(progress)
        }
        fn verify(&self, progress: &S0Progress) -> Result<Vec<S0Stage>> {
            verify_completed_stages(&self.ws, &self.inputs(), progress)
        }
    }
    impl Drop for Run {
        fn drop(&mut self) {
            let _ = remove_tree(&self.ws.run_dir);
        }
    }

    #[test]
    fn progress_round_trips_and_names_the_stages_to_skip() -> Result<()> {
        let run = Run::new("stage-progress")?;
        assert_eq!(load_progress(&run.ws)?, None);
        assert!(run.verify(&S0Progress::default())?.is_empty());
        for n in 1..=S0Stage::ALL.len() {
            let mut progress = run.progress(&S0Stage::ALL[..n])?;
            progress.elapsed_seconds = 9;
            progress.test_exit_code = Some(3);
            save_progress(&run.ws, &progress)?;
            let loaded = load_progress(&run.ws)?.unwrap();
            assert_eq!(loaded, progress);
            assert_eq!(run.verify(&loaded)?, S0Stage::ALL[..n]);
        }
        let saved: Value = load(&progress_file(&run.ws))?;
        let mut keys: Vec<_> = saved.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "completedStages",
                "durationsMs",
                "elapsedSeconds",
                "stageDigests",
                "testExitCode"
            ]
        );
        assert_eq!(saved["completedStages"][1], "generate_cdb");
        assert_eq!(saved["durationsMs"]["measure_baseline"], 7);
        let mut gap = run.progress(&S0Stage::ALL[..1])?;
        gap.completed_stages = vec![S0Stage::CollectS0, S0Stage::Build];
        assert!(run.verify(&gap).is_err());
        Ok(())
    }

    #[test]
    fn a_changed_input_or_artifact_is_named() -> Result<()> {
        let run = Run::new("stage-digests")?;
        let progress = run.progress(&S0Stage::ALL)?;
        let (s, p) = (run.ws.s0(), run.ws.private());
        for (path, key) in [
            (s.src().join("core/a.c"), "s0_src_tree_sha256"),
            (p.join("baseline.json"), "baseline_json_sha256"),
            (run.control.clone(), "control_bin_sha256"),
            (run.ws.control(), "frozen_control_sha256"),
            (s.cdb().join("compile_commands.json"), "cdb_and_rsp_sha256"),
            (s.work.join("base.json"), "base_json_sha256"),
            (s.work.join("coverage.json"), "coverage_json_sha256"),
            (s.bin(), "release_bin_sha256"),
            (s.work.join("build/app"), "build_dir/app"),
            (run.ws.run_dir.join("test-tool"), "test_validator_sha256"),
            (
                run.ws.run_dir.join("extra-tool"),
                "extra_check_validator_sha256",
            ),
            (s.work.join("tests.json"), "tests_json_sha256"),
            (p.join("baseline/tests.json"), "baseline_tests_json_sha256"),
            (
                run.ws.run_dir.join("bench-tool"),
                "benchmark_validator_sha256",
            ),
            (
                run.ws.run_dir.join("compare-tool"),
                "comparator_validator_sha256.w",
            ),
            (p.join("baseline/w.out"), "golden_tree_sha256"),
        ] {
            let old = fs::read(&path)?;
            fs::write(&path, [&old[..], b" "].concat())?;
            let e = format!("{:#}", run.verify(&progress).unwrap_err());
            assert!(e.contains(&format!("{key} was ")), "{key}: {e}");
            fs::write(&path, old)?;
        }
        for (path, key) in [
            (run.corpus.join("new"), "corpus_sha256"),
            (s.work.join("triage-atlas.json"), "triage_atlas_sha256"),
            (s.work.join("gen/new.h"), "generated_inputs_sha256"),
        ] {
            fs::write(&path, "")?;
            let e = format!("{:#}", run.verify(&progress).unwrap_err());
            assert!(e.contains(key), "{key}: {e}");
            fs::remove_file(path)?;
        }
        fs::remove_file(s.work.join("base.json"))?;
        let e = format!("{:#}", run.verify(&progress).unwrap_err());
        assert!(e.contains("\"index\" cannot be verified"), "{e}");
        Ok(())
    }

    #[test]
    fn settings_digest_matches_the_run_fingerprint() -> Result<()> {
        let mut run = Run::new("stage-settings")?;
        run.ws.config.workloads.clear();
        let inputs = run.inputs();
        let m: Manifest = load(&run.ws.private().join("baseline.json"))?;
        let full = (run.ws).fingerprint(&run.args, &m, &run.control, &run.corpus)?;
        let d = stage_digests(&run.ws, &inputs, S0Stage::CollectS0)?;
        assert_eq!(full["s0ConfigSha256"], d["s0_config_sha256"]);
        assert_eq!(full["s0SnapshotId"], d["s0_snapshot_id"]);
        let progress = run.progress(&S0Stage::ALL[..1])?;
        run.ws.config.rsi.seed = vec!["f".into()];
        run.verify(&progress)?;
        run.ws.config.gate.ab_pairs += 1;
        let e = run.verify(&progress).unwrap_err().to_string();
        assert!(e.contains("s0_config_sha256"), "{e}");
        Ok(())
    }

    #[test]
    fn a_coverage_sidecar_counts_as_it_was_read() -> Result<()> {
        let mut run = Run::new("stage-coverage")?;
        run.ws.config.workloads.clear();
        let file = run.ws.run_dir.join("cov.json");
        let text = r#"{"schema":"repo-atlas-coverage/1","observedFiles":["core/a.c"]}"#;
        fs::write(&file, text)?;
        run.ws.config.rsi.coverage = Some(file.clone());
        run.ws.coverage = Some(crate::load_coverage_with_digest(&file)?);
        let digests = || -> Result<[Value; 3]> {
            let m: Manifest = load(&run.ws.private().join("baseline.json"))?;
            let full = (run.ws).fingerprint(&run.args, &m, &run.control, &run.corpus)?;
            let d = stage_digests(&run.ws, &run.inputs(), S0Stage::CollectS0)?;
            Ok([
                full["coverageSidecarSha256"].clone(),
                full["s0ConfigSha256"].clone(),
                json!(d["s0_config_sha256"]),
            ])
        };
        let read = digests()?;
        assert_eq!(read[0], sha(text.as_bytes()));
        assert_eq!(read[1], read[2]);
        // The run goes on with what it read, whatever becomes of the file.
        fs::write(&file, "{}")?;
        assert_eq!(digests()?, read);
        fs::remove_file(&file)?;
        assert_eq!(digests()?, read);
        Ok(())
    }

    #[test]
    fn cleanup_removes_only_the_failed_stage() -> Result<()> {
        let run = Run::new("stage-cleanup")?;
        let (s, p) = (run.ws.s0(), run.ws.private());
        fs::create_dir(s.reports().join("trial-w-0"))?;
        fs::create_dir(s.host.join("atlas-cache"))?;
        TreeData::read(&s.work.join("gen"))?.seal_dirs(&s.work.join("gen"))?;
        for (n, stage) in S0Stage::ALL.into_iter().enumerate().skip(1).rev() {
            let before = run.progress(&S0Stage::ALL[..n])?;
            cleanup_failed_stage_artifacts(&run.ws, stage)?;
            cleanup_failed_stage_artifacts(&run.ws, stage)?;
            assert_eq!(run.verify(&before)?, S0Stage::ALL[..n], "{stage:?}");
            assert!(s.src().metadata()?.permissions().readonly());
        }
        assert!(!s.reports().join("trial-w-0").exists());
        assert!(!s.bin().exists() && !s.cdb().exists());
        assert!(fs::read_dir(s.work.join("build"))?.next().is_none());
        assert!(fs::read_dir(p.join("baseline"))?.next().is_none());
        assert!(s.host.join("atlas-cache").is_dir());
        cleanup_failed_stage_artifacts(&run.ws, S0Stage::CollectS0)?;
        assert!(!s.src().exists() && !p.join("baseline.json").exists());
        Ok(())
    }

    #[test]
    fn the_tests_may_add_files_to_the_build_folder_but_change_none() -> Result<()> {
        let run = Run::new("stage-test-logs")?;
        let build = run.ws.s0().work.join("build");
        let (app, log, extra) = (
            build.join("app"),
            build.join("LastTest.log"),
            build.join("stray.txt"),
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink("app", build.join("app.so"))?;

        // Before `Tests` has run, ANY new file in `s0/build` must be rejected by `build_dir_tree_sha256`.
        let build_only = run.progress(&S0Stage::ALL[..4])?;
        fs::write(&extra, "injected before tests")?;
        let e = format!("{:#}", run.verify(&build_only).unwrap_err());
        assert!(
            e.contains("\"build\" changed") && e.contains("build_dir_tree_sha256"),
            "{e}"
        );
        fs::remove_file(&extra)?;
        assert_eq!(run.verify(&build_only)?, S0Stage::ALL[..4]);

        for n in [4, 5] {
            let mut progress = run.progress(&S0Stage::ALL[..n])?;
            // Simulate `Tests` creating `LastTest.log` (either before failing at n=4 or completing at n=5).
            fs::write(&log, "failed")?;
            progress.record_test_added_build_files(&run.ws)?;
            for text in ["failed", "changed later"] {
                fs::write(&log, text)?;
                assert_eq!(run.verify(&progress)?, S0Stage::ALL[..n]);
            }
            // Arbitrary extra file NOT created by `Tests` is still refused.
            fs::write(&extra, "stray")?;
            let e = format!("{:#}", run.verify(&progress).unwrap_err());
            assert!(e.contains("build_dir/stray.txt was absent"), "{e}");
            fs::remove_file(&extra)?;

            fs::write(&app, "other")?;
            let e = format!("{:#}", run.verify(&progress).unwrap_err());
            assert!(e.contains("\"build\" changed") && e.contains("build_dir/app was"));
            fs::remove_file(&app)?;
            let e = format!("{:#}", run.verify(&progress).unwrap_err());
            assert!(e.contains("now absent"), "{e}");
            fs::write(&app, "app")?;
            run.verify(&progress)?;
            #[cfg(unix)]
            {
                fs::remove_file(build.join("app.so"))?;
                std::os::unix::fs::symlink("LastTest.log", build.join("app.so"))?;
                let e = format!("{:#}", run.verify(&progress).unwrap_err());
                assert!(e.contains("build_dir/app.so was link:app"), "{e}");
                fs::remove_file(build.join("app.so"))?;
                std::os::unix::fs::symlink("app", build.join("app.so"))?;
            }
            fs::remove_file(&log)?;
        }
        Ok(())
    }

    /// v0.7.0 takes a bare name from the command's folder first, executable or not.
    #[test]
    fn validators_are_found_as_in_v0_7_0() -> Result<()> {
        let mut run = Run::new("stage-validator")?;
        run.ws.config.workloads.clear();
        let [local, on_path] = ["tools", "path"].map(|dir| run.ws.run_dir.join(dir));
        for dir in [&local, &on_path] {
            fs::create_dir(dir)?;
            fs::write(dir.join("check.sh"), dir.to_str().unwrap())?;
        }
        let cmd = CmdSpec::Detailed {
            argv: vec!["check.sh".into()],
            cwd: Some(local.to_str().unwrap().into()),
        };
        let execution = &mut run.ws.config.execution;
        execution.test = Some(cmd.clone());
        let path = on_path.to_str().unwrap().to_owned();
        execution.env.insert("PATH".into(), path);
        let found = || -> Result<[Value; 2]> {
            let m: Manifest = load(&run.ws.private().join("baseline.json"))?;
            let full = (run.ws).fingerprint(&run.args, &m, &run.control, &run.corpus)?;
            let stage = stage_digests(&run.ws, &run.inputs(), S0Stage::Tests)?;
            let test = json!(stage["test_validator_sha256"]);
            Ok([full["validatorDigests"]["test"].clone(), test])
        };
        let [here, there] = [&local, &on_path].map(|d| digest(&d.join("check.sh")).unwrap());
        assert_eq!(found()?, [json!(here), json!(here)]);
        // cpp.index_cmd is new in v0.8.0 and takes a bare name from PATH only.
        #[cfg(unix)]
        permissions(&on_path.join("check.sh"), 0o755)?;
        let index = (run.ws).program_digest(Stage::Index, &cmd, &run.ws.s0().vars())?;
        assert_eq!(index, there);
        #[cfg(unix)]
        permissions(&on_path.join("check.sh"), 0o644)?;
        fs::remove_file(local.join("check.sh"))?;
        assert_eq!(found()?, [json!(there), json!(there)]);
        Ok(())
    }

    #[test]
    fn a_resumed_s0_seals_the_files_of_its_finished_stages() -> Result<()> {
        let run = Run::new("stage-seal")?;
        let s = run.ws.s0();
        fs::write(s.work.join("gen/g.h"), "int g;")?;
        save_progress(&run.ws, &run.progress(&S0Stage::ALL[..3])?)?;
        unseal_tree(&run.ws.run_dir)?;
        let files = [s.src().join("core/a.c"), s.work.join("gen/g.h")];
        for file in &files {
            super::super::permissions(file, 0o644)?;
        }
        run.ws.resume_s0(&run.inputs())?;
        for file in &files {
            assert!(file.metadata()?.permissions().readonly(), "{file:?}");
        }
        Ok(())
    }

    #[test]
    fn a_stop_has_a_reason_and_a_summary() -> Result<()> {
        use StageStop::*;
        for (stop, reason, partial) in [
            (IndexOnly, "index_only", true),
            (BuildOnly, "build_only", true),
            (TestOnly, "test_only", true),
            (BenchmarkOnly, "benchmark_only", false),
            (BaselineOnly, "baseline_only", false),
        ] {
            assert_eq!(stage_stop_reason(stop), reason);
            assert_eq!(is_partial_stop(stop), partial);
        }
        let run = Run::new("stage-summary")?;
        let mut progress = run.progress(&S0Stage::ALL[..5])?;
        progress.test_exit_code = Some(8);
        save_progress(&run.ws, &progress)?;
        // A resumed --test-only runs no test and still has the exit code.
        let replayed = load_progress(&run.ws)?.unwrap();
        let case = |suite: &str, name: &str, status| TestCase {
            suite: suite.into(),
            classname: String::new(),
            name: name.into(),
            status,
        };
        let mut report = TestReport {
            tests: vec![
                case("s", "bad", TestStatus::Fail),
                case("", "slow", TestStatus::Timeout),
                case("s", "ok", TestStatus::Pass),
            ],
        };
        let v = partial_summary(&run.ws, TestOnly, &replayed, Some(&report));
        assert_eq!(v["testExitCode"], 8);
        assert_eq!(v["verdict"], "fail");
        assert_eq!(v["tests"]["failing"], json!(["s::bad", "slow"]));
        assert_eq!(v["completedStages"][4], "tests");
        report.tests.drain(..2);
        let v = partial_summary(&run.ws, TestOnly, &replayed, Some(&report));
        assert_eq!(v["verdict"], "pass");
        let v = partial_summary(&run.ws, IndexOnly, &S0Progress::default(), None);
        assert!(v["testExitCode"].is_null() && v.get("verdict").is_none());
        Ok(())
    }

    #[test]
    fn the_clock_goes_on_from_the_stored_total() {
        let start = Instant::now().checked_sub(Duration::from_secs(40)).unwrap();
        let clock = Clock::from_elapsed(100, start);
        let budget = clock.budget(StageStop::BenchmarkOnly);
        assert_eq!(budget["stopReason"], "benchmark_only");
        let stored = budget["elapsedSeconds"].as_u64().unwrap();
        assert!((140..150).contains(&stored), "{stored}");
        // The same process then saves its final total.
        assert!((140..150).contains(&clock.elapsed()));
        let resumed = Clock::from_elapsed(stored, Instant::now());
        assert!((140..150).contains(&resumed.elapsed()));
    }

    #[test]
    fn the_budget_has_what_the_agents_used_only_when_they_told() -> Result<()> {
        use crate::usage::AgentUsage;
        let run = Run::new("stage-usage")?;
        let file = run.ws.private().join("budget.json");
        // far from the next second
        let clock = Clock::from_elapsed(7, Instant::now());
        clock.save(&run.ws, 3)?;
        let plain = fs::read(&file)?;
        fs::remove_file(&file)?;
        clock.save_with_usage(&run.ws, 3, &AgentUsage::default())?;
        assert_eq!(fs::read(&file)?, plain);
        assert_eq!(
            load::<Value>(&file)?,
            json!({"elapsedSeconds": 7, "round": 3})
        );

        let mut usage = AgentUsage::default();
        usage.add(&AgentUsage {
            cost_usd: Some(0.125),
            input_tokens: 9,
            cache_write_tokens: 4,
            num_turns: Some(2),
            ..AgentUsage::default()
        });
        clock.save_with_usage(&run.ws, 4, &usage)?;
        let budget: Value = load(&file)?;
        assert_eq!(
            (&budget["elapsedSeconds"], &budget["round"]),
            (&json!(7), &json!(4))
        );
        assert_eq!(budget.as_object().unwrap().len(), 6);
        assert_eq!(AgentUsage::from_budget_json(&budget), usage);
        Ok(())
    }

    fn shape(entries: &[(&str, &str, u32)]) -> Shape {
        (entries.iter())
            .map(|(path, kind, bits)| ((*path).into(), ((*kind).into(), *bits)))
            .collect()
    }

    #[test]
    fn shape_diff_names_each_kind() {
        let base = shape(&[
            ("a.c", "file", 0),
            ("gone.c", "file", 0),
            ("link", "link:a.c", 0),
            ("run.sh", "file", 0o111),
            ("src", "dir", 0),
            ("swap", "file", 0),
        ]);
        assert!(diff_shape(&base, &base).is_empty());
        let edited = shape(&[
            ("a.c", "file", 0o100),
            ("link", "link:b.c", 0),
            ("new", "dir", 0),
            ("new-link", "link:/etc", 0),
            ("run.sh", "file", 0o111),
            ("src", "dir", 0),
            ("src/main.c.probe", "file", 0),
            ("swap", "dir", 0),
        ]);
        let d = diff_shape(&base, &edited);
        assert_eq!(d.created, ["src/main.c.probe"]);
        assert_eq!(d.created_dir, ["new"]);
        assert_eq!(d.created_link, ["new-link"]);
        assert_eq!(d.deleted, ["gone.c"]);
        assert_eq!(d.link_or_type, ["link", "swap"]);
        assert_eq!(d.exec, ["a.c"]);
        let text = format_shape_rejection(&d);
        assert!(text.contains("created: src/main.c.probe; created_dir: new; "));
        assert!(text.contains("link, type or executable bit changed"));
        let many = ShapeDiff {
            deleted: (0..7).map(|i| format!("f{i}")).collect(),
            ..Default::default()
        };
        assert!(
            format_shape_rejection(&many).contains("deleted: f0, f1, f2, f3, f4, ... (7 total)")
        );
    }

    #[test]
    fn discard_removes_new_files_and_their_folders_only() -> Result<()> {
        let dir = temp("discard-new");
        let (parent, src) = (dir.join("parent"), dir.join("src"));
        fs::create_dir_all(parent.join("core"))?;
        for name in ["core/a.c", "core/b.c", "core/run.sh"] {
            fs::write(parent.join(name), "old")?;
        }
        let base = TreeData::read(&parent)?;
        base.write(&src, |name| name == "core/a.c")?;
        // The slot's writable a.c differs from the sealed parent in permissions only.
        assert!(!src.join("core/a.c").metadata()?.permissions().readonly());
        assert!(src.join("core/b.c").metadata()?.permissions().readonly());
        assert!(diff_shape(&base.shape, &TreeData::read(&src)?.shape).is_empty());

        fs::create_dir_all(src.join("probe/deep"))?;
        fs::create_dir_all(src.join("kept"))?;
        for name in ["core/a.c.probe", "probe/deep/x", "kept/y", "z"] {
            fs::write(src.join(name), "new")?;
        }
        #[cfg(unix)]
        {
            fs::write(dir.join("outside"), "keep")?;
            std::os::unix::fs::symlink(dir.join("outside"), src.join("kept/link"))?;
            permissions(&src.join("core/run.sh"), 0o755)?;
            fs::remove_file(src.join("core/b.c"))?;
        }
        let edited = TreeData::read(&src)?;
        let mut gone = vec![];
        assert!(discard_new_files(
            &src,
            &base.shape,
            &edited.shape,
            &mut gone
        )?);
        assert_eq!(gone, ["core/a.c.probe", "kept/y", "probe/deep/x", "z"]);
        assert!(!src.join("probe").exists());
        #[cfg(unix)]
        {
            let left = TreeData::read(&src)?;
            let d = diff_shape(&base.shape, &left.shape);
            assert_eq!(d.created_dir, ["kept"]);
            assert_eq!(d.created_link, ["kept/link"]);
            assert_eq!(d.deleted, ["core/b.c"]);
            assert_eq!(d.exec, ["core/run.sh"]);
            assert!(d.created.is_empty());
            assert_eq!(fs::read(dir.join("outside"))?, b"keep");

            // A folder that became a link since the shape was read.
            fs::create_dir(dir.join("away"))?;
            fs::write(dir.join("away/f"), "keep")?;
            std::os::unix::fs::symlink(dir.join("away"), src.join("moved"))?;
            let mut stale = left.shape.clone();
            stale.extend(shape(&[("moved", "dir", 0), ("moved/f", "file", 0)]));
            assert!(!discard_new_files(&src, &base.shape, &stale, &mut vec![])?);
            assert!(dir.join("away/f").exists());
        }
        // Only a new file: it is reported although no edit remains.
        let src = dir.join("probe-only");
        base.write(&src, |_| true)?;
        fs::write(src.join("probe"), "new")?;
        let discard = |gone: &mut Vec<String>| {
            discard_new_files(&src, &base.shape, &TreeData::read(&src)?.shape, gone)
        };
        let mut gone = vec![];
        assert!(discard(&mut gone)? && !discard(&mut gone)?);
        assert_eq!(gone, ["probe"]);
        // A folder without files has none to report, but it was removed.
        fs::create_dir(src.join("probe"))?;
        assert!(discard(&mut gone)?);
        assert_eq!(gone, ["probe"]);
        let left = TreeData::read(&src)?;
        assert!(diff_shape(&base.shape, &left.shape).is_empty() && left.files == base.files);
        remove_tree(&dir)
    }
}
