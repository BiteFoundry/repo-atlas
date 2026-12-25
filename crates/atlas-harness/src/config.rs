//! Explicit atlas-rsi.toml configuration, shared by the runner and measurement gates.

use crate::{RunArgs, triage::SeedDirection};
use anyhow::{Context as _, Result, ensure};
use clap::{ArgMatches, parser::ValueSource};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::env::consts::EXE_SUFFIX;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub target: Target,
    pub build: Build,
    #[serde(default)]
    pub gate: Gate,
    #[serde(default)]
    pub profile: Profile,
    #[serde(default)]
    pub workloads: Vec<Workload>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Objective {
    Runtime,
    Memory,
    Pareto,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Micro,
    Macro,
    Hybrid,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Target {
    pub objective: Objective,
    pub scope: Scope,
    pub beam_width: usize,
    pub max_rounds: u32,
    pub candidates_per_round: usize,
    pub max_attempts: u32,
    pub exclude_prefix: Vec<String>,
    pub readonly_prefix: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seed: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_direction: Option<SeedDirection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_depth: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub include_prefix: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<PathBuf>,
}

impl Default for Target {
    fn default() -> Self {
        Self {
            objective: Objective::Pareto,
            scope: Scope::Micro,
            beam_width: 1,
            max_rounds: 3,
            candidates_per_round: 5,
            max_attempts: 3,
            exclude_prefix: Vec::new(),
            readonly_prefix: Vec::new(),
            seed: Vec::new(),
            seed_direction: None,
            seed_depth: None,
            include_prefix: Vec::new(),
            coverage: None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub release_bin: String,
    pub build_dir: Option<String>,
    pub compile_commands: Option<String>,
    pub build_cmd: Option<String>,
    pub test_cmd: Option<String>,
    pub extra_check: Option<String>,
    pub atlas_cmd: Option<String>,
    pub profile_build_cmd: Option<String>,
    pub profile_bin: Option<String>,
    pub cpu_profile_build_cmd: Option<String>,
    pub cpu_profile_bin: Option<String>,
    pub mem_profile_build_cmd: Option<String>,
    pub mem_profile_bin: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeMetric {
    Instructions,
    Wall,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gate {
    pub time_metric: TimeMetric,
    pub min_speedup_pct: f64,
    pub min_rss_reduction_pct: f64,
    pub max_rss_regression_pct: f64,
    pub max_speed_regression_pct: f64,
    pub ab_pairs: usize,
    #[serde(default)]
    pub final_verify: bool,
    #[serde(default)]
    pub complexity: Option<ComplexityGate>,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            time_metric: TimeMetric::Instructions,
            min_speedup_pct: 3.0,
            min_rss_reduction_pct: 3.0,
            max_rss_regression_pct: 2.0,
            max_speed_regression_pct: 2.0,
            ab_pairs: 8,
            final_verify: false,
            complexity: None,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplexityGate {
    pub max_changed_loc: Option<usize>,
    pub max_macro_changed_loc: Option<usize>,
    pub max_fn_lines: Option<u32>,
    pub max_fn_cyclomatic: Option<u32>,
    pub max_fn_nesting: Option<u32>,
}

impl ComplexityGate {
    pub fn loc_limit(&self, is_macro: bool) -> Option<usize> {
        if is_macro {
            self.max_macro_changed_loc.or(self.max_changed_loc)
        } else {
            self.max_changed_loc
        }
    }
}

fn commands<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    let mut cmds = match OneOrMany::deserialize(d)? {
        OneOrMany::One(cmd) => vec![cmd],
        OneOrMany::Many(cmds) => cmds,
    };
    cmds.retain(|cmd| !cmd.trim().is_empty());
    Ok(cmds)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    #[serde(deserialize_with = "commands")]
    pub cpu_cmd: Vec<String>,
    #[serde(deserialize_with = "commands")]
    pub mem_cmd: Vec<String>,
    pub strip_prefix: Vec<String>,
    /// Function or command whose subtree the ingested profile is limited to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// Several of them, instead of `root`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
}

fn roots_of(root: &Option<String>, roots: &[String]) -> Vec<String> {
    root.iter().chain(roots).cloned().collect()
}

impl Profile {
    pub fn effective_roots(&self) -> Vec<String> {
        roots_of(&self.root, &self.roots)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Oracle {
    FileEqual,
    StdoutEqual,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub name: String,
    pub cmd: String,
    pub oracle: Oracle,
    #[serde(default)]
    pub holdout: bool,
    #[serde(default = "default_weight", skip_serializing_if = "is_default_weight")]
    pub weight: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<Objective>,
}

fn default_weight() -> f64 {
    1.0
}
fn is_default_weight(w: &f64) -> bool {
    *w == default_weight()
}
fn valid_weight(w: f64) -> bool {
    w.is_finite() && w > 0.0
}

/// What the scoring and the gates read of a workload of either version.
pub(crate) trait WorkloadSpec {
    fn name(&self) -> &str;
    fn holdout(&self) -> bool;
    fn weight(&self) -> f64;
    fn objective(&self) -> Option<Objective>;
}
macro_rules! workload_spec {
    ($($t:ty),+) => {$(
        impl WorkloadSpec for $t {
            fn name(&self) -> &str {
                &self.name
            }
            fn holdout(&self) -> bool {
                self.holdout
            }
            fn weight(&self) -> f64 {
                self.weight
            }
            fn objective(&self) -> Option<Objective> {
                self.objective
            }
        }
    )+};
}
workload_spec!(Workload, WorkloadV2);

pub(crate) fn workload_weights<W: WorkloadSpec>(workloads: &[W]) -> BTreeMap<String, f64> {
    let weight = |w: &W| (w.name().to_owned(), w.weight());
    workloads.iter().map(weight).collect()
}

/// The workloads that set their own objective.
pub(crate) fn workload_objectives<W: WorkloadSpec>(workloads: &[W]) -> BTreeMap<String, Objective> {
    let own = |w: &W| Some((w.name().to_owned(), w.objective()?));
    workloads.iter().filter_map(own).collect()
}

/// `train` or `holdout` by name, as the v2 run fingerprint has them.
pub(crate) fn workload_roles<W: WorkloadSpec>(workloads: &[W]) -> BTreeMap<String, String> {
    let role = |w: &W| if w.holdout() { "holdout" } else { "train" };
    let role = |w: &W| (w.name().to_owned(), role(w).to_owned());
    workloads.iter().map(role).collect()
}

/// Whether a run with these `--workload` names measures the workload.
fn is_selected<W: WorkloadSpec>(w: &W, names: &[String]) -> bool {
    w.holdout() || names.is_empty() || names.iter().any(|n| n == w.name())
}

/// Keeps the named training workloads. Every holdout stays, as the gate still needs it.
pub(crate) fn select_train_workloads<W: WorkloadSpec>(
    workloads: &mut Vec<W>,
    names: &[String],
) -> Result<()> {
    for name in names {
        let found = workloads.iter().find(|w| w.name() == name);
        let found = found.with_context(|| format!("unknown workload {name:?}"))?;
        ensure!(!found.holdout(), "workload {name:?} is a holdout");
    }
    workloads.retain(|w| is_selected(w, names));
    ensure!(
        workloads.iter().any(|w| !w.holdout()),
        "at least one non-holdout workload is required"
    );
    Ok(())
}

pub fn round0_bin(state: &Path) -> PathBuf {
    state.join(format!("round0-bin{EXE_SUFFIX}"))
}

pub fn verify_fingerprint(cfg: &Config, corpus: &Path) -> String {
    let g = &cfg.gate;
    let b = &cfg.build;
    let workloads: Vec<_> = cfg
        .workloads
        .iter()
        .map(|w| (&w.name, w.holdout, w.oracle, &w.cmd))
        .collect();
    let corpus = corpus.canonicalize().unwrap_or_else(|_| corpus.to_owned());
    let mut bytes = serde_json::to_vec(&(
        cfg.target.objective,
        g.ab_pairs,
        g.time_metric,
        g.min_speedup_pct,
        g.min_rss_reduction_pct,
        g.max_speed_regression_pct,
        g.max_rss_regression_pct,
        corpus.as_os_str().as_encoded_bytes(),
        &b.release_bin,
        &b.build_dir,
        &b.build_cmd,
        &b.profile_bin,
        workloads,
    ))
    .unwrap();
    // Appended only when set, so that a manifest without them keeps its fingerprint.
    let tuned = |w: &&Workload| !is_default_weight(&w.weight) || w.objective.is_some();
    for w in cfg.workloads.iter().filter(tuned) {
        bytes.extend(serde_json::to_vec(&(&w.name, w.weight, w.objective)).unwrap());
    }
    atlas_model::hash::file_hash(&bytes)[..16].to_owned()
}

pub struct CliOverrides<'a> {
    pub args: &'a RunArgs,
    pub matches: &'a ArgMatches,
}

impl CliOverrides<'_> {
    fn apply(self, cfg: &mut Config) {
        let a = self.args;
        let explicit = |id| self.matches.value_source(id) == Some(ValueSource::CommandLine);
        if explicit("scope") {
            cfg.target.scope = a.scope.unwrap();
        }
        if explicit("beam_width") {
            cfg.target.beam_width = a.beam_width.unwrap();
        }
        if explicit("limit") {
            cfg.target.candidates_per_round = a.queue.limit;
        }
        if explicit("max_attempts") {
            cfg.target.max_attempts = a.max_attempts;
        }
        if explicit("min_speedup_pct") {
            cfg.gate.min_speedup_pct = a.min_speedup_pct;
        }
        if let Some(pct) = a.max_rss_pct {
            cfg.gate.max_rss_regression_pct = pct;
        }
        if explicit("exclude_prefix") {
            cfg.target
                .exclude_prefix
                .clone_from(&a.queue.exclude_prefix);
        }
        if explicit("readonly_prefix") {
            cfg.target.readonly_prefix.clone_from(&a.readonly_prefix);
        }
        if explicit("seed") {
            cfg.target.seed.clone_from(&a.seed);
        }
        if explicit("include_prefix") {
            cfg.target.include_prefix.clone_from(&a.include_prefix);
        }
        cfg.target.seed_direction = a.seed_direction.or(cfg.target.seed_direction);
        cfg.target.seed_depth = a.seed_depth.or(cfg.target.seed_depth);
        if explicit("build_dir") {
            cfg.build.build_dir = Some(a.build_dir.to_string_lossy().into_owned());
        }
        if let Some(p) = &a.compile_commands {
            cfg.build.compile_commands = Some(p.to_string_lossy().into_owned());
        }
        if explicit("atlas_cmd") {
            cfg.build.atlas_cmd = Some(a.atlas_cmd.clone());
        }
        for (value, field) in [
            (&a.build_cmd, &mut cfg.build.build_cmd),
            (&a.test_cmd, &mut cfg.build.test_cmd),
            (&a.extra_check, &mut cfg.build.extra_check),
        ] {
            if value.is_some() {
                field.clone_from(value);
            }
        }
    }
}

pub fn load_config(
    path: &Path,
    repo: &Path,
    corpus: &Path,
    cli: Option<CliOverrides<'_>>,
) -> Result<Config> {
    let text = crate::read(path)?;
    if let Some(overrides) = &cli {
        if version(&text).ok() == Some(2) {
            load_v2(&text, repo, overrides.args.vcs, Some(overrides.matches))?;
            anyhow::bail!("version = 2 run not yet implemented (Wave 2)");
        }
        ensure!(
            overrides.args.vcs != VcsArg::P4,
            "--vcs p4 requires version = 2"
        );
    }
    let mut cfg: Config = toml::from_str(&text).with_context(|| path.display().to_string())?;
    let selected = cli.as_ref().map_or(&[][..], |c| &c.args.workload);
    if let Some(cli) = cli {
        cli.apply(&mut cfg);
    }
    let build = &mut cfg.build;
    for cmd in [
        &mut build.build_dir,
        &mut build.compile_commands,
        &mut build.build_cmd,
        &mut build.test_cmd,
        &mut build.extra_check,
        &mut build.atlas_cmd,
        &mut build.profile_build_cmd,
        &mut build.profile_bin,
        &mut build.cpu_profile_build_cmd,
        &mut build.cpu_profile_bin,
        &mut build.mem_profile_build_cmd,
        &mut build.mem_profile_bin,
    ] {
        cmd.take_if(|s| s.trim().is_empty());
    }

    ensure!(cfg.version == 1, "expected version = 1");
    let target = &mut cfg.target;
    ensure!(target.beam_width >= 1, "beam_width must be >= 1");
    if let Some(c) = &cfg.gate.complexity {
        ensure!(c.max_changed_loc != Some(0), "max_changed_loc must be >= 1");
        ensure!(
            c.max_macro_changed_loc != Some(0),
            "max_macro_changed_loc must be >= 1"
        );
        ensure!(c.max_fn_lines != Some(0), "max_fn_lines must be >= 1");
        ensure!(
            c.max_fn_cyclomatic != Some(0),
            "max_fn_cyclomatic must be >= 1"
        );
    }
    ensure!(target.max_rounds >= 1, "max_rounds must be >= 1");
    ensure!(
        target.candidates_per_round >= 1,
        "candidates_per_round must be >= 1"
    );
    ensure!(target.max_attempts >= 1, "max_attempts must be >= 1");
    ensure!(
        cfg.gate.ab_pairs >= 6,
        "ab_pairs must be >= 6: at n=5 the minimum exact two-sided Wilcoxon p is 0.0625, above 0.05"
    );
    ensure!(!cfg.workloads.is_empty(), "workloads must not be empty");
    ensure!(
        cfg.workloads.iter().any(|w| !w.holdout),
        "at least one non-holdout workload is required"
    );
    let mut names = HashSet::new();
    for w in &cfg.workloads {
        crate::measure::parse_direct_cmd(&w.cmd).map_err(anyhow::Error::msg)?;
        let name = &w.name;
        ensure!(
            !name.trim().is_empty()
                && !name.ends_with(['.', ' '])
                && !name
                    .chars()
                    .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)),
            "invalid workload name {name:?}"
        );
        ensure!(names.insert(name), "duplicate workload name {name:?}");
        ensure!(
            valid_weight(w.weight),
            "{name}: weight must be a positive number"
        );
        ensure!(
            w.oracle != Oracle::FileEqual || w.cmd.contains("{out}"),
            "{name}: file-equal requires {{out}} in cmd"
        );
    }
    let profile = &cfg.profile;
    ensure!(
        profile.root.is_none() || profile.roots.is_empty(),
        "set profile.root or profile.roots, not both"
    );
    let needs_corpus = |s: &str| s.contains("{corpus}");
    let channel = |cmds: &[String], cpu| {
        !cmds.is_empty()
            && (cmds.iter().any(|s| needs_corpus(s))
                || channel_profile_build_cmd(build, cpu).is_some_and(needs_corpus))
    };
    if (cfg.workloads.iter()).any(|w| is_selected(w, selected) && needs_corpus(&w.cmd))
        || [
            &build.build_cmd,
            &build.test_cmd,
            &build.extra_check,
            &build.atlas_cmd,
        ]
        .into_iter()
        .any(|s| s.as_deref().is_some_and(needs_corpus))
        || channel(&profile.cpu_cmd, true)
        || channel(&profile.mem_cmd, false)
    {
        ensure!(
            corpus.is_dir(),
            "missing corpus directory: {}",
            corpus.display()
        );
    }
    if let Ok(relative) = path.canonicalize()?.strip_prefix(repo.canonicalize()?) {
        target
            .readonly_prefix
            .push(relative.to_string_lossy().replace('\\', "/"));
    }
    Ok(cfg)
}

fn target(worktree: &Path, target_dir: Option<&Path>) -> PathBuf {
    target_dir.map_or_else(|| worktree.join("target"), Path::to_owned)
}

pub const CPP_BUILD_DIR: &str = "{target_dir}/rel";

fn expand_path(worktree: &Path, state: &Path, target_dir: Option<&Path>, raw: &str) -> String {
    render_template(
        raw,
        &TemplateVars {
            worktree: Some(worktree),
            state: Some(state),
            target_dir: Some(target_dir.unwrap_or(Path::new("target"))),
            ..Default::default()
        },
    )
}

pub fn render_path(worktree: &Path, state: &Path, target_dir: Option<&Path>, raw: &str) -> PathBuf {
    worktree.join(expand_path(worktree, state, target_dir, raw))
}

pub fn resolve_release_bin(
    worktree: &Path,
    state: &Path,
    target_dir: Option<&Path>,
    build: &Build,
    is_cpp: bool,
) -> PathBuf {
    if build.build_cmd.is_some() {
        return render_path(worktree, state, target_dir, &build.release_bin);
    }
    if is_cpp {
        let dir = build.build_dir.as_deref().unwrap_or(CPP_BUILD_DIR);
        let mut bin = expand_path(worktree, state, target_dir, &build.release_bin);
        if !bin.ends_with(EXE_SUFFIX) {
            bin.push_str(EXE_SUFFIX);
        }
        return render_path(worktree, state, target_dir, dir).join(bin);
    }
    target(worktree, target_dir)
        .join("release")
        .join(format!("{}{EXE_SUFFIX}", build.release_bin))
}

pub fn channel_profile_build_cmd(build: &Build, is_cpu: bool) -> Option<&str> {
    let cmd = if is_cpu {
        &build.cpu_profile_build_cmd
    } else {
        &build.mem_profile_build_cmd
    };
    cmd.as_deref().or(build.profile_build_cmd.as_deref())
}

pub fn channel_profile_bin(build: &Build, is_cpu: bool) -> Option<&str> {
    let bin = if is_cpu {
        &build.cpu_profile_bin
    } else {
        &build.mem_profile_bin
    };
    bin.as_deref().or(build.profile_bin.as_deref())
}

pub fn resolve_channel_profile_bin(
    worktree: &Path,
    state: &Path,
    target_dir: Option<&Path>,
    build: &Build,
    is_cpu: bool,
) -> PathBuf {
    profile_path(
        worktree,
        state,
        target_dir,
        build,
        channel_profile_bin(build, is_cpu),
    )
}

pub fn resolve_profile_bin(
    worktree: &Path,
    state: &Path,
    target_dir: Option<&Path>,
    build: &Build,
) -> PathBuf {
    profile_path(
        worktree,
        state,
        target_dir,
        build,
        build.profile_bin.as_deref(),
    )
}

fn profile_path(
    worktree: &Path,
    state: &Path,
    target_dir: Option<&Path>,
    build: &Build,
    path: Option<&str>,
) -> PathBuf {
    if let Some(path) = path {
        return render_path(worktree, state, target_dir, path);
    }
    let name = Path::new(&build.release_bin)
        .file_name()
        .unwrap_or_default();
    target(worktree, target_dir)
        .join("profiling")
        .join(format!("{}{EXE_SUFFIX}", name.to_string_lossy()))
}

pub fn before_bin(state: &Path) -> PathBuf {
    state.join(format!("before-bin{EXE_SUFFIX}"))
}

#[derive(Default)]
pub struct TemplateVars<'a> {
    pub bin: Option<&'a Path>,
    pub profile_bin: Option<&'a Path>,
    pub out: Option<&'a Path>,
    pub corpus: Option<&'a Path>,
    pub worktree: Option<&'a Path>,
    pub state: Option<&'a Path>,
    pub target_dir: Option<&'a Path>,
}

pub fn render_template(template: &str, vars: &TemplateVars<'_>) -> String {
    let paths = [
        ("bin}", vars.bin),
        ("profile_bin}", vars.profile_bin),
        ("out}", vars.out),
        ("corpus}", vars.corpus),
        ("worktree}", vars.worktree),
        ("state}", vars.state),
        ("target_dir}", vars.target_dir),
    ];
    // Expand only the original template, even if a path contains braces.
    let mut parts = template.split('{');
    let mut result = parts.next().unwrap().to_owned();
    for part in parts {
        if let Some((key, Some(path))) = paths.iter().find(|(key, _)| part.starts_with(key)) {
            result.push_str(&path.to_string_lossy());
            result.push_str(&part[key.len()..]);
        } else {
            result.push('{');
            result.push_str(part);
        }
    }
    result
}

// Version 2 has its own input boundary. Keep Git command strings and overrides in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VcsArg {
    Auto,
    Git,
    P4,
}

macro_rules! choices {
    ($name:ident, $default:ident, $($other:ident),+) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum $name { #[default] $default, $($other),+ }
    };
}
choices!(VcsKind, P4, Git);
choices!(Baseline, Have, Prepared, Submitted);
choices!(UnopenedChanges, Reject, RestoreHave);
choices!(NewFilesPolicy, Reject, Discard);
choices!(AtlasMode, Strict, Partial, CandidatesOnly);
choices!(Symlinks, Resolve, Keep);
choices!(Sandbox, Bwrap, Custom);
choices!(TestFormat, ExitCode, Json, Junit, Ctest);
choices!(OracleV2, FileEqual, StdoutEqual, Custom);

impl NewFilesPolicy {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Reject)
    }
}
impl AtlasMode {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Strict)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum CmdSpec {
    Args(Vec<String>),
    Detailed {
        argv: Vec<String>,
        cwd: Option<String>,
    },
}
impl CmdSpec {
    pub fn argv(&self) -> &[String] {
        match self {
            Self::Args(argv) | Self::Detailed { argv, .. } => argv,
        }
    }
    pub fn cwd(&self) -> Option<&str> {
        match self {
            Self::Args(_) => None,
            Self::Detailed { cwd, .. } => cwd.as_deref(),
        }
    }
    fn valid(&self) -> bool {
        self.argv().first().is_some_and(|s| !s.trim().is_empty())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Vcs {
    pub kind: VcsKind,
    pub baseline: Baseline,
    pub unopened_changes: UnopenedChanges,
    pub prepared_dir: Option<PathBuf>,
    pub prepared_manifest: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspace {
    pub state_root: PathBuf,
    #[serde(default = "dot")]
    pub source_subdir: PathBuf,
    pub editable: Vec<String>,
    pub readonly: Vec<String>,
    pub external_inputs: Vec<String>,
    pub static_generated_inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "NewFilesPolicy::is_default")]
    pub new_files: NewFilesPolicy,
}
fn dot() -> PathBuf {
    ".".into()
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_true(b: &bool) -> bool {
    *b
}

// New fields are skipped at their defaults so an existing configuration keeps its fingerprint.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cpp {
    pub compile_commands: Option<PathBuf>,
    pub gen_cmd: Option<CmdSpec>,
    pub cdb_cmd: Option<CmdSpec>,
    pub path_map: Vec<String>,
    pub include_roots: Vec<String>,
    pub symlinks: Symlinks,
    pub no_ir: bool,
    pub allowed_external_prefixes: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jobs: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "is_false")]
    pub fast_pch: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub pch_warm: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub cache_errors: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_rss: Option<String>,
    /// Build report of a supplied atlas, used as the S0 coverage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_report: Option<PathBuf>,
    /// External S0 indexer that replaces the built-in one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_cmd: Option<CmdSpec>,
    /// Rebuild the whole index when an update covers too little. Otherwise reject the candidate.
    #[serde(skip_serializing_if = "is_true")]
    pub allow_full_reindex: bool,
    /// How a supplied `--atlas` is adopted when S0 differs from it.
    #[serde(default, skip_serializing_if = "AtlasMode::is_default")]
    pub atlas_mode: AtlasMode,
    /// Optional path prefix stripped from supplied `--atlas` paths in `partial`/`candidates-only` mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atlas_strip_prefix: Option<String>,
}
impl Default for Cpp {
    fn default() -> Self {
        Self {
            compile_commands: None,
            gen_cmd: None,
            cdb_cmd: None,
            path_map: Vec::new(),
            include_roots: Vec::new(),
            symlinks: Symlinks::default(),
            no_ir: false,
            allowed_external_prefixes: Vec::new(),
            jobs: None,
            cache_dir: None,
            fast_pch: false,
            pch_warm: false,
            cache_errors: false,
            max_rss: None,
            base_report: None,
            index_cmd: None,
            allow_full_reindex: true,
            atlas_mode: AtlasMode::default(),
            atlas_strip_prefix: None,
        }
    }
}

/// A stage that `[execution.stage.<name>]` can configure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageName {
    Agent,
    #[serde(alias = "gen")]
    Generate,
    Cdb,
    Index,
    Build,
    Test,
    Measure,
    Profile,
    Compare,
}

/// What one bwrap stage gets in addition to the global policy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageSandboxPolicy {
    #[serde(default, skip_serializing_if = "is_false")]
    pub network: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ro_paths: Vec<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Execution {
    #[serde(default = "workspace_cwd")]
    pub cwd: String,
    pub sandbox: Sandbox,
    pub sandbox_cmd: Option<CmdSpec>,
    pub ro_paths: Vec<PathBuf>,
    pub build: Option<CmdSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiler_cache_dir: Option<PathBuf>,
    pub release_bin: String,
    pub test: Option<CmdSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_test: Option<CmdSpec>,
    pub test_format: Option<TestFormat>,
    pub benchmark: Option<CmdSpec>,
    pub extra_check: Option<CmdSpec>,
    #[serde(default = "timeout")]
    pub command_timeout_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_timeout_seconds: Option<u64>,
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub stage: BTreeMap<StageName, StageSandboxPolicy>,
}
impl Execution {
    pub fn timeout_seconds(&self, stage: &crate::sandbox::Stage) -> u64 {
        if matches!(stage, crate::sandbox::Stage::Agent) {
            self.agent_timeout_seconds
                .unwrap_or(self.command_timeout_seconds)
        } else {
            self.command_timeout_seconds
        }
    }
}
fn workspace_cwd() -> String {
    "{workspace}".into()
}
fn timeout() -> u64 {
    600
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rsi {
    pub objective: Objective,
    pub scope: Scope,
    pub beam_width: usize,
    pub max_rounds: u32,
    pub candidates_per_round: usize,
    pub max_attempts: u32,
    pub max_wall_seconds: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seed: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_direction: Option<SeedDirection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_depth: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub include_prefix: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_concurrency: Option<usize>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub carry_over_on_error: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reprofile_on_promote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}
impl Rsi {
    fn override_scope(&mut self, m: &ArgMatches) {
        if let Some(seeds) = m.get_many::<String>("seed") {
            self.seed = seeds.cloned().collect();
        }
        if let Some(prefixes) = m.get_many::<String>("include_prefix") {
            self.include_prefix = prefixes.cloned().collect();
        }
        self.seed_direction = m.get_one("seed_direction").copied().or(self.seed_direction);
        self.seed_depth = m.get_one("seed_depth").copied().or(self.seed_depth);
    }
}
impl Default for Rsi {
    fn default() -> Self {
        Self {
            objective: Objective::Runtime,
            scope: Scope::Micro,
            beam_width: 1,
            max_rounds: 2,
            candidates_per_round: 2,
            max_attempts: 1,
            max_wall_seconds: 3600,
            seed: Vec::new(),
            seed_direction: None,
            seed_depth: None,
            include_prefix: Vec::new(),
            coverage: None,
            build_concurrency: None,
            carry_over_on_error: false,
            reprofile_on_promote: false,
            max_cost_usd: None,
            max_tokens: None,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileV2 {
    pub cpu_cmd: Vec<CmdSpec>,
    pub mem_cmd: Vec<CmdSpec>,
    pub strip_prefix: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
}
impl ProfileV2 {
    pub fn effective_roots(&self) -> Vec<String> {
        roots_of(&self.root, &self.roots)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkloadV2 {
    pub name: String,
    pub cmd: String,
    pub cwd: Option<String>,
    pub oracle: OracleV2,
    pub comparator: Option<CmdSpec>,
    pub comparator_version: Option<String>,
    pub comparator_version_cmd: Option<CmdSpec>,
    #[serde(default)]
    pub holdout: bool,
    #[serde(default = "default_weight", skip_serializing_if = "is_default_weight")]
    pub weight: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<Objective>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Output {
    pub directory: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfigV2 {
    pub version: u32,
    pub vcs: Vcs,
    pub workspace: Workspace,
    pub cpp: Cpp,
    pub execution: Execution,
    pub rsi: Rsi,
    pub gate: Gate,
    pub profile: ProfileV2,
    pub workloads: Vec<WorkloadV2>,
    pub output: Output,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedVcs {
    Git,
    Have,
    Prepared,
}

/// None denotes v1. Detection is supplied by the caller so prepared never needs a probe.
pub fn resolve_vcs(cli: VcsArg, vcs: Option<&Vcs>, git: bool, p4: bool) -> Result<ResolvedVcs> {
    let Some(v) = vcs else {
        ensure!(cli != VcsArg::P4, "P4 requires version = 2");
        ensure!(git, "Git repository required for version = 1");
        return Ok(ResolvedVcs::Git);
    };
    ensure!(cli != VcsArg::Git, "use version = 1 for --vcs git");
    ensure!(v.kind == VcsKind::P4, "use vcs.kind = 'p4' for version = 2");
    ensure!(
        v.baseline != Baseline::Submitted,
        "submitted unsupported: use have or prepared"
    );
    if v.baseline == Baseline::Prepared {
        return Ok(ResolvedVcs::Prepared);
    }
    ensure!(p4, "P4 client not found: select a client or use prepared");
    ensure!(
        !git || cli == VcsArg::P4,
        ConfigDiagnostic {
            code: Some("vcs_ambiguous".into()),
            ..ConfigDiagnostic::invalid("--vcs", "ambiguous Git + P4: specify --vcs p4")
        }
    );
    Ok(ResolvedVcs::Have)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigDiagnostic {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub fix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl ConfigDiagnostic {
    pub(crate) fn invalid(field: &str, fix: &str) -> Self {
        Self {
            field: field.into(),
            code: Some("config_invalid".into()),
            reason: Some("invalid configuration".into()),
            fix: fix.into(),
            details: None,
        }
    }
}

impl std::fmt::Display for ConfigDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.field, self.fix)
    }
}
impl std::error::Error for ConfigDiagnostic {}

/// The most links followed to a target that is still to be made, as Linux allows.
const MAX_LINKS: u32 = 40;

// Resolve existing ancestors too when the output directory has yet to be created.
pub(crate) fn normalized(path: &Path) -> Result<PathBuf> {
    resolve_links(path, MAX_LINKS)
}

fn resolve_links(path: &Path, links: u32) -> Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        if part == std::path::Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(part);
            if matches!(part, std::path::Component::Prefix(_)) {
                continue;
            }
            match resolved.canonicalize() {
                Ok(real) => resolved = real,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // Writing to a link makes its missing target.
                    if let Ok(target) = std::fs::read_link(&resolved) {
                        ensure!(links > 0, "too many links: {}", path.display());
                        resolved.pop();
                        resolved = resolve_links(&resolved.join(target), links - 1)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    #[cfg(windows)]
    resolved.as_mut_os_string().make_ascii_lowercase();
    Ok(resolved)
}

/// Whether both paths name one file, also through links. On Unix hard links count too.
pub(crate) fn same_file(a: &Path, b: &Path) -> Result<bool> {
    #[cfg(unix)]
    if let (Ok(a), Ok(b)) = (a.metadata(), b.metadata()) {
        use std::os::unix::fs::MetadataExt;
        return Ok((a.dev(), a.ino()) == (b.dev(), b.ino()));
    }
    Ok(normalized(a)? == normalized(b)?)
}

impl ConfigV2 {
    pub fn diagnostics(&self, original: &Path) -> Result<Vec<ConfigDiagnostic>> {
        let mut errors = Vec::new();
        let mut require = |ok: bool, field: &str, fix: &str| {
            if !ok {
                errors.push(ConfigDiagnostic::invalid(field, fix));
            }
        };
        require(self.version == 2, "version", "set version = 2");
        let v = &self.vcs;
        require(v.kind == VcsKind::P4, "vcs.kind", "select p4");
        require(
            v.baseline != Baseline::Submitted,
            "vcs.baseline",
            "submitted unsupported: use have or prepared",
        );
        let mut sources = vec![normalized(original)?];
        if v.baseline == Baseline::Prepared {
            if let Some(dir) = v
                .prepared_dir
                .as_ref()
                .filter(|p| !p.as_os_str().is_empty())
            {
                sources.push(normalized(dir)?);
            } else {
                require(
                    false,
                    "vcs.prepared_dir",
                    "supply the prepared source directory",
                );
            }
        }
        let ws = &self.workspace;
        require(
            ws.editable.iter().any(|s| !s.trim().is_empty()),
            "workspace.editable",
            "list editable prefixes",
        );
        let state = &ws.state_root;
        let output = self
            .output
            .directory
            .replace("{state}", &state.to_string_lossy());
        for (name, path) in [
            ("workspace.state_root", state.as_path()),
            ("output.directory", Path::new(&output)),
        ] {
            if path.as_os_str().is_empty() {
                require(false, name, "supply a directory");
                continue;
            }
            let path_abs = normalized(path)?;
            require(
                sources
                    .iter()
                    .all(|src| !src.starts_with(&path_abs) && !path_abs.starts_with(src)),
                name,
                "choose a path outside the original client and prepared_dir, excluding ancestors",
            );
        }
        require(
            self.cpp
                .compile_commands
                .as_ref()
                .is_some_and(|p| !p.as_os_str().is_empty())
                || self.cpp.cdb_cmd.as_ref().is_some_and(CmdSpec::valid),
            "cpp.compile_commands",
            "provide a CDB path or cpp.cdb_cmd",
        );
        require(
            self.cpp.jobs != Some(0),
            "cpp.jobs",
            "use a value from 1 to 65535",
        );
        if let Some(size) = &self.cpp.max_rss
            && let Err(e) = atlas_common::parse_byte_size(size)
        {
            require(false, "cpp.max_rss", &e);
        }
        require(
            self.cpp.index_cmd.as_ref().is_none_or(CmdSpec::valid),
            "cpp.index_cmd",
            "provide a command argv",
        );
        let e = &self.execution;
        for (field, cmd) in [("execution.build", &e.build), ("execution.test", &e.test)] {
            require(
                cmd.as_ref().is_some_and(CmdSpec::valid),
                field,
                "provide a command argv",
            );
        }
        require(
            e.fast_test.as_ref().is_none_or(CmdSpec::valid),
            "execution.fast_test",
            "provide a command argv",
        );
        require(
            self.rsi.build_concurrency != Some(0),
            "rsi.build_concurrency",
            "use a positive integer",
        );
        require(
            e.agent_timeout_seconds != Some(0),
            "execution.agent_timeout_seconds",
            "use a positive integer",
        );
        require(
            self.rsi
                .max_cost_usd
                .is_none_or(|c| c.is_finite() && c > 0.0),
            "rsi.max_cost_usd",
            "use a positive number",
        );
        require(
            self.rsi.max_tokens != Some(0),
            "rsi.max_tokens",
            "use a positive integer",
        );
        require(
            !e.release_bin.trim().is_empty(),
            "execution.release_bin",
            "specify the built executable",
        );
        require(
            e.test_format.is_some(),
            "execution.test_format",
            "specify json, junit, ctest or exit-code",
        );
        require(
            !e.env
                .keys()
                .any(|k| k.to_ascii_uppercase().starts_with("P4")),
            "execution.env",
            "remove P4* keys",
        );
        match e.sandbox {
            Sandbox::Bwrap => require(
                cfg!(target_os = "linux"),
                "execution.sandbox",
                "bwrap requires Linux, use custom",
            ),
            Sandbox::Custom => require(
                e.sandbox_cmd.as_ref().is_some_and(CmdSpec::valid),
                "execution.sandbox_cmd",
                "provide the custom sandbox wrapper",
            ),
        }
        require(
            self.profile.root.is_none() || self.profile.roots.is_empty(),
            "profile.roots",
            "set profile.root or profile.roots, not both",
        );
        for w in &self.workloads {
            require(
                valid_weight(w.weight),
                &format!("workloads.{}.weight", w.name),
                "use a positive number",
            );
            if w.oracle == OracleV2::Custom {
                require(
                    w.comparator.as_ref().is_some_and(CmdSpec::valid),
                    &format!("workloads.{}.comparator", w.name),
                    "provide a comparator command",
                );
                require(
                    w.comparator_version
                        .as_ref()
                        .is_some_and(|s| !s.trim().is_empty())
                        || w.comparator_version_cmd
                            .as_ref()
                            .is_some_and(CmdSpec::valid),
                    &format!("workloads.{}.comparator_version", w.name),
                    "set comparator_version or comparator_version_cmd",
                );
            }
        }
        Ok(errors)
    }
}

pub fn load_v2(
    text: &str,
    original: &Path,
    cli: VcsArg,
    run: Option<&ArgMatches>,
) -> Result<ConfigV2> {
    let mut cfg: ConfigV2 = toml::from_str(text)?;
    ensure!(cli != VcsArg::Git, "use version = 1 for --vcs git");
    if let Some(m) = run {
        for id in [
            "mode",
            "bench_bin",
            "bench_args",
            "bench_cmd",
            "gbench",
            "min_speedup_pct",
            "max_rss_pct",
        ] {
            ensure!(
                m.value_source(id) != Some(ValueSource::CommandLine),
                "remove --{} for version = 2",
                id.replace('_', "-")
            );
        }
        if let Some(n) = m.get_one("beam_width") {
            cfg.rsi.beam_width = *n;
        }
        if let Some(scope) = m.get_one("scope") {
            cfg.rsi.scope = *scope;
        }
        cfg.rsi.override_scope(m);
    }
    let errors = cfg.diagnostics(original)?;
    ensure!(
        errors.is_empty(),
        "{}",
        errors
            .iter()
            .map(|d| format!("{}: {}", d.field, d.fix))
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(cfg)
}

pub fn version(text: &str) -> Result<u32> {
    #[derive(Deserialize)]
    struct Header {
        version: u32,
    }
    Ok(toml::from_str::<Header>(text)?.version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::temp;
    use std::fs;

    const MANIFEST: &str = r#"
version = 1
[build]
release_bin = "tool"
build_cmd = "  "
test_cmd = ""
profile_build_cmd = " "
[profile]
mem_cmd = "\t"
[[workloads]]
name = "one"
cmd = "{bin} --out {out}"
oracle = "file-equal"
"#;

    fn load(repo: &Path, text: &str) -> Result<Config> {
        let path = repo.join("atlas-rsi.toml");
        fs::write(&path, text)?;
        load_config(&path, repo, &repo.join("corpus"), None)
    }

    #[test]
    fn defaults_blank_commands_and_readonly_paths() {
        let repo = temp("config-defaults");
        let cfg = load(&repo, MANIFEST).unwrap();
        assert_eq!(cfg.version, 1);
        assert_eq!(cfg.target.objective, Objective::Pareto);
        assert_eq!(cfg.target.scope, Scope::Micro);
        assert_eq!(cfg.target.beam_width, 1);
        assert!(cfg.gate.complexity.is_none());
        assert_eq!(cfg.target.max_rounds, 3);
        assert_eq!(cfg.target.candidates_per_round, 5);
        assert_eq!(cfg.target.max_attempts, 3);
        assert_eq!(cfg.gate.ab_pairs, 8);
        assert!(!cfg.gate.final_verify && !cfg.workloads[0].holdout);
        assert_eq!(cfg.gate.time_metric, TimeMetric::Instructions);
        assert_eq!(cfg.build.build_cmd, None);
        assert_eq!(cfg.build.test_cmd, None);
        assert_eq!(cfg.build.profile_build_cmd, None);
        assert!(cfg.profile.mem_cmd.is_empty());
        assert_eq!(cfg.target.readonly_prefix, ["atlas-rsi.toml"]);
        let sub = repo.join("sub");
        fs::create_dir(&sub).unwrap();
        let outside = load_config(&repo.join("atlas-rsi.toml"), &sub, &sub, None).unwrap();
        assert!(outside.target.readonly_prefix.is_empty());
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn fingerprint_tracks_verification_inputs_only() {
        let repo = temp("fingerprint");
        let mut cfg = load(&repo, MANIFEST).unwrap();
        let key = verify_fingerprint(&cfg, &repo);
        assert_eq!(key.len(), 16);
        assert_eq!(
            round0_bin(&repo),
            repo.join(format!("round0-bin{EXE_SUFFIX}"))
        );
        cfg.target.max_rounds += 1;
        assert_eq!(verify_fingerprint(&cfg, &repo.join(".")), key);
        assert_ne!(verify_fingerprint(&cfg, &repo.join("missing")), key);
        cfg.build.profile_bin = Some("profile".into());
        assert_ne!(verify_fingerprint(&cfg, &repo), key);
        cfg.build.profile_bin = None;
        cfg.workloads[0].holdout = true;
        assert_ne!(verify_fingerprint(&cfg, &repo), key);
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn default_weights_and_objectives_keep_the_v070_fingerprint() {
        let repo = temp("fingerprint-v070");
        let mut cfg = load(&repo, MANIFEST).unwrap();
        // the tuple that v0.7.0 hashed
        let (g, b, w) = (&cfg.gate, &cfg.build, &cfg.workloads[0]);
        let corpus = repo.canonicalize().unwrap();
        let old = serde_json::to_vec(&(
            cfg.target.objective,
            g.ab_pairs,
            g.time_metric,
            g.min_speedup_pct,
            g.min_rss_reduction_pct,
            g.max_speed_regression_pct,
            g.max_rss_regression_pct,
            corpus.as_os_str().as_encoded_bytes(),
            &b.release_bin,
            &b.build_dir,
            &b.build_cmd,
            &b.profile_bin,
            [(&w.name, w.holdout, w.oracle, &w.cmd)],
        ))
        .unwrap();
        let old = atlas_model::hash::file_hash(&old)[..16].to_owned();
        assert_eq!(verify_fingerprint(&cfg, &repo), old);
        cfg.workloads[0].weight = 2.0;
        let weighted = verify_fingerprint(&cfg, &repo);
        cfg.workloads[0].weight = 1.0;
        cfg.workloads[0].objective = Some(Objective::Memory);
        let own = verify_fingerprint(&cfg, &repo);
        assert!(weighted != old && own != old && own != weighted);
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn workload_tuning_and_roots_parse_and_validate_in_both_versions() {
        let repo = temp("config-tuning");
        let tuned = format!("{MANIFEST}weight = 2.5\nobjective = 'memory'");
        let cfg = load(&repo, &tuned).unwrap();
        assert_eq!(workload_weights(&cfg.workloads)["one"], 2.5);
        assert_eq!(
            workload_objectives(&cfg.workloads)["one"],
            Objective::Memory
        );
        let cfg = load(&repo, MANIFEST).unwrap();
        assert_eq!(cfg.workloads[0].weight, 1.0);
        assert!(workload_objectives(&cfg.workloads).is_empty());
        let v2 = |weight: &str| -> ConfigV2 {
            let text = format!("[[workloads]]\nname='w'\ncmd='x'\noracle='file-equal'\n{weight}");
            toml::from_str(&text).unwrap()
        };
        let json = serde_json::to_value(v2("")).unwrap();
        for key in ["weight", "objective"] {
            assert!(json["workloads"][0].get(key).is_none(), "{key}");
        }
        assert!(json["profile"].get("roots").is_none());
        let fields = |cfg: &ConfigV2| -> Vec<String> {
            let found = cfg.diagnostics(Path::new("client")).unwrap();
            found.into_iter().map(|d| d.field).collect()
        };
        for weight in ["0.0", "-1.0", "nan", "inf"] {
            let err = load(&repo, &format!("{MANIFEST}weight = {weight}"));
            assert!(err.unwrap_err().to_string().contains("weight"), "{weight}");
            let mut cfg = v2("weight = 3.0");
            assert!(!fields(&cfg).contains(&"workloads.w.weight".into()));
            cfg.workloads[0].weight = weight.parse().unwrap();
            assert!(fields(&cfg).contains(&"workloads.w.weight".into()));
        }

        let roots = |line: &str| MANIFEST.replace("[profile]", &format!("[profile]\n{line}"));
        for (line, want) in [
            ("root = 'a'", &["a"][..]),
            ("roots = ['a', 'b']", &["a", "b"]),
            ("", &[]),
        ] {
            let cfg = load(&repo, &roots(line)).unwrap();
            assert_eq!(cfg.profile.effective_roots(), want);
            let p: ProfileV2 = toml::from_str(line).unwrap();
            assert_eq!(p.effective_roots(), want);
        }
        let both = "root = 'a'\nroots = ['b']";
        let err = load(&repo, &roots(both)).unwrap_err().to_string();
        assert!(err.contains("not both"), "{err}");
        let cfg: ConfigV2 = toml::from_str(&format!("[profile]\n{both}")).unwrap();
        assert!(fields(&cfg).contains(&"profile.roots".into()));
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn train_selection_keeps_holdouts_and_rejects_bad_names() {
        let make = || -> Vec<Workload> {
            let one = |name: &str, holdout| {
                let text =
                    format!("name='{name}'\ncmd='x'\noracle='stdout-equal'\nholdout={holdout}");
                toml::from_str(&text).unwrap()
            };
            vec![one("a", false), one("b", false), one("h", true)]
        };
        let select = |names: &[&str]| {
            let mut all = make();
            let names: Vec<_> = names.iter().map(|n| n.to_string()).collect();
            select_train_workloads(&mut all, &names)?;
            Ok::<_, anyhow::Error>(all.into_iter().map(|w| w.name).collect::<Vec<_>>())
        };
        assert_eq!(select(&["b"]).unwrap(), ["b", "h"]);
        assert_eq!(select(&[]).unwrap(), ["a", "b", "h"]);
        assert!(select(&["x"]).unwrap_err().to_string().contains("unknown"));
        assert!(select(&["h"]).unwrap_err().to_string().contains("holdout"));
        let mut only_holdout = make().split_off(2);
        assert!(select_train_workloads(&mut only_holdout, &[]).is_err());
        assert_eq!(workload_roles(&make())["h"], "holdout");
    }

    #[test]
    fn invalid_manifests_fail_at_load() {
        let repo = temp("config-invalid");
        let (header, workload) = MANIFEST.split_once("[[workloads]]").unwrap();
        for (text, message) in [
            (MANIFEST.replace("version = 1", "version = 2"), "version"),
            (format!("unknown = 1\n{MANIFEST}"), "unknown field"),
            (format!("{MANIFEST}\n[gate]\nunknown = 1"), "unknown field"),
            (format!("{MANIFEST}\n[gate]\nab_pairs = 5"), "0.0625"),
            (header.to_string(), "workloads"),
            (format!("{MANIFEST}\nholdout = true"), "non-holdout"),
            (MANIFEST.replace("--out", ">"), "hyperfine --shell=none"),
            (format!("{MANIFEST}\n[[workloads]]{workload}"), "duplicate"),
            (MANIFEST.replace("one", ""), "invalid workload name"),
            (MANIFEST.replace("one", "../file"), "invalid workload name"),
            (MANIFEST.replace("one", "a:b"), "invalid workload name"),
            (MANIFEST.replace("{out}", "output"), "requires {out}"),
            (MANIFEST.replace("file-equal", "custom"), "unknown variant"),
        ] {
            let err = load(&repo, &text).unwrap_err();
            assert!(format!("{err:#}").contains(message), "{err:#}");
        }
        for key in [
            "max_rounds",
            "candidates_per_round",
            "max_attempts",
            "beam_width",
        ] {
            let text = format!("{MANIFEST}\n[target]\n{key} = 0");
            assert!(load(&repo, &text).unwrap_err().to_string().contains(key));
        }
        for key in [
            "max_changed_loc",
            "max_macro_changed_loc",
            "max_fn_lines",
            "max_fn_cyclomatic",
            "unknown",
        ] {
            let text = format!("{MANIFEST}\n[gate.complexity]\n{key} = 0");
            assert!(format!("{:#}", load(&repo, &text).unwrap_err()).contains(key));
        }
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn explicit_beam_and_scope_override_manifest_and_validate_after_merge() {
        use crate::{Cli, Cmd};
        use clap::{CommandFactory, FromArgMatches};
        let repo = temp("config-beam");
        let text = format!(
            "{MANIFEST}\n[target]\nscope = 'macro'\nbeam_width = 4\n[gate.complexity]\nmax_fn_nesting = 0\nmax_changed_loc = 17"
        );
        let path = repo.join("rsi.toml");
        fs::write(&path, &text).unwrap();
        let run = |flags: &[&str]| -> Result<Config> {
            let base = [
                "atlas-harness",
                "run",
                repo.to_str().unwrap(),
                "--agent-cmd",
                "true",
                "--config",
                path.to_str().unwrap(),
            ];
            let matches = Cli::command().try_get_matches_from(base.iter().chain(flags))?;
            let Cmd::Run(mut args) = Cli::from_arg_matches(&matches)?.command else {
                unreachable!()
            };
            Ok(args
                .load_config(matches.subcommand_matches("run").unwrap())?
                .unwrap())
        };
        let cfg = run(&[]).unwrap();
        assert_eq!((cfg.target.scope, cfg.target.beam_width), (Scope::Macro, 4));
        let limits = cfg.gate.complexity.unwrap();
        assert_eq!(limits.max_fn_nesting, Some(0));
        assert_eq!(limits.loc_limit(true), Some(17));
        fs::write(&path, format!("{text}\nmax_macro_changed_loc = 23")).unwrap();
        let cfg = run(&["--beam-width", "1", "--scope", "hybrid"]).unwrap();
        assert_eq!(
            (cfg.target.scope, cfg.target.beam_width),
            (Scope::Hybrid, 1)
        );
        let limits = cfg.gate.complexity.unwrap();
        assert_eq!(limits.loc_limit(false), Some(17));
        assert_eq!(limits.loc_limit(true), Some(23));
        assert!(
            run(&["--beam-width", "0"])
                .unwrap_err()
                .to_string()
                .contains("beam_width")
        );
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn v2_additions_parse_validate_and_stay_out_of_a_default_config() {
        let json = serde_json::to_value(ConfigV2::default()).unwrap();
        for (table, keys) in [
            (
                "cpp",
                "jobs cache_dir fast_pch pch_warm cache_errors max_rss base_report index_cmd allow_full_reindex",
            ),
            ("execution", "stage agent_timeout_seconds"),
            (
                "rsi",
                "seed seed_direction seed_depth include_prefix max_cost_usd max_tokens",
            ),
            ("profile", "root"),
        ] {
            for key in keys.split(' ') {
                assert!(json[table].get(key).is_none(), "{table}.{key}");
            }
        }
        assert!(
            toml::from_str::<ConfigV2>("[cpp]")
                .unwrap()
                .cpp
                .allow_full_reindex
        );
        let text = r#"
            [cpp]
            jobs = 8
            cache_dir = "/cache"
            fast_pch = true
            pch_warm = true
            cache_errors = true
            max_rss = "24G"
            base_report = "/report.json"
            index_cmd = ["idx", "{atlas_out}"]
            allow_full_reindex = false
            [execution.stage.gen]
            network = true
            [execution.stage.agent]
            ro_paths = ["/home/a/.sub"]
            [rsi]
            seed = ["cmd"]
            seed_direction = "callers"
            seed_depth = 0
            include_prefix = ["src"]
            [profile]
            root = "main"
        "#;
        let cfg: ConfigV2 = toml::from_str(text).unwrap();
        assert!(cfg.execution.stage[&StageName::Generate].network);
        let json = serde_json::to_value(&cfg).unwrap();
        assert_eq!(json["cpp"]["allow_full_reindex"], false);
        assert_eq!(json["execution"]["stage"]["generate"]["network"], true);
        assert_eq!(json["rsi"]["seed_direction"], "callers");
        let fields = |cfg: &ConfigV2| -> Vec<String> {
            let found = cfg.diagnostics(Path::new("client")).unwrap();
            found.into_iter().map(|d| d.field).collect()
        };
        let new = ["cpp.jobs", "cpp.max_rss", "cpp.index_cmd"];
        assert!(!fields(&cfg).iter().any(|f| new.contains(&f.as_str())));
        let bad = text
            .replace("jobs = 8", "jobs = 0")
            .replace("24G", "0")
            .replace(r#"["idx", "{atlas_out}"]"#, "[]");
        let bad = fields(&toml::from_str(&bad).unwrap());
        assert!(new.iter().all(|f| bad.iter().any(|b| b == f)), "{bad:?}");
        for text in [
            "[execution.stage.preflight]",
            "[execution.stage.agent]\nrw_paths = []",
            "[rsi]\nseed_direction = 'up'",
        ] {
            assert!(toml::from_str::<ConfigV2>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn agent_timeout_and_max_cost_usd_validate_and_resolve() {
        use crate::sandbox::Stage;
        let default_cfg: ConfigV2 = toml::from_str("[execution]\n").unwrap();
        assert_eq!(default_cfg.execution.timeout_seconds(&Stage::Agent), 600);
        assert_eq!(default_cfg.execution.timeout_seconds(&Stage::Build), 600);

        let cfg: ConfigV2 = toml::from_str(
            "[execution]\ncommand_timeout_seconds = 600\nagent_timeout_seconds = 180\n[rsi]\nmax_cost_usd = 2.5\n",
        )
        .unwrap();
        assert_eq!(cfg.execution.timeout_seconds(&Stage::Agent), 180);
        assert_eq!(cfg.execution.timeout_seconds(&Stage::Build), 600);
        assert_eq!(cfg.rsi.max_cost_usd, Some(2.5));
        let fields = |c: &ConfigV2| -> Vec<String> {
            c.diagnostics(Path::new("client"))
                .unwrap()
                .into_iter()
                .map(|d| d.field)
                .collect()
        };
        assert!(!fields(&cfg).iter().any(|f| {
            matches!(
                f.as_str(),
                "execution.agent_timeout_seconds" | "rsi.max_cost_usd"
            )
        }));
        for (bad_toml, expected) in [
            (
                "[execution]\nagent_timeout_seconds = 0\n",
                "execution.agent_timeout_seconds",
            ),
            ("[rsi]\nmax_cost_usd = 0.0\n", "rsi.max_cost_usd"),
            ("[rsi]\nmax_cost_usd = -1.5\n", "rsi.max_cost_usd"),
            ("[rsi]\nmax_cost_usd = nan\n", "rsi.max_cost_usd"),
        ] {
            let bad: ConfigV2 = toml::from_str(bad_toml).unwrap();
            assert!(
                fields(&bad).iter().any(|f| f == expected),
                "{bad_toml} -> {:?}",
                fields(&bad)
            );
        }
    }

    #[test]
    fn max_tokens_parses_and_must_be_positive() {
        let diagnostic = |text: &str| {
            let cfg: ConfigV2 = toml::from_str(text).unwrap();
            let found = cfg.diagnostics(Path::new("client")).unwrap();
            let of = found.into_iter().find(|d| d.field == "rsi.max_tokens");
            (cfg.rsi.max_tokens, of.map(|d| d.fix))
        };
        assert_eq!(diagnostic("[rsi]\n"), (None, None));
        assert_eq!(
            diagnostic("[rsi]\nmax_tokens = 2000000\n"),
            (Some(2_000_000), None)
        );
        assert_eq!(
            diagnostic("[rsi]\nmax_tokens = 0\n"),
            (Some(0), Some("use a positive integer".into()))
        );
        for text in ["[rsi]\nmax_tokens = -1\n", "[rsi]\nmax_tokens = 1.5\n"] {
            assert!(toml::from_str::<ConfigV2>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn explicit_seed_flags_override_both_versions() {
        use crate::Cli;
        use clap::{CommandFactory, FromArgMatches};
        let flags = [
            "atlas-harness",
            "run",
            ".",
            "--agent-cmd",
            "true",
            "--config",
            "x",
            "--seed",
            "a",
            "--seed",
            "b",
            "--seed-direction",
            "both",
            "--seed-depth",
            "2",
            "--include-prefix",
            "lib",
        ];
        for (given, seed, direction, depth, prefix) in [
            (7, vec!["t"], SeedDirection::Callers, 9, "src"),
            (flags.len(), vec!["a", "b"], SeedDirection::Both, 2, "lib"),
        ] {
            let matches = Cli::command()
                .try_get_matches_from(&flags[..given])
                .unwrap();
            let crate::Cmd::Run(args) = Cli::from_arg_matches(&matches).unwrap().command else {
                unreachable!()
            };
            let matches = matches.subcommand_matches("run").unwrap();
            let scope = "seed = ['t']\nseed_direction = 'callers'\nseed_depth = 9\ninclude_prefix = ['src']";
            let mut v1: Config = toml::from_str(&format!("{MANIFEST}\n[target]\n{scope}")).unwrap();
            CliOverrides {
                args: &args,
                matches,
            }
            .apply(&mut v1);
            let t = v1.target;
            assert_eq!(
                (t.seed, t.include_prefix),
                (
                    seed.iter().map(|s| s.to_string()).collect(),
                    vec![prefix.to_owned()]
                )
            );
            assert_eq!(
                (t.seed_direction, t.seed_depth),
                (Some(direction), Some(depth))
            );
            let mut r = toml::from_str::<ConfigV2>(&format!("[rsi]\n{scope}"))
                .unwrap()
                .rsi;
            r.override_scope(matches);
            assert_eq!(r.seed, seed);
            assert_eq!(r.include_prefix, [prefix]);
            assert_eq!(
                (r.seed_direction, r.seed_depth),
                (Some(direction), Some(depth))
            );
        }
        assert!(
            Cli::command()
                .try_get_matches_from(flags.iter().filter(|f| !["--config", "x"].contains(f)))
                .is_err()
        );
    }

    #[test]
    fn profile_commands_accept_strings_and_lists_and_resolve_per_channel() {
        let repo = temp("config-channels");
        let text = MANIFEST
            .replace(
                "[profile]",
                r#"
            profile_bin = "common"
            cpu_profile_build_cmd = "build cpu"
            mem_profile_build_cmd = "build mem"
            cpu_profile_bin = "{target_dir}/cpu"
            mem_profile_bin = "  "
            [profile]
            cpu_cmd = ["first", "", "  ", "second"]
        "#,
            )
            .replace(r#""\t""#, "'heap'");
        let cfg = load(&repo, &text).unwrap();
        assert_eq!(cfg.profile.cpu_cmd, ["first", "second"]);
        assert_eq!(cfg.profile.mem_cmd, ["heap"]);
        let build = &cfg.build;
        assert_eq!(channel_profile_build_cmd(build, true), Some("build cpu"));
        assert_eq!(channel_profile_build_cmd(build, false), Some("build mem"));
        assert_eq!(
            resolve_channel_profile_bin(&repo, &repo, None, build, true),
            repo.join("target/cpu")
        );
        assert_eq!(
            resolve_channel_profile_bin(&repo, &repo, None, build, false),
            repo.join("common")
        );
        let fallback = text.replace("build cpu", " ").replace(
            "\nprofile_build_cmd = \" \"",
            "\nprofile_build_cmd = \"shared\"",
        );
        let cfg = load(&repo, &fallback).unwrap();
        assert_eq!(channel_profile_build_cmd(&cfg.build, true), Some("shared"));
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn corpus_is_required_only_when_referenced() {
        let repo = temp("config-corpus");
        for field in ["build_cmd", "test_cmd", "extra_check", "atlas_cmd"] {
            let text = MANIFEST
                .replace("build_cmd = \"  \"", "")
                .replace("test_cmd = \"\"", "")
                .replace("[build]", &format!("[build]\n{field} = '{{corpus}}'"));
            assert!(
                load(&repo, &text)
                    .unwrap_err()
                    .to_string()
                    .contains("corpus")
            );
        }
        for channel in ["cpu", "mem"] {
            let text = MANIFEST.replace(
                "[build]",
                &format!("[build]\n{channel}_profile_build_cmd = '{{corpus}}'"),
            );
            load(&repo, &text).unwrap();
            let active = text.replace(r#"mem_cmd = "\t""#, &format!("{channel}_cmd = 'profile'"));
            assert!(
                load(&repo, &active)
                    .unwrap_err()
                    .to_string()
                    .contains("corpus")
            );
        }
        let examples = [
            MANIFEST.replace("{bin}", "{bin} {corpus}"),
            MANIFEST.replace("[profile]", "[profile]\ncpu_cmd = '{corpus}/cpu'"),
            MANIFEST.replace(r#""\t""#, "'{corpus}/mem'"),
            MANIFEST.replace("[profile]", "[profile]\ncpu_cmd = ['ok', '{corpus}/cpu']"),
            MANIFEST.replace(r#""\t""#, "['ok', '{corpus}/mem']"),
        ];
        for text in &examples {
            let err = load(&repo, text).unwrap_err();
            assert!(err.to_string().contains("corpus"));
        }
        fs::create_dir(repo.join("corpus")).unwrap();
        for text in &examples {
            load(&repo, text).unwrap();
        }
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn cpp_build_and_profile_paths() {
        let wt = temp("cpp-paths");
        let state = wt.join("state");
        let target = state.join("target");
        let manifest = |dir, cdb| {
            MANIFEST.replace(
                "[build]",
                &format!("[build]\nbuild_dir='{dir}'\ncompile_commands='{cdb}'"),
            )
        };
        let blank = load(&wt, &manifest(" ", "")).unwrap().build;
        assert_eq!((blank.build_dir, blank.compile_commands), (None, None));
        let mut b = load(&wt, &manifest("{target_dir}/rel", "{state}/db"))
            .unwrap()
            .build;
        assert_eq!(b.compile_commands.as_deref(), Some("{state}/db"));
        let bin = |build: &Build| resolve_release_bin(&wt, &state, Some(&target), build, true);
        let exe = format!("tool{EXE_SUFFIX}");
        assert_eq!(bin(&b), target.join("rel").join(&exe));
        b.release_bin = format!("{{state}}/{exe}");
        assert_eq!(bin(&b), state.join(&exe));
        b.build_cmd = Some("make".into());
        b.release_bin = "{worktree}/custom".into();
        assert_eq!(bin(&b), wt.join("custom"));
        b.profile_bin = Some("{state}/p".into());
        b.cpu_profile_bin = Some("{worktree}/cpu".into());
        b.mem_profile_bin = Some("{target_dir}/mem".into());
        assert_eq!(resolve_profile_bin(&wt, &state, None, &b), state.join("p"));
        for (cpu, expected) in [(true, wt.join("cpu")), (false, target.join("mem"))] {
            assert_eq!(
                resolve_channel_profile_bin(&wt, &state, Some(&target), &b, cpu),
                expected
            );
        }
        fs::remove_dir_all(wt).unwrap();
    }

    #[test]
    fn profile_location_does_not_follow_the_release_build_command() {
        let wt = temp("config-paths");
        let mut build = load(&wt, MANIFEST).unwrap().build;
        let dir = wt.join("shared");
        let exe = format!("tool{EXE_SUFFIX}");
        assert_eq!(
            resolve_release_bin(&wt, &wt, None, &build, false),
            wt.join("target/release").join(&exe)
        );
        assert_eq!(
            resolve_release_bin(&wt, &wt, Some(&dir), &build, false),
            dir.join("release").join(&exe)
        );
        build.build_cmd = Some("cmake --build build".into());
        build.release_bin = "build/tool".into();
        assert_eq!(
            resolve_release_bin(&wt, &wt, None, &build, false),
            wt.join("build/tool")
        );
        assert_eq!(before_bin(&wt), wt.join(format!("before-bin{EXE_SUFFIX}")));
        assert_eq!(
            resolve_profile_bin(&wt, &wt, None, &build),
            wt.join("target/profiling").join(&exe)
        );
        assert_eq!(
            resolve_profile_bin(&wt, &wt, Some(&dir), &build),
            dir.join("profiling").join(&exe)
        );
        build.profile_bin = Some("{target_dir}/dhat/tool".into());
        assert_eq!(
            resolve_profile_bin(Path::new("wt"), &wt, None, &build),
            Path::new("wt/target/dhat/tool")
        );
        assert_eq!(
            resolve_profile_bin(&wt, &wt, Some(&dir), &build),
            dir.join("dhat/tool")
        );
        build.profile_bin = Some("profile/custom".into());
        assert_eq!(
            resolve_profile_bin(&wt, &wt, Some(&dir), &build),
            wt.join("profile/custom")
        );
        build.profile_bin = Some(dir.join("custom").display().to_string());
        assert_eq!(
            resolve_profile_bin(&wt, &wt, None, &build),
            dir.join("custom")
        );
        fs::remove_dir_all(wt).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_missing_target_is_followed() {
        use std::os::unix::fs::symlink;
        let dir = temp("dangling").canonicalize().unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        symlink("hop", dir.join("sub/log")).unwrap();
        symlink("../away/live", dir.join("sub/hop")).unwrap();
        symlink(dir.join("away"), dir.join("folder")).unwrap();
        let live = dir.join("away/live");
        for path in ["sub/log", "sub/hop", "folder/live", "sub/../folder/live"] {
            assert_eq!(normalized(&dir.join(path)).unwrap(), live, "{path}");
        }
        assert!(same_file(&dir.join("sub/log"), &live).unwrap());
        // the same once there is one
        fs::create_dir(dir.join("away")).unwrap();
        fs::write(&live, "").unwrap();
        assert_eq!(normalized(&dir.join("sub/log")).unwrap(), live);
        symlink("ring", dir.join("ring")).unwrap();
        assert!(normalized(&dir.join("ring")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn render_paths_once_and_preserve_other_shell_braces() {
        let raw = "{bin} {profile_bin} {out} {corpus} {worktree} {state} {target_dir}";
        assert_eq!(render_template(raw, &TemplateVars::default()), raw);
        let vars = TemplateVars {
            bin: Some(Path::new("tool{out}")),
            profile_bin: Some(Path::new("profile")),
            out: Some(Path::new("result")),
            corpus: Some(Path::new("inputs")),
            worktree: Some(Path::new("work")),
            state: Some(Path::new("state")),
            target_dir: Some(Path::new("build")),
        };
        assert_eq!(
            render_template(
                "{bin} {profile_bin} {out} {corpus} {worktree} {state} {target_dir} ${HOME} {out}",
                &vars
            ),
            "tool{out} profile result inputs work state build ${HOME} result"
        );
    }
}

#[cfg(test)]
mod v2_tests {
    use super::*;
    use crate::{Cli, Cmd, PlanFormat, ReportFormat};
    use clap::{CommandFactory, Parser};
    const GOOD: &str = r#"
version = 2
[vcs]
baseline = "prepared"
prepared_dir = "s0"
unopened_changes = "restore-have"
[workspace]
state_root = "state"
editable = ["lib/"]
static_generated_inputs = ["headers"]
[cpp]
compile_commands = "cdb.json"
gen_cmd = { argv = ["generate"], cwd = "{workspace}" }
path_map = ["orig={workspace}"]
[execution]
sandbox = "custom"
sandbox_cmd = ["wrap"]
build = ["make"]
release_bin = "{build_dir}/app"
test = { argv = ["tests"] }
test_format = "ctest"
env = { CXX = "clang++" }
[rsi]
objective = "memory"
[gate.complexity]
max_changed_loc = 150
[profile]
cpu_cmd = [["cpu"], {argv=["second"],cwd="src"}]
mem_cmd = []
[[workloads]]
name = "demo"
cmd = "{bin}"
cwd = "bench"
oracle = "custom"
comparator = ["cmp"]
comparator_version_cmd = ["cmp", "--version"]
[output]
directory = "{state}/export"
"#;

    fn load(text: &str) -> Result<ConfigV2> {
        load_v2(text, Path::new("client"), VcsArg::Auto, None)
    }

    #[test]
    fn command_forms_defaults_and_strict_tables() -> Result<()> {
        let cfg = load(GOOD)?;
        assert_eq!(cfg.workspace.source_subdir, Path::new("."));
        assert_eq!(cfg.execution.cwd, "{workspace}");
        assert_eq!(cfg.profile.cpu_cmd[0].argv(), ["cpu"]);
        assert_eq!(cfg.profile.cpu_cmd[1].cwd(), Some("src"));
        assert_eq!(cfg.execution.test.unwrap().cwd(), None);
        assert_eq!(cfg.vcs.unopened_changes, UnopenedChanges::RestoreHave);
        assert_eq!(cfg.gate.complexity.unwrap().max_changed_loc, Some(150));
        load(&GOOD.replace(
            "comparator_version_cmd = [\"cmp\", \"--version\"]",
            "comparator_version = '1'",
        ))?;
        for (from, to) in [
            ("version = 2", "version = 1"),
            ("[vcs]", "[vcs]\nserver_writes=false"),
            ("[cpp]", "[cpp]\nreject_original_source_paths=false"),
            ("[rsi]", "[rsi]\nstrategy='beam'"),
            ("[output]", "[output]\nmode='auto'"),
            ("sandbox = \"custom\"", "sandbox = 'none'"),
            ("test = {", "test = { other=1,"),
            ("[workspace]", "[workspace]\nother=1"),
            ("[gate.complexity]", "[gate.complexity]\nother=1"),
            ("[profile]", "[profile]\nother=1"),
            ("[[workloads]]", "[[workloads]]\nother=1"),
        ] {
            assert!(load(&GOOD.replace(from, to)).is_err(), "{to}");
        }
        Ok(())
    }

    #[test]
    fn vcs_matrix() {
        use VcsArg::*;
        for git in [true, false] {
            for p4 in [true, false] {
                for cli in [Auto, Git, P4] {
                    assert_eq!(
                        resolve_vcs(cli, None, git, p4).ok(),
                        (git && cli != P4).then_some(ResolvedVcs::Git)
                    );
                    for kind in [VcsKind::P4, VcsKind::Git] {
                        for baseline in [Baseline::Have, Baseline::Prepared, Baseline::Submitted] {
                            let v = Vcs {
                                kind,
                                baseline,
                                ..Default::default()
                            };
                            let expected = match (cli, kind, baseline, git, p4) {
                                (Git, ..) | (_, VcsKind::Git, ..) => None,
                                (_, _, Baseline::Prepared, ..) => Some(ResolvedVcs::Prepared),
                                (P4, _, Baseline::Have, _, true)
                                | (Auto, _, Baseline::Have, false, true) => Some(ResolvedVcs::Have),
                                _ => None,
                            };
                            assert_eq!(resolve_vcs(cli, Some(&v), git, p4).ok(), expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn preflight_diagnostics() -> Result<()> {
        for (from, to, field) in [
            ("prepared_dir = \"s0\"", "", "vcs.prepared_dir"),
            ("[vcs]", "[vcs]\nkind='git'", "vcs.kind"),
            ("\"prepared\"", "\"submitted\"", "vcs.baseline"),
            ("[\"lib/\"]", "[]", "workspace.editable"),
            ("\"state\"", "\"client/inside\"", "workspace.state_root"),
            ("\"state\"", "\".\"", "workspace.state_root"),
            ("\"state\"", "\"s0\"", "workspace.state_root"),
            ("{state}/export", "{state}/../client", "output.directory"),
            ("{state}/export", "s0/out", "output.directory"),
            ("{state}/export", ".", "output.directory"),
            (
                "compile_commands = \"cdb.json\"",
                "",
                "cpp.compile_commands",
            ),
            ("build = [\"make\"]", "", "execution.build"),
            ("test = { argv = [\"tests\"] }", "", "execution.test"),
            ("test_format = \"ctest\"", "", "execution.test_format"),
            ("CXX", "P4PORT", "execution.env"),
            ("CXX", "p4tickets", "execution.env"),
            ("[\"wrap\"]", "[]", "execution.sandbox_cmd"),
            ("comparator = [\"cmp\"]", "", "workloads.demo.comparator"),
            (
                "comparator_version_cmd = [\"cmp\", \"--version\"]",
                "",
                "workloads.demo.comparator_version",
            ),
        ] {
            let err = load(&GOOD.replace(from, to)).unwrap_err();
            assert!(err.to_string().contains(field), "{from} -> {to}: {err}");
        }
        let missing: ConfigV2 = toml::from_str("version=2")?;
        let errors = missing.diagnostics(Path::new("client"))?;
        assert!(errors.len() >= 7 && errors.iter().all(|e| !e.fix.is_empty()));
        let bwrap = GOOD.replace("sandbox = \"custom\"", "sandbox = 'bwrap'");
        assert_eq!(load(&bwrap).is_ok(), cfg!(target_os = "linux"));
        assert!(load_v2(GOOD, Path::new("client"), VcsArg::Git, None).is_err());
        Ok(())
    }

    #[test]
    fn cli_and_legacy_flags() -> Result<()> {
        assert!(matches!(
            Cli::try_parse_from([
                "h", "plan", ".", "--config", "cfg", "--vcs", "p4", "--format", "json", "--full"
            ])?
            .command,
            Cmd::Plan {
                vcs: VcsArg::P4,
                format: PlanFormat::Json,
                full: true,
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["h", "report", "."])?.command,
            Cmd::Report {
                format: ReportFormat::Md,
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["h", "report", ".", "--format", "json"])?.command,
            Cmd::Report {
                format: ReportFormat::Json,
                ..
            }
        ));
        let args = ["h", "run", "client", "--config", "cfg", "--agent", "codex"];
        let parse = |extra: &[&str]| -> Result<ConfigV2> {
            let m = Cli::command().try_get_matches_from(args.iter().chain(extra))?;
            let run = m.subcommand_matches("run").unwrap();
            load_v2(
                GOOD,
                Path::new("client"),
                *run.get_one("vcs").unwrap(),
                Some(run),
            )
        };
        assert_eq!(
            parse(&["--scope", "macro", "--beam-width", "3"])?
                .rsi
                .beam_width,
            3
        );
        for flag in [
            "--bench-bin",
            "--bench-cmd",
            "--gbench",
            "--min-speedup-pct",
            "--max-rss-pct",
            "--mode",
        ] {
            let err = parse(&[flag, if flag == "--mode" { "perf" } else { "2" }]).unwrap_err();
            assert!(err.to_string().contains(flag));
        }
        let Cmd::Run(mut a) = Cli::try_parse_from([
            "h", "run", ".", "--mode", "perf", "--agent", "codex", "--vcs", "p4",
        ])?
        .command
        else {
            unreachable!()
        };
        assert!(a.load_config(&ArgMatches::default()).is_err());
        Ok(())
    }
}
