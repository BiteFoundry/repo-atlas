//! Explicit atlas-rsi.toml configuration, shared by the runner and measurement gates.

use crate::RunArgs;
use anyhow::{Context as _, Result, ensure};
use clap::{ArgMatches, parser::ValueSource};
use serde::Deserialize;
use std::collections::HashSet;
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
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub release_bin: String,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeMetric {
    Instructions,
    Wall,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gate {
    pub time_metric: TimeMetric,
    pub min_speedup_pct: f64,
    pub min_rss_reduction_pct: f64,
    pub max_rss_regression_pct: f64,
    pub max_speed_regression_pct: f64,
    pub ab_pairs: usize,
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
            complexity: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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
    let mut cfg: Config =
        toml::from_str(&crate::read(path)?).with_context(|| path.display().to_string())?;
    if let Some(cli) = cli {
        cli.apply(&mut cfg);
    }
    let build = &mut cfg.build;
    for cmd in [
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
    let mut names = HashSet::new();
    for w in &cfg.workloads {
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
            w.oracle != Oracle::FileEqual || w.cmd.contains("{out}"),
            "{name}: file-equal requires {{out}} in cmd"
        );
    }
    let profile = &cfg.profile;
    if cfg
        .workloads
        .iter()
        .map(|w| &w.cmd)
        .chain(&profile.cpu_cmd)
        .chain(&profile.mem_cmd)
        .any(|cmd| cmd.contains("{corpus}"))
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

pub fn resolve_release_bin(worktree: &Path, target_dir: Option<&Path>, build: &Build) -> PathBuf {
    if build.build_cmd.is_some() {
        return worktree.join(&build.release_bin);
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
    target_dir: Option<&Path>,
    build: &Build,
    is_cpu: bool,
) -> PathBuf {
    profile_path(
        worktree,
        target_dir,
        build,
        channel_profile_bin(build, is_cpu),
    )
}

pub fn resolve_profile_bin(worktree: &Path, target_dir: Option<&Path>, build: &Build) -> PathBuf {
    profile_path(worktree, target_dir, build, build.profile_bin.as_deref())
}

fn profile_path(
    worktree: &Path,
    target_dir: Option<&Path>,
    build: &Build,
    path: Option<&str>,
) -> PathBuf {
    if let Some(path) = path {
        let dir = target_dir.unwrap_or(Path::new("target"));
        return worktree.join(path.replace("{target_dir}", &dir.to_string_lossy()));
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

pub struct TemplateVars<'a> {
    pub bin: &'a Path,
    pub profile_bin: &'a Path,
    pub out: &'a Path,
    pub corpus: &'a Path,
    pub worktree: &'a Path,
    pub state: &'a Path,
    pub target_dir: &'a Path,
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
        if let Some((key, path)) = paths.iter().find(|(key, _)| part.starts_with(key)) {
            result.push_str(&path.to_string_lossy());
            result.push_str(&part[key.len()..]);
        } else {
            result.push('{');
            result.push_str(part);
        }
    }
    result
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
    fn invalid_manifests_fail_at_load() {
        let repo = temp("config-invalid");
        let (header, workload) = MANIFEST.split_once("[[workloads]]").unwrap();
        for (text, message) in [
            (MANIFEST.replace("version = 1", "version = 2"), "version"),
            (format!("unknown = 1\n{MANIFEST}"), "unknown field"),
            (format!("{MANIFEST}\n[gate]\nunknown = 1"), "unknown field"),
            (format!("{MANIFEST}\n[gate]\nab_pairs = 5"), "0.0625"),
            (header.to_string(), "workloads"),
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
            resolve_channel_profile_bin(&repo, None, build, true),
            repo.join("target/cpu")
        );
        assert_eq!(
            resolve_channel_profile_bin(&repo, None, build, false),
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
    fn profile_location_does_not_follow_the_release_build_command() {
        let wt = temp("config-paths");
        let mut build = load(&wt, MANIFEST).unwrap().build;
        let dir = wt.join("shared");
        let exe = format!("tool{EXE_SUFFIX}");
        assert_eq!(
            resolve_release_bin(&wt, None, &build),
            wt.join("target/release").join(&exe)
        );
        assert_eq!(
            resolve_release_bin(&wt, Some(&dir), &build),
            dir.join("release").join(&exe)
        );
        build.build_cmd = Some("cmake --build build".into());
        build.release_bin = "build/tool".into();
        assert_eq!(
            resolve_release_bin(&wt, None, &build),
            wt.join("build/tool")
        );
        assert_eq!(before_bin(&wt), wt.join(format!("before-bin{EXE_SUFFIX}")));
        assert_eq!(
            resolve_profile_bin(&wt, None, &build),
            wt.join("target/profiling").join(&exe)
        );
        assert_eq!(
            resolve_profile_bin(&wt, Some(&dir), &build),
            dir.join("profiling").join(&exe)
        );
        build.profile_bin = Some("{target_dir}/dhat/tool".into());
        assert_eq!(
            resolve_profile_bin(Path::new("wt"), None, &build),
            Path::new("wt/target/dhat/tool")
        );
        assert_eq!(
            resolve_profile_bin(&wt, Some(&dir), &build),
            dir.join("dhat/tool")
        );
        build.profile_bin = Some("profile/custom".into());
        assert_eq!(
            resolve_profile_bin(&wt, Some(&dir), &build),
            wt.join("profile/custom")
        );
        build.profile_bin = Some(dir.join("custom").display().to_string());
        assert_eq!(resolve_profile_bin(&wt, None, &build), dir.join("custom"));
        fs::remove_dir_all(wt).unwrap();
    }

    #[test]
    fn render_paths_once_and_preserve_other_shell_braces() {
        let vars = TemplateVars {
            bin: Path::new("tool{out}"),
            profile_bin: Path::new("profile"),
            out: Path::new("result"),
            corpus: Path::new("inputs"),
            worktree: Path::new("work"),
            state: Path::new("state"),
            target_dir: Path::new("build"),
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
