//! Slot command invocation, build, tests, C++ indexing, and benchmark measurement.

use super::{
    FsWorkspace, Slot, TRIAGE_ATLAS,
    adopt::{self, AtlasUse},
    cache_dirs, check_exposed, digest, load, permissions, save,
    stage_run::Clock,
    string,
    tree::{regular_files, scan_shape, seal_generated_tree},
    tree_hash,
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
use atlas_engine::TestMatch;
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
    /// The source that the stages read: the baseline's, or a candidate's as it was frozen. It has
    /// one name in every slot, which a compiler cache finds in the paths it reads.
    pub(super) fn src(&self) -> PathBuf {
        self.work.join("src")
    }
    /// The copy that the agent of a candidate edits.
    pub(super) fn edit_src(&self) -> PathBuf {
        self.work.join("edit-src")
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
        let mut headers: Vec<PathBuf> = seal_generated_tree(&paths.gen_dir)?
            .into_iter()
            .map(|path| paths.gen_dir.join(path))
            .collect();
        for p in &cfg.workspace.static_generated_inputs {
            let dir = s.src().join(p);
            if dir.is_dir() {
                let shape = scan_shape(&dir)?;
                headers.extend(regular_files(&shape.entries).map(|n| dir.join(n)));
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
        self.build_with_cache(s, true)
    }
    /// `build` without `execution.compiler_cache_dir` or any ccache: every object is compiled here.
    pub(super) fn build_clean(&self, s: &Slot) -> Result<()> {
        self.build_with_cache(s, false)
    }
    /// The build command of the slot. With `use_cache` it gets `execution.compiler_cache_dir`,
    /// writable, and ccache's variables for it. No other stage gets either.
    fn build_invocation(&self, s: &Slot, v: &Vars, use_cache: bool) -> Result<Invocation> {
        let cfg = &self.config;
        let build = cfg.execution.build.as_ref().unwrap();
        let mut inv = invoke(self, Stage::Build, build, v)?;
        if use_cache && let Some(dir) = &cfg.execution.compiler_cache_dir {
            if cfg.execution.sandbox == Sandbox::Bwrap {
                check_exposed(
                    cfg,
                    &self.protected(),
                    &inv.stage,
                    "compiler_cache_dir",
                    dir,
                )?;
            }
            // bwrap resolves what it mounts.
            fs::create_dir_all(dir)
                .with_context(|| format!("compiler_cache_dir {}", dir.display()))?;
            bind(&mut inv, dir, dir, true);
            for (key, value) in [
                ("CCACHE_DIR", string(dir)),
                // src, build and gen read the same in every slot, the baseline's too.
                ("CCACHE_BASEDIR", string(&s.work)),
                ("CCACHE_NOHASHDIR", "1".into()),
            ] {
                // The sandbox applies these after [execution.env], whose values are the user's.
                if !cfg.execution.env.contains_key(key) {
                    inv.env.insert(key.into(), value);
                }
            }
        }
        if !use_cache {
            // Also when the build command calls ccache by itself.
            inv.env.insert("CCACHE_DISABLE".into(), "1".into());
        }
        Ok(inv)
    }
    fn build_with_cache(&self, s: &Slot, use_cache: bool) -> Result<()> {
        let cfg = &self.config;
        let v = s.vars();
        let bin = PathBuf::from(
            render(&cfg.execution.release_bin, &v).replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        ensure!(
            bin.starts_with(&v["build_dir"]) && !bin.try_exists()?,
            "release_bin must be fresh under build_dir"
        );
        let out = execute(self, &self.build_invocation(s, &v, use_cache)?)?;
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
    /// The exit code of the test command and what it reported.
    pub(super) fn tests(&self, s: &Slot) -> Result<(Option<i32>, TestOutcome)> {
        self.tests_with_output(s)
            .map(|(code, outcome, _)| (code, outcome))
    }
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
    /// `execution.fast_test` for the selected tests. None without the command, and when it names
    /// the selected tests and there is none, or more than its placeholder holds.
    fn fast_test_invocation(&self, s: &Slot, selected: &[TestMatch]) -> Result<Option<Invocation>> {
        const FILE: &str = "{selected_tests_file}";
        const REGEX: &str = "{selected_tests_regex}";
        let Some(cmd) = &self.config.execution.fast_test else {
            return Ok(None);
        };
        let uses = |key: &str| cmd.argv().iter().any(|a| a.contains(key));
        let regex = cpp::selected_tests_regex(selected);
        if uses(REGEX) && regex.is_none() || uses(FILE) && selected.is_empty() {
            return Ok(None);
        }
        let mut v = s.vars();
        if uses(FILE) {
            let path = s.reports().join("selected-tests.txt");
            let names: String = selected.iter().map(|t| format!("{}\n", t.name)).collect();
            fs::write(&path, names)?;
            v.insert("selected_tests_file", path);
        }
        let mut inv = invoke(self, Stage::Test, cmd, &v)?;
        // Last, and not as a path: a test name is not a template.
        if let Some(regex) = &regex {
            for arg in &mut inv.argv {
                *arg = arg.replace(REGEX, regex);
            }
        }
        Ok(Some(inv))
    }
    /// Runs `execution.fast_test` before the benchmark. Some is why the candidate failed it; None
    /// is a pass, or nothing to run. A timeout is an error, as it is for every other command.
    pub(super) fn fast_test(&self, s: &Slot, selected: &[TestMatch]) -> Result<Option<String>> {
        let cfg = &self.config.execution;
        let Some(inv) = self.fast_test_invocation(s, selected)? else {
            return Ok(None);
        };
        let out = sandbox::run_with_context(cfg, &self.protected(), &inv)?;
        let tail = sandbox::format_output_tail(&out);
        let seconds = cfg.command_timeout_seconds;
        ensure!(
            !out.timed_out,
            "stage test timed out after {seconds}s ({tail})"
        );
        Ok((out.exit_code != Some(0)).then(|| {
            let prefix = ledger::FAST_TEST_FAIL_PREFIX;
            format!("{prefix}failed (exit {:?}):\n{tail}", out.exit_code)
        }))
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

#[cfg(test)]
mod tests {
    use super::super::remove_tree;
    use super::*;
    use crate::{config::ConfigV2, fixture::temp};

    fn args(argv: &[&str]) -> CmdSpec {
        CmdSpec::Args(argv.iter().map(|a| a.to_string()).collect())
    }
    fn test(name: &str) -> TestMatch {
        TestMatch {
            name: name.into(),
            krate: None,
            framework: None,
            source: "static".into(),
            distance: None,
            entry: None,
        }
    }
    /// A run in a new folder whose commands are lines of the system's shell, and its first slot.
    fn workspace(name: &str) -> Result<(FsWorkspace, Slot)> {
        let run_dir = config::normalized(&temp(name))?;
        let mut config = ConfigV2::default();
        config.execution.sandbox = Sandbox::Custom;
        config.execution.sandbox_cmd = Some(args(if cfg!(windows) {
            &["cmd.exe", "/D", "/C"]
        } else {
            &["/bin/sh", "-c"]
        }));
        config.execution.command_timeout_seconds = 60;
        config.execution.release_bin = "{build_dir}/app".into();
        let ws = FsWorkspace {
            cli_root: run_dir.join("original"),
            original_root: run_dir.join("original"),
            run_dir,
            config,
            memory_file: None,
            coverage: None,
        };
        fs::create_dir_all(ws.run_dir.join("work"))?;
        fs::create_dir_all(ws.private().join("work-host"))?;
        let s = slot(&ws, "slot-0")?;
        Ok((ws, s))
    }
    fn slot(ws: &FsWorkspace, id: &str) -> Result<Slot> {
        let s = ws.slot(id, 0)?;
        fs::create_dir(s.src())?;
        s.init()?;
        Ok(s)
    }
    fn fast_argv(
        ws: &mut FsWorkspace,
        s: &Slot,
        cmd: &[&str],
        selected: &[TestMatch],
    ) -> Result<Option<Vec<String>>> {
        ws.config.execution.fast_test = Some(args(cmd));
        let inv = ws.fast_test_invocation(s, selected)?;
        assert!(inv.iter().all(|inv| matches!(inv.stage, Stage::Test)));
        Ok(inv.map(|inv| inv.argv))
    }
    fn fast(
        ws: &mut FsWorkspace,
        s: &Slot,
        cmd: &[&str],
        selected: &[TestMatch],
    ) -> Result<Option<String>> {
        ws.config.execution.fast_test = Some(args(cmd));
        ws.fast_test(s, selected)
    }

    #[test]
    fn the_compiler_cache_is_for_the_cached_build_alone() -> Result<()> {
        let (mut ws, s) = workspace("exec-cache-mount")?;
        let cache = ws.run_dir.join("cache/ccache");
        ws.config.execution.build = Some(args(&["build"]));
        ws.config.execution.compiler_cache_dir = Some(cache.clone());
        let v = s.vars();
        let mounted = |inv: &Invocation| {
            let cache = |p: &Path| p.starts_with(&cache) || cache.starts_with(p);
            inv.mounts
                .iter()
                .any(|m| cache(&m.source) || cache(&m.target))
        };
        let ccache = |inv: &Invocation| -> Vec<(String, String)> {
            let named = inv.env.iter().filter(|(k, _)| k.contains("CCACHE"));
            named.map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let pair = |k: &str, v: String| (k.to_owned(), v);

        let cached = ws.build_invocation(&s, &v, true)?;
        assert!(cache.is_dir());
        let binds: Vec<_> = cached.mounts.iter().filter(|m| m.source == cache).collect();
        assert!(matches!(binds[..], [m] if m.target == cache && m.writable));
        assert_eq!(
            ccache(&cached),
            [
                pair("CCACHE_BASEDIR", string(&s.work)),
                pair("CCACHE_DIR", string(&cache)),
                pair("CCACHE_NOHASHDIR", "1".into()),
            ]
        );

        let disabled = [pair("CCACHE_DISABLE", "1".into())];
        let clean = ws.build_invocation(&s, &v, false)?;
        assert!(!mounted(&clean));
        assert_eq!(ccache(&clean), disabled);
        for stage in [
            Stage::Agent,
            Stage::Generate,
            Stage::Cdb,
            Stage::Index,
            Stage::Test,
            Stage::Measure,
            Stage::Profile,
            Stage::Compare,
        ] {
            let inv = invoke(&ws, stage, &args(&["tool"]), &v)?;
            assert!(!mounted(&inv) && ccache(&inv).is_empty(), "{:?}", inv.stage);
        }
        ws.config.execution.fast_test = Some(args(&["smoke"]));
        let smoke = ws.fast_test_invocation(&s, &[])?.unwrap();
        assert!(!mounted(&smoke) && ccache(&smoke).is_empty());

        // What [execution.env] names is the user's: only the rest is added.
        for key in ["CCACHE_DIR", "CCACHE_BASEDIR"] {
            ws.config.execution.env.insert(key.into(), "user".into());
        }
        let user = ws.build_invocation(&s, &v, true)?;
        assert!(mounted(&user));
        assert_eq!(ccache(&user), [pair("CCACHE_NOHASHDIR", "1".into())]);
        ws.config.execution.env.clear();

        // Without a cache folder a build keeps whatever ccache the user has: only a clean one
        // turns it off.
        ws.config.execution.compiler_cache_dir = None;
        let own = ws.build_invocation(&s, &v, true)?;
        assert!(!mounted(&own) && ccache(&own).is_empty());
        assert_eq!(ccache(&ws.build_invocation(&s, &v, false)?), disabled);

        // bwrap would hand the build a writable folder of the run's own: refused, and not made.
        let private = ws.private().join("ccache");
        ws.config.execution.sandbox = Sandbox::Bwrap;
        ws.config.execution.compiler_cache_dir = Some(private.clone());
        let err = ws.build_invocation(&s, &v, true).unwrap_err();
        assert!(format!("{err:#}").contains("compiler_cache_dir"), "{err:#}");
        assert!(!private.exists());
        assert_eq!(ccache(&ws.build_invocation(&s, &v, false)?), disabled);
        remove_tree(&ws.run_dir)
    }

    #[test]
    fn a_build_runs_with_the_cache_variables_and_a_clean_build_without() -> Result<()> {
        let (mut ws, s) = workspace("exec-cache-env")?;
        let cache = ws.run_dir.join("ccache");
        // The binary is the environment that the build ran in.
        ws.config.execution.build = Some(args(&[if cfg!(windows) {
            "set > {build_dir}\\app"
        } else {
            "env > {build_dir}/app"
        }]));
        ws.config.execution.compiler_cache_dir = Some(cache.clone());
        let user = ("CCACHE_NOHASHDIR".to_owned(), "user".to_owned());
        ws.config.execution.env = BTreeMap::from([user]);
        let built = |s: &Slot| -> Result<Vec<String>> {
            // Not UTF-8 on every host: the rest of the environment is the host's.
            let env = fs::read(s.bin())?;
            let env = String::from_utf8_lossy(&env);
            Ok(env.lines().map(str::to_owned).collect())
        };
        let ours = |s: &Slot| {
            [
                format!("CCACHE_DIR={}", cache.display()),
                format!("CCACHE_BASEDIR={}", s.work.display()),
            ]
        };
        ws.build(&s)?;
        let env = built(&s)?;
        assert!(ours(&s).iter().all(|kv| env.contains(kv)), "{env:?}");
        assert!(env.contains(&"CCACHE_NOHASHDIR=user".to_owned()), "{env:?}");

        let clean = slot(&ws, "slot-1")?;
        ws.build_clean(&clean)?;
        let env = built(&clean)?;
        assert!(!ours(&clean).iter().any(|kv| env.contains(kv)), "{env:?}");
        assert!(env.contains(&"CCACHE_NOHASHDIR=user".to_owned()), "{env:?}");
        assert!(env.contains(&"CCACHE_DISABLE=1".to_owned()), "{env:?}");
        assert!(
            !built(&s)?
                .iter()
                .any(|kv| kv.starts_with("CCACHE_DISABLE="))
        );
        remove_tree(&ws.run_dir)
    }

    #[test]
    fn fast_test_names_the_selected_tests_or_does_not_run() -> Result<()> {
        let (mut ws, s) = workspace("exec-fast-select")?;
        let selected = [test("Store.Get"), test("Math/Add.Sum(1+2)")];
        let many: Vec<TestMatch> = (0..2000)
            .map(|i| test(&format!("Suite.number_{i}")))
            .collect();
        let file = s.reports().join("selected-tests.txt");
        assert_eq!(ws.fast_test(&s, &selected)?, None, "no command");

        let by_file = ["run", "--from={selected_tests_file}"];
        assert_eq!(
            fast_argv(&mut ws, &s, &by_file, &selected)?.unwrap(),
            ["run", &format!("--from={}", file.display())]
        );
        assert_eq!(fs::read_to_string(&file)?, "Store.Get\nMath/Add.Sum(1+2)\n");
        let by_regex = [
            "ctest",
            "--test-dir",
            "{build_dir}",
            "-R",
            "{selected_tests_regex}",
        ];
        assert_eq!(
            fast_argv(&mut ws, &s, &by_regex, &selected)?.unwrap(),
            [
                "ctest",
                "--test-dir",
                &string(&s.work.join("build")),
                "-R",
                r"^(Store\.Get|Math/Add\.Sum\(1\+2\))$"
            ]
        );

        // No test to name, or more than a command line holds: the full tests decide.
        fs::remove_file(&file)?;
        assert_eq!(fast_argv(&mut ws, &s, &by_file, &[])?, None);
        assert_eq!(fast_argv(&mut ws, &s, &by_regex, &[])?, None);
        assert_eq!(fast_argv(&mut ws, &s, &by_regex, &many)?, None);
        let both = ["run", "{selected_tests_file}", "{selected_tests_regex}"];
        assert_eq!(fast_argv(&mut ws, &s, &both, &many)?, None);
        assert!(!file.exists());
        assert!(fast_argv(&mut ws, &s, &by_file, &many)?.is_some());
        assert_eq!(fs::read_to_string(&file)?.lines().count(), many.len());
        // A command that names none runs whatever was selected.
        for selected in [&selected[..], &[]] {
            assert_eq!(
                fast_argv(&mut ws, &s, &["smoke"], selected)?.unwrap(),
                ["smoke"]
            );
        }
        remove_tree(&ws.run_dir)
    }

    #[test]
    fn fast_test_passes_or_fails_with_the_output_and_a_timeout_is_an_error() -> Result<()> {
        let (mut ws, s) = workspace("exec-fast-run")?;
        let selected = [test("Store.Get")];
        // A missing file fails either command, as the placeholder left as it is would.
        let read: &[&str] = if cfg!(windows) {
            &["type", "{selected_tests_file}"]
        } else {
            &["grep -qx Store.Get \"$0\"", "{selected_tests_file}"]
        };
        assert_eq!(fast(&mut ws, &s, read, &selected)?, None);
        #[cfg(unix)]
        {
            let equal = ["test \"$0\" = '^(Store\\.Get)$'", "{selected_tests_regex}"];
            assert_eq!(fast(&mut ws, &s, &equal, &selected)?, None);
        }
        // The command without a placeholder runs with no test selected: here it fails.
        let failing = ["echo out&& echo err 1>&2&& exit 3"];
        assert_eq!(
            fast(&mut ws, &s, &failing, &[])?.unwrap(),
            format!(
                "{}failed (exit Some(3)):\nexit=Some(3)\nstderr:\nerr\nstdout:\nout",
                ledger::FAST_TEST_FAIL_PREFIX
            )
        );
        assert_eq!(fast(&mut ws, &s, &["exit 0"], &[])?, None);

        ws.config.execution.command_timeout_seconds = 1;
        let slow: &[&str] = if cfg!(windows) {
            &["ping", "-n", "30", "127.0.0.1"]
        } else {
            &["sleep 30"]
        };
        let err = fast(&mut ws, &s, slow, &[]).unwrap_err().to_string();
        assert!(
            err.starts_with("stage test timed out after 1s (exit="),
            "{err}"
        );
        remove_tree(&ws.run_dir)
    }

    /// The baseline's slot and a candidate's compile the same file from their build folders, as a
    /// build system does, each with the header of its own gen folder. Only paths that read the same
    /// from there in both slots make the candidate's compilation the baseline's.
    #[cfg(unix)]
    #[test]
    fn real_ccache_hits_in_a_second_slot() -> Result<()> {
        let on_path = |tool: &str| Command::new(tool).arg("--version").output().is_ok();
        if !on_path("ccache") || !on_path("cc") {
            eprintln!("real_ccache_hits_in_a_second_slot: skipped, no ccache or cc on PATH");
            return Ok(());
        }
        let (mut ws, first) = workspace("exec-ccache")?;
        let cache = ws.run_dir.join("ccache");
        ws.config.execution.compiler_cache_dir = Some(cache.clone());
        let compile = "cd \"{build_dir}\" && \
                       ccache cc -I{build_dir} -I{gen_dir} -c {workspace}/a.c -o {build_dir}/app";
        ws.config.execution.build = Some(args(&[compile]));
        let direct_hits = || -> Result<u64> {
            let mut stats = Command::new("ccache");
            let out = stats
                .arg("--print-stats")
                .env("CCACHE_DIR", &cache)
                .output()?;
            let text = String::from_utf8_lossy(&out.stdout);
            let counters = text
                .lines()
                .filter_map(|l| l.split_once(char::is_whitespace));
            let hits = counters.filter(|(name, _)| *name == "direct_cache_hit");
            Ok(hits.filter_map(|(_, n)| n.trim().parse::<u64>().ok()).sum())
        };
        assert_eq!(first.attempt, 0);
        let second = ws.slot("slot-1", 1)?;
        fs::create_dir(second.src())?;
        second.init()?;
        for (s, expected) in [(&first, 0), (&second, 1)] {
            fs::write(
                s.src().join("a.c"),
                "#include \"answer.h\"\nint answer(void) { return ANSWER; }\n",
            )?;
            fs::write(s.work.join("gen/answer.h"), "#define ANSWER 42\n")?;
            ws.build(s)?;
            assert_eq!(direct_hits()?, expected, "{}", s.name());
        }
        remove_tree(&ws.run_dir)
    }
}
