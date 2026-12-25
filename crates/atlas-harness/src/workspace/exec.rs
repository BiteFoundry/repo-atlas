//! Slot command invocation, build, tests, C++ indexing, and benchmark measurement.

use super::{
    FsWorkspace, Slot, TRIAGE_ATLAS, TreeData,
    adopt::{self, AtlasUse},
    cache_dirs, check_exposed, digest, load, permissions, save,
    stage_run::Clock,
    string, tree_hash,
};
use crate::{
    RunArgs,
    baseline::Manifest,
    cdb_remap::{self, Coverage, RemapPaths},
    config::{self, AtlasMode, CmdSpec, OracleV2, Sandbox, WorkloadV2},
    cpp, export, gate, ledger, load_atlas,
    measure::{self, MeasureTimeMetric, MeasuredWorkloads, WorkloadBench},
    sandbox::{self, Invocation, Mount, RunOutput, Stage},
    test_runner::{self, TestOutcome, TestReport},
};
use anyhow::{Context, Error, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

impl Slot {
    pub(super) fn name(&self) -> String {
        string(Path::new(self.work.file_name().unwrap()))
    }
    pub(super) fn attempt(&self) -> PathBuf {
        self.host.join(format!("attempt-{}", self.attempt))
    }
    pub(super) fn reports(&self) -> PathBuf {
        self.work.join(format!("reports/attempt-{}", self.attempt))
    }
    pub(super) fn src(&self) -> PathBuf {
        self.work.join(if self.attempt == 0 {
            "src"
        } else {
            "frozen-src"
        })
    }
    pub(super) fn bin(&self) -> PathBuf {
        self.work.join(if self.attempt == 0 {
            "release-bin"
        } else {
            "frozen-bin/app"
        })
    }
    pub(super) fn cdb(&self) -> PathBuf {
        if self.attempt == 0 {
            &self.work
        } else {
            &self.host
        }
        .join("cdb")
    }
    pub(super) fn init(&self) -> Result<()> {
        for d in [
            self.attempt(),
            self.reports(),
            self.work.join("tmp"),
            self.work.join("build"),
            self.work.join("gen"),
            self.work.join("frozen-bin"),
        ] {
            fs::create_dir_all(d)?;
        }
        Ok(())
    }
    pub(super) fn vars(&self) -> Vars {
        BTreeMap::from([
            ("workspace", self.src()),
            ("build_dir", self.work.join("build")),
            ("tmp", self.work.join("tmp")),
            ("gen_dir", self.work.join("gen")),
            ("cdb", self.cdb()),
            ("reports", self.reports()),
            ("cdb_out", self.reports().join("raw-cdb.json")),
            ("test_report", self.reports().join("tests.json")),
            ("bin", self.bin()),
        ])
    }
}
pub(super) type Vars = BTreeMap<&'static str, PathBuf>;
pub(super) fn render(s: &str, vars: &Vars) -> String {
    vars.iter().fold(s.to_owned(), |s, (k, v)| {
        s.replace(&format!("{{{k}}}"), &string(v))
    })
}
pub(super) fn bind(inv: &mut Invocation, src: &Path, dest: &Path, writable: bool) {
    inv.mounts.push(Mount {
        source: src.into(),
        target: dest.into(),
        writable,
        only: None,
    });
}
pub(super) fn invoke(
    fs: &FsWorkspace,
    stage: Stage,
    cmd: &CmdSpec,
    v: &Vars,
) -> Result<Invocation> {
    let cfg = &fs.config;
    let cwd = v["workspace"].join(render(cmd.cwd().unwrap_or(&cfg.execution.cwd), v));
    let mut inv = Invocation {
        cwd,
        argv: cmd.argv().iter().map(|a| render(a, v)).collect(),
        env: ["TMPDIR", "TEMP", "TMP"]
            .map(|k| (k.into(), string(&v["tmp"])))
            .into(),
        stage,
        mounts: vec![],
        stdin: vec![],
    };
    for key in [
        "workspace",
        "gen_dir",
        "cdb",
        "build_dir",
        "bin",
        "corpus",
        "tmp",
        "reports",
    ] {
        let Some(p) = v.get(key) else { continue };
        let writable = match key {
            "workspace" => matches!(inv.stage, Stage::Agent),
            "gen_dir" => matches!(inv.stage, Stage::Generate),
            "build_dir" => matches!(inv.stage, Stage::Build),
            "reports" | "tmp" => true,
            _ => false,
        };
        if matches!(inv.stage, Stage::Agent) && !matches!(key, "workspace" | "tmp") {
            continue;
        }
        if matches!(inv.stage, Stage::Generate) && !matches!(key, "workspace" | "gen_dir" | "tmp") {
            continue;
        }
        if key == "bin" && v.contains_key("after_bin")
            || key == "build_dir" && matches!(inv.stage, Stage::Index)
        {
            continue;
        }
        if p.exists() {
            bind(&mut inv, p, p, writable);
        }
    }
    if let Some(prog) = inv.argv.first().map(PathBuf::from)
        && prog.is_absolute()
        && prog.is_file()
        // The caller mounts the measured binaries itself.
        && !v.values().any(|p| *p == prog)
    {
        // Only bwrap mounts it.
        let bwrap = cfg.execution.sandbox == Sandbox::Bwrap;
        let needed = if bwrap && cfg!(target_os = "linux") {
            sandbox::needs_auto_bind(&cfg.execution, &inv, &prog)?
        } else {
            !inv.mounts.iter().any(|m| prog.starts_with(&m.target))
        };
        if needed {
            if bwrap {
                check_exposed(cfg, &fs.protected(), &inv.stage, "executable", &prog)?;
            }
            bind(&mut inv, &prog, &prog, false);
        }
    }
    Ok(inv)
}
pub(super) fn execute(fs: &FsWorkspace, inv: &Invocation) -> Result<RunOutput> {
    let out = sandbox::run_with_context(&fs.config.execution, &fs.protected(), inv)?;
    check_exit(&inv.stage, &out)?;
    Ok(out)
}
pub(super) fn check_exit(stage: &Stage, out: &RunOutput) -> Result<()> {
    let tail = || sandbox::format_output_tail(out);
    ensure!(!out.timed_out, "{stage:?} timed out ({})", tail());
    ensure!(out.exit_code == Some(0), "{stage:?} failed ({})", tail());
    Ok(())
}
/// Fails with `what` and the output of the command that left no regular file at `path`.
pub(super) fn check_file(what: &str, path: &Path, out: &RunOutput) -> Result<()> {
    ensure!(
        path.symlink_metadata().is_ok_and(|m| m.is_file()),
        "{what} {} ({})",
        path.display(),
        sandbox::format_output_tail(out)
    );
    Ok(())
}

impl FsWorkspace {
    pub(super) fn generate(&self, s: &Slot) -> Result<String> {
        let cfg = &self.config;
        let v = s.vars();
        if let Some(cmd) = &cfg.cpp.gen_cmd {
            execute(self, &invoke(self, Stage::Generate, cmd, &v)?)?;
        }
        let mut paths = RemapPaths {
            original_root: self.original_root.clone(),
            workspace: s.src(),
            gen_dir: v["gen_dir"].clone(),
            input: v["cdb_out"].clone(),
            cdb_dir: s.cdb(),
            response_roots: vec![],
        };
        let generated = TreeData::read(&paths.gen_dir)?;
        ensure!(
            generated
                .shape
                .values()
                .all(|(k, _)| !k.starts_with("link:")),
            "generated symlink"
        );
        let mut headers = Vec::new();
        for path in generated.files.keys() {
            let p = paths.gen_dir.join(path);
            permissions(&p, 0o444)?;
            headers.push(p);
        }
        generated.seal_dirs(&paths.gen_dir)?;
        for p in &cfg.workspace.static_generated_inputs {
            let dir = s.src().join(p);
            if dir.is_dir() {
                headers.extend(TreeData::read(&dir)?.files.keys().map(|n| dir.join(n)));
            } else {
                headers.push(dir);
            }
        }
        cdb_remap::check_generated(&paths, &headers)?;
        if let Some(cmd) = &cfg.cpp.cdb_cmd {
            measure::clear_output(&paths.input).map_err(Error::msg)?;
            execute(self, &invoke(self, Stage::Cdb, cmd, &v)?)?;
            // What the stage itself could read: a candidate can decide what the database names.
            let slot = ["workspace", "gen_dir", "reports", "tmp"];
            paths.response_roots = slot.map(|k| v[k].clone()).into();
            if cfg.execution.sandbox == Sandbox::Bwrap {
                let stage = cfg.execution.stage.get(&config::StageName::Cdb);
                let ro = stage.into_iter().flat_map(|s| &s.ro_paths);
                (paths.response_roots).extend(cfg.execution.ro_paths.iter().chain(ro).cloned());
            }
        } else {
            paths.input = cfg.cpp.compile_commands.clone().context("missing CDB")?;
            paths.response_roots =
                cdb_remap::static_response_roots(cfg, &self.original_root, &paths.input);
        }
        cdb_remap::remap(cfg, &paths).map_err(|e| anyhow::anyhow!("cdb_remap_failed ({e:#})"))
    }
    pub(super) fn build(&self, s: &Slot) -> Result<()> {
        let cfg = &self.config;
        let v = s.vars();
        let bin = PathBuf::from(
            render(&cfg.execution.release_bin, &v).replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        ensure!(
            bin.starts_with(&v["build_dir"]) && !bin.try_exists()?,
            "release_bin must be fresh under build_dir"
        );
        let out = execute(
            self,
            &invoke(
                self,
                Stage::Build,
                cfg.execution.build.as_ref().unwrap(),
                &v,
            )?,
        )?;
        check_file("invalid release_bin", &bin, &out)?;
        ensure!(
            bin.canonicalize()?
                .starts_with(v["build_dir"].canonicalize()?),
            "invalid release_bin {} ({})",
            bin.display(),
            sandbox::format_output_tail(&out)
        );
        fs::copy(bin, s.bin())?;
        permissions(&s.bin(), 0o555)
    }
    #[allow(dead_code)]
    pub(super) fn build_clean(&self, s: &Slot) -> Result<()> {
        self.build(s)
    }
    /// The exit code of the test command and what it reported.
    pub(super) fn tests(&self, s: &Slot) -> Result<(Option<i32>, TestOutcome)> {
        let cfg = &self.config;
        let v = s.vars();
        if let Some(cmd) = &cfg.execution.extra_check {
            execute(self, &invoke(self, Stage::Test, cmd, &v)?)?;
        }
        let inv = invoke(self, Stage::Test, cfg.execution.test.as_ref().unwrap(), &v)?;
        test_runner::run_detailed(&cfg.execution, &self.protected(), &inv, &v["test_report"])
    }
    #[allow(dead_code)]
    pub(super) fn tests_with_output(&self, s: &Slot) -> Result<(Option<i32>, TestOutcome, String)> {
        let cfg = &self.config;
        let v = s.vars();
        if let Some(cmd) = &cfg.execution.extra_check {
            execute(self, &invoke(self, Stage::Test, cmd, &v)?)?;
        }
        let inv = invoke(self, Stage::Test, cfg.execution.test.as_ref().unwrap(), &v)?;
        test_runner::run_detailed_with_output(
            &cfg.execution,
            &self.protected(),
            &inv,
            &v["test_report"],
        )
    }
    #[allow(dead_code)]
    pub(super) fn fast_test(
        &self,
        _s: &Slot,
        _selected: &[atlas_engine::TestMatch],
    ) -> Result<Option<String>> {
        Ok(None)
    }
    pub(super) fn check_base(&self, base: &atlas_model::Atlas) -> Result<()> {
        if cpp::is_cpp(base) {
            cpp::check_cpp_base_compat(
                base,
                cpp::supports_compile_units(&cpp::update_help(&self.control())?),
            )?;
        }
        Ok(())
    }
    fn scope_args(&self, c: &mut Command, v: &Vars) {
        let cfg = &self.config.cpp;
        c.arg("--symlinks")
            .arg(if cfg.symlinks == config::Symlinks::Keep {
                "keep"
            } else {
                "resolve"
            });
        for (flag, values) in [
            ("--include-root", &cfg.include_roots),
            ("--path-map", &cfg.path_map),
        ] {
            for x in values {
                c.arg(flag).arg(render(x, v));
            }
        }
    }
    pub(super) fn index(
        &self,
        s: &Slot,
        id: &str,
        parent: Option<&Path>,
        is_s0: bool,
        cache_errors: bool,
    ) -> Result<(PathBuf, Coverage)> {
        let cfg = &self.config.cpp;
        let v = s.vars();
        let s0_cache = self.s0().host.join("atlas-cache");
        let cache = match &cfg.cache_dir {
            Some(dir) => dir.clone(),
            None if s0_cache.is_dir() => s0_cache,
            None => s.host.join("atlas-cache"),
        };
        let mut base_report = None;
        if let Some(base) = parent
            && cpp::supports_v060_update(&cpp::update_help(&self.control())?)
        {
            base_report = Some(base.join("coverage.json"));
        }
        let command = || {
            let mut c = self.control_cmd();
            let src = s.src().join(&self.config.workspace.source_subdir);
            if let Some(base) = parent {
                c.arg("update")
                    .arg(base.join("base.json"))
                    .arg(src)
                    .arg("--changed-files-json")
                    .arg(s.attempt().join("changed-files.json"));
                if let Some(report) = &base_report {
                    c.arg("--base-report").arg(report);
                }
            } else {
                c.arg("build")
                    .arg(src)
                    .args(["--lang", "cpp", "--snapshot-id", id]);
                if cache_errors {
                    c.arg("--cache-errors");
                }
            }
            c.current_dir(&s.host)
                .args(["--no-git", "--no-cmake", "--compile-commands"])
                .arg(s.cdb().join("compile_commands.json"))
                .arg("--cache-dir")
                .arg(&cache);
            self.scope_args(&mut c, &v);
            for (on, flag) in [(cfg.no_ir, "--no-ir"), (cfg.fast_pch, "--fast-pch")] {
                if on {
                    c.arg(flag);
                }
            }
            if let Some(n) = cfg.jobs {
                c.arg("--jobs").arg(n.to_string());
            }
            if let Some(size) = &cfg.max_rss {
                c.arg("--max-rss").arg(size);
            }
            c
        };
        if cfg.pch_warm && is_s0 && parent.is_none() {
            gate::run(command().arg("--pch-warm")).map_err(Error::msg)?;
        }
        let (out, report) = if parent.is_some() {
            (
                s.attempt().join("delta.json"),
                s.attempt().join("update-report.json"),
            )
        } else {
            (
                s.attempt().join("build.json"),
                s.host.join("build-report.json"),
            )
        };
        let tmp = gate::Pending::new(&out);
        let report = gate::Pending::new(&report);
        gate::run(
            command()
                .arg("--report")
                .arg(&report.path)
                .arg("--out")
                .arg(&tmp.path),
        )
        .map_err(Error::msg)?;
        let coverage = load(&report.path)?;
        report.publish().map_err(Error::msg)?;
        tmp.publish().map_err(Error::msg)?;
        Ok((out, coverage))
    }
    pub(super) fn index_vars(&self, s: &Slot, id: &str) -> Vars {
        let mut v = s.vars();
        let cache = self.config.cpp.cache_dir.clone();
        v.extend([
            (
                "source_root",
                s.src().join(&self.config.workspace.source_subdir),
            ),
            ("cdb_file", s.cdb().join("compile_commands.json")),
            ("atlas_out", s.reports().join("index-atlas.json")),
            ("report_out", s.reports().join("index-report.json")),
            ("snapshot_id", id.into()),
            (
                "cache_dir",
                cache.unwrap_or_else(|| s.work.join("tmp/atlas-cache")),
            ),
        ]);
        v
    }
    /// Index S0 with cpp.index_cmd in place of the frozen control binary.
    fn index_external(
        &self,
        s: &Slot,
        m: &Manifest,
        cmd: &CmdSpec,
    ) -> Result<(atlas_model::Atlas, Coverage)> {
        let v = self.index_vars(s, &m.snapshot_id);
        let (out, report) = (&v["atlas_out"], &v["report_out"]);
        for path in [out, report] {
            measure::clear_output(path).map_err(Error::msg)?;
        }
        let mut inv = invoke(self, Stage::Index, cmd, &v)?;
        for dir in cache_dirs(&self.config) {
            fs::create_dir_all(&dir)?;
            bind(&mut inv, &dir, &dir, true);
        }
        let ran = execute(self, &inv)?;
        check_file("cpp.index_cmd did not write", out, &ran)?;
        let has_report = report.symlink_metadata().is_ok();
        if has_report {
            check_file("cpp.index_cmd report is not a regular file", report, &ran)?;
        }
        let mut base = load_atlas(out)?;
        self.check_base(&base)?;
        let report = has_report.then_some(report.as_path());
        let diff = self.compare_atlas(s, m, &base, report, AtlasMode::Strict)?;
        let problems = diff.problems();
        ensure!(problems.is_empty(), "{}", problems.join("\n"));
        let cov = adopt_atlas(&mut base, report, diff)?;
        Ok((base, cov))
    }
    /// Compare an atlas made outside this run with S0.
    fn compare_atlas(
        &self,
        s: &Slot,
        m: &Manifest,
        base: &atlas_model::Atlas,
        report: Option<&Path>,
        mode: AtlasMode,
    ) -> Result<adopt::AdoptDiff> {
        let cfg = &self.config;
        let mut units: Vec<String> = vec![];
        if cpp::is_cpp(base) {
            let mut c = self.control_cmd();
            c.args(["cdb", "units"])
                .arg(s.src().join(&cfg.workspace.source_subdir))
                .arg("--compile-commands")
                .arg(s.cdb().join("compile_commands.json"));
            self.scope_args(&mut c, &s.vars());
            let out = gate::run(&mut c).map_err(|e| {
                Error::msg(format!(
                    "upgrade --control-bin to 0.5.7+ to verify supplied/index_cmd compile units: {e}"
                ))
            })?;
            units = serde_json::from_str(&out).context("cdb units output")?;
        }
        let strip = adopt::resolve_strip_prefix(
            mode,
            cfg.cpp.atlas_strip_prefix.as_deref(),
            &cfg.workspace.source_subdir,
            base,
            m,
        );
        Ok(adopt::analyze_adopt_diff(base, report, m, &units, strip))
    }
    /// S0's atlas and its coverage. `supplied` is --atlas.
    pub(super) fn index_s0(
        &self,
        a: &RunArgs,
        m: &Manifest,
        supplied: Option<atlas_model::Atlas>,
        summary: &mut Value,
    ) -> Result<(atlas_model::Atlas, Coverage)> {
        let (s, cfg) = (self.s0(), &self.config.cpp);
        let mut cache_errors = cfg.cache_errors;
        summary["indexSource"] = json!("builtin");
        if let Some(mut atlas) = supplied {
            let report = self.supplied_report(a);
            let diff = self.compare_atlas(&s, m, &atlas, report, cfg.atlas_mode)?;
            eprint!("{}", adopt::format_adopt_diff_table(&diff));
            summary["atlasAdopt"] = json!(diff);
            // An atlas without units takes them from the report.
            if cfg.atlas_mode == AtlasMode::Strict
                && !(cpp::base_units(&atlas).is_empty() && report.is_some())
            {
                self.check_base(&atlas)
                    .map_err(|e| anyhow::anyhow!("{e:#}\n{}", adopt::MODE_HINT))?;
            }
            let used = adopt::decide_atlas_use(cfg.atlas_mode, &diff)?;
            summary["indexSkipped"] = json!(used == AtlasUse::Adopt);
            match used {
                AtlasUse::Adopt => {
                    summary["indexSource"] = json!("supplied");
                    let cov = adopt_atlas(&mut atlas, report, diff)?;
                    return Ok((atlas, cov));
                }
                AtlasUse::IndexS0 => (),
                AtlasUse::IndexS0AndTriage => save(
                    &s.work.join(TRIAGE_ATLAS),
                    &adopt::normalize_triage_atlas(atlas, &diff.strip_prefix)?,
                )?,
            }
            cache_errors = used.cache_errors(cache_errors);
        } else if let Some(cmd) = &cfg.index_cmd {
            summary["indexSource"] = json!("index_cmd");
            return self.index_external(&s, m, cmd);
        }
        let (built, cov) = self.index(&s, &m.snapshot_id, None, true, cache_errors)?;
        let base = load_atlas(&built)?;
        self.check_base(&base)?;
        check_snapshot(&base, m)?;
        Ok((base, cov))
    }
}
/// The coverage of an atlas that describes S0. The report fills in the compileConfig.units that an
/// atlas from 0.5.3 lacks.
fn adopt_atlas(
    base: &mut atlas_model::Atlas,
    report: Option<&Path>,
    diff: adopt::AdoptDiff,
) -> Result<Coverage> {
    if let Some((coverage, units)) = diff.legacy {
        base.compile_config.get_or_insert_default().units = units;
        return Ok(coverage);
    }
    match report {
        Some(path) => cdb_remap::load_full_report(path, base),
        None => Ok(cpp::assumed_coverage(base)),
    }
}
pub(super) fn completed(outcome: TestOutcome) -> Result<TestReport> {
    match outcome {
        TestOutcome::Completed(t) => Ok(t),
        TestOutcome::RunnerError(e) => bail!("{e}"),
    }
}
fn check_snapshot(base: &atlas_model::Atlas, m: &Manifest) -> Result<()> {
    ensure!(
        base.snapshot
            .as_ref()
            .is_some_and(|v| v.id == m.snapshot_id),
        "S0 snapshot.id mismatch: name this S0 with repo-atlas migrate --snapshot-id {} or omit --atlas",
        m.snapshot_id
    );
    Ok(())
}

pub(super) struct Bench<'a> {
    pub(super) fs: &'a FsWorkspace,
    pub(super) slot: &'a Slot,
    pub(super) before: PathBuf,
    pub(super) corpus: &'a Path,
    pub(super) clock: Option<&'a Clock>,
    /// Set once hyperfine said that this host counts no instructions.
    pub(super) wall_only: Cell<bool>,
}
impl Bench<'_> {
    fn requested(&self) -> MeasureTimeMetric {
        match self.fs.config.gate.time_metric {
            config::TimeMetric::Wall => MeasureTimeMetric::Wall,
            config::TimeMetric::Instructions => MeasureTimeMetric::Instructions,
        }
    }
    fn requires_rss(&self, w: &WorkloadV2) -> bool {
        let global = self.fs.config.rsi.objective;
        measure::requires_rss(measure::effective_objective(global, w.objective))
    }
    fn trial(
        &self,
        w: &WorkloadV2,
        after: bool,
        seq: usize,
        lock: Option<MeasureTimeMetric>,
        requested: MeasureTimeMetric,
    ) -> Result<Option<measure::RunMetrics>> {
        if let Some(clock) = self.clock {
            clock.check(self.fs)?;
        }
        let cfg = &self.fs.config;
        let s = self.slot;
        let dir = s.reports().join(format!("trial-{}-{seq}", w.name));
        fs::create_dir(&dir)?;
        let mut v = s.vars();
        let golden = self
            .fs
            .private()
            .join("baseline")
            .join(format!("{}.out", w.name));
        let mut mounts = Vec::new();
        for (key, path, alias) in [
            ("before_bin", self.before.clone(), "/bench/before-bin"),
            ("after_bin", s.bin(), "/bench/after-bin"),
        ] {
            let target = if cfg.execution.sandbox == Sandbox::Bwrap {
                PathBuf::from(alias)
            } else {
                path.clone()
            };
            v.insert(key, target.clone());
            if !mounts.iter().any(|m: &Mount| m.target == target) {
                mounts.push(Mount {
                    source: path,
                    target,
                    writable: false,
                    only: None,
                });
            }
        }
        v.extend([
            (
                "bin",
                v[if after { "after_bin" } else { "before_bin" }].clone(),
            ),
            ("corpus", self.corpus.into()),
            ("reports", dir.clone()),
            ("out", dir.join("out")),
            ("actual", dir.join("out")),
            ("expected", golden.clone()),
        ]);
        let argv: Vec<_> = measure::parse_direct_cmd(&w.cmd)
            .map_err(Error::msg)?
            .iter()
            .map(|x| render(x, &v))
            .collect();
        let json = dir.join("argv.json");
        let metrics = dir.join("metrics.json");
        let invocation = |stage, cmd: &CmdSpec| -> Result<Invocation> {
            let compare = matches!(stage, Stage::Compare);
            let mut inv = invoke(self.fs, stage, cmd, &v)?;
            if cmd.cwd().is_none()
                && let Some(cwd) = &w.cwd
            {
                inv.cwd = v["workspace"].join(render(cwd, &v));
            }
            for a in &mut inv.argv {
                *a = measure::render_workload(a, &w.name, &argv, &json, &metrics);
            }
            for m in &mounts {
                bind(&mut inv, &m.source, &m.target, false);
            }
            if compare {
                bind(&mut inv, &golden, &golden, false);
            }
            Ok(inv)
        };
        let run = |stage, cmd: &CmdSpec| execute(self.fs, &invocation(stage, cmd)?);
        let out = &v["out"];
        if seq == 0 {
            let result = run(Stage::Measure, &CmdSpec::Args(argv.clone()))?;
            let bytes = if w.oracle == OracleV2::StdoutEqual {
                result.stdout
            } else {
                check_file("invalid oracle output", out, &result)?;
                fs::read(out)?
            };
            if lock.is_none() {
                export::atomic(&golden, &bytes)?;
            } else if w.oracle == OracleV2::Custom {
                ensure!(
                    measure::run_custom_comparator(&s.src(), w, |cmd| run(Stage::Compare, cmd))?,
                    "custom oracle failed"
                );
            } else {
                measure::compare_oracle_bytes(&w.name, &fs::read(golden)?, &bytes)
                    .map_err(Error::msg)?;
            }
            return Ok(None);
        }
        measure::write_workload_argv_json(&json, &argv)?;
        let rss = self.requires_rss(w);
        let output = (w.oracle != OracleV2::StdoutEqual).then_some(out.as_path());
        let m = if let Some(cmd) = &cfg.execution.benchmark {
            measure::run_custom_measure_trial(&metrics, output, lock, rss, || {
                run(Stage::Measure, cmd)
            })?
        } else {
            // S0 finds out whether the host counts instructions. A lock on them allows no other metric.
            let probe = cfg!(unix)
                && lock.is_none()
                && requested == MeasureTimeMetric::Instructions
                && !self.wall_only.get();
            let hyperfine = |names: &str| {
                let options = [
                    "hyperfine",
                    "--runs",
                    "1",
                    "--shell=none",
                    "--metrics",
                    names,
                ];
                let files = ["--export-json", "{measure_out}", "{workload_cmd}"];
                let cmd = options.into_iter().chain(files).map(str::to_owned);
                let cmd = CmdSpec::Args(cmd.collect());
                measure::run_hyperfine_trial(&metrics, output, lock, rss, || {
                    let inv = invocation(Stage::Measure, &cmd)?;
                    let out =
                        sandbox::run_with_context(&cfg.execution, &self.fs.protected(), &inv)?;
                    let refused = probe
                        && !out.timed_out
                        && out.exit_code != Some(0)
                        && measure::is_metric_unsupported_error(&String::from_utf8_lossy(
                            &out.stderr,
                        ));
                    if refused {
                        self.wall_only.set(true);
                    }
                    check_exit(&inv.stage, &out)?;
                    Ok(out)
                })
            };
            let plain = if cfg!(windows) {
                "time_wall_clock"
            } else {
                "time_wall_clock,memory_peak_resident"
            };
            let locked = cfg!(unix) && lock == Some(MeasureTimeMetric::Instructions);
            if probe || locked {
                match hyperfine("instructions,time_wall_clock,memory_peak_resident") {
                    Err(_) if probe && self.wall_only.get() => hyperfine(plain)?,
                    result => result?,
                }
            } else {
                hyperfine(plain)?
            }
        };
        Ok(Some(m))
    }
    pub(super) fn measure_baseline(&self) -> Result<Vec<Value>> {
        let cfg = &self.fs.config;
        let dir = self.fs.private().join("baseline");
        let mut locks = BTreeMap::new();
        let mut trials = vec![];
        let requested = self.requested();
        for w in &cfg.workloads {
            self.trial(w, true, 0, None, requested)?;
            let m = self.trial(w, true, 1, None, requested)?.unwrap();
            let instructions =
                measure::locked_metric(requested, m)? == MeasureTimeMetric::Instructions;
            locks.insert(w.name.clone(), instructions);
            trials.push(json!({"name":w.name, "metric":if instructions {"instructions"} else {"wall"},
                "requestedMetric":requested.name(),
                "initialTrial":{"timeWall":m.time_wall,"instructions":m.instructions,"rssBytes":m.rss_bytes},
                "oracleSha256":digest(&dir.join(format!("{}.out",w.name)))?}));
        }
        save(&dir.join("metrics.json"), &locks)?;
        Ok(trials)
    }

    fn pairs(
        &self,
        w: &WorkloadV2,
        instructions: bool,
        requested: MeasureTimeMetric,
    ) -> Result<WorkloadBench> {
        let lock = if instructions {
            MeasureTimeMetric::Instructions
        } else {
            MeasureTimeMetric::Wall
        };
        self.trial(w, true, 0, Some(lock), requested)?;
        let mut seq = 0;
        let pairs = self.fs.config.gate.ab_pairs;
        let rss = self.requires_rss(w);
        measure::measure_pairs_with_lock(&w.name, requested, Some(lock), pairs, rss, |after| {
            seq += 1;
            self.trial(w, after, seq, Some(lock), requested)
                .map(Option::unwrap)
                .map_err(|e| format!("{e:#}"))
        })
        .map_err(Error::msg)
    }
    /// Measures the training workloads into `row["workloads"]`, then the holdouts into
    /// `row["holdouts"]`, the only place that names a holdout or its error. What was measured need
    /// not have passed: see its verdict.
    pub(super) fn measure(&self, row: &mut Value) -> Result<MeasuredWorkloads> {
        let cfg = &self.fs.config;
        let locks: BTreeMap<String, bool> = load(&self.fs.private().join("baseline/metrics.json"))?;
        let of = |holdout| cfg.workloads.iter().filter(move |w| w.holdout == holdout);
        let requested = self.requested();
        let train: Vec<_> = of(false)
            .map(|w| self.pairs(w, locks[&w.name], requested))
            .collect::<Result<_>>()?;
        let mut holdout = Vec::new();
        for w in of(true) {
            match self.pairs(w, locks[&w.name], requested) {
                Ok(b) => holdout.push(b),
                Err(e) => {
                    let mut all = json!(holdout);
                    let failed = json!({"name":w.name,"error":format!("{e:#}")});
                    all.as_array_mut().unwrap().push(failed);
                    row["workloads"] = json!(train);
                    row["holdouts"] = all;
                    bail!(ledger::HOLDOUT_FAILED);
                }
            }
        }
        let (obj, limits) = gate::thresholds(cfg.rsi.objective, &cfg.gate);
        let own = config::workload_objectives(&cfg.workloads);
        let measured = MeasuredWorkloads::new(obj, &own, &limits, train, holdout);
        row["workloads"] = json!(measured.train);
        if !measured.holdout.is_empty() {
            row["holdouts"] = json!(measured.holdout);
        }
        Ok(measured)
    }
}

pub(super) fn tuple(dir: &Path) -> Result<Value> {
    let mut v = json!({"source":tree_hash(&dir.join("src"))?,"gen":tree_hash(&dir.join("gen"))?,"cdb":tree_hash(&dir.join("cdb"))?,
        "binary":digest(&dir.join("release-bin"))?,"atlas":digest(&dir.join("base.json"))?,"coverage":digest(&dir.join("coverage.json"))?,"tests":digest(&dir.join("tests.json"))?});
    let triage = dir.join(TRIAGE_ATLAS);
    if triage.try_exists()? {
        v["triageAtlas"] = json!(digest(&triage)?);
    }
    Ok(v)
}
