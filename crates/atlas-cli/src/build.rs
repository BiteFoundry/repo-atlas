//! `repo-atlas build`: a Rust workspace → atlas data, through `rust-analyzer scip`.
use anyhow::{Context, bail};
use atlas_extract::cfg::TargetCfg;
use atlas_extract::conditions::{
    BuildEnv, CargoConfigTarget, IndexSource, RequestSource, parse_cargo_config_target,
};
use atlas_extract::config::{Config, IndexConfig};
use atlas_extract::git::{first_parent, is_ancestor, rev_parse, run as git};
use atlas_extract::history::{self, Step};
use atlas_extract::{BuildReport, Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, FileChange, FunctionMetrics, IndexSettings, Repo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

pub struct Options {
    pub dir: PathBuf,
    pub scip: Option<PathBuf>,
    pub name: Option<String>,
    pub rust_analyzer: Option<String>,
    /// atlas.toml; by default the one in `dir` if there is one
    pub config: Option<PathBuf>,
    /// `A..B`: snapshot A, then each first-parent commit up to B
    pub commits: Option<String>,
    /// the last N first-parent commits (`HEAD~N..HEAD`)
    pub last: Option<usize>,
    /// existing data with history: the first-parent commits after its last one are added
    pub append: Option<PathBuf>,
    /// with `append`: the last commit to add (HEAD by default)
    pub to: Option<String>,
    /// history: how many commits are indexed at the same time, each in its own worktree
    pub jobs: usize,
    /// the cargo feature options given on the command line; they replace atlas.toml's `[index]`
    pub features: Option<Features>,
    /// MIR alone, without the LLVM IR compile (`--no-ir`)
    pub no_ir: bool,
}

/// The cargo feature options the workspace is indexed with (`--features`, `--all-features`,
/// `--no-default-features`, or atlas.toml's `[index]`). The default is what cargo builds
/// without options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Features {
    /// sorted, each once
    pub list: Vec<String>,
    pub all: bool,
    pub no_default: bool,
}

impl Features {
    /// `list` as cargo takes it: names separated by commas or spaces, in one value or several.
    pub fn new(list: &[String], all: bool, no_default: bool) -> Self {
        let mut list: Vec<String> = list
            .iter()
            .flat_map(|s| s.split(|c: char| c == ',' || c.is_whitespace()))
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        list.sort();
        list.dedup();
        Self {
            list,
            all,
            no_default,
        }
    }

    pub fn is_default(&self) -> bool {
        self.list.is_empty() && !self.all && !self.no_default
    }

    /// The setting of `config` (atlas.toml's `[index]`, or the command line's put there).
    fn of(config: &Config) -> Self {
        config.index.as_ref().map_or_else(Self::default, |c| {
            Self::new(&c.features, c.all_features, c.no_default_features)
        })
    }

    fn to_config(&self) -> IndexConfig {
        IndexConfig {
            features: self.list.clone(),
            all_features: self.all,
            no_default_features: self.no_default,
        }
    }

    /// What the data records (`index`); none for the default.
    pub fn settings(&self) -> Option<IndexSettings> {
        (!self.is_default()).then(|| IndexSettings {
            features: (!self.list.is_empty()).then(|| self.list.clone()),
            all_features: self.all.then_some(true),
            no_default_features: self.no_default.then_some(true),
        })
    }

    pub fn from_settings(s: Option<&IndexSettings>) -> Self {
        s.map_or_else(Self::default, |s| {
            Self::new(
                s.features.as_deref().unwrap_or_default(),
                s.all_features == Some(true),
                s.no_default_features == Some(true),
            )
        })
    }

    /// As options of `repo-atlas build` and cargo: `--no-default-features --features a,b`.
    pub fn args(&self) -> String {
        let mut parts = Vec::new();
        if self.all {
            parts.push("--all-features".to_string());
        }
        if self.no_default {
            parts.push("--no-default-features".to_string());
        }
        if !self.list.is_empty() {
            parts.push(format!("--features {}", self.list.join(",")));
        }
        if parts.is_empty() {
            "기본 feature(옵션 없음)".into()
        } else {
            parts.join(" ")
        }
    }

    /// rust-analyzer's settings for `scip --config-path`. `cargo.features` and
    /// `cargo.noDefaultFeatures` go to its `cargo metadata` and to the `cargo check` it runs for
    /// the build scripts (OUT_DIR) and proc macros.
    fn ra_config(&self) -> serde_json::Value {
        let features = if self.all {
            serde_json::json!("all")
        } else {
            serde_json::json!(self.list)
        };
        serde_json::json!({ "cargo": { "features": features, "noDefaultFeatures": self.no_default } })
    }
}

/// The names of `list` cargo refuses for the workspace of `metadata` (`cargo metadata --no-deps`,
/// so its packages are the members), with why. Like cargo on the workspace: a plain name is
/// turned on in every member that has it and must be in one; `pkg/name` with a member `pkg` must
/// be one of its features; `dep/name` otherwise needs a member depending on `dep` (the
/// dependency's own features are not in this output).
fn unknown_features(metadata: &serde_json::Value, list: &[String]) -> Vec<String> {
    let packages = metadata["packages"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let has = |p: &serde_json::Value, f: &str| p["features"].get(f).is_some();
    let mut out = Vec::new();
    for name in list {
        match name.split_once('/') {
            None => {
                if !packages.iter().any(|p| has(p, name)) {
                    out.push(format!("{name}: 이 feature가 있는 workspace 패키지가 없음"));
                }
            }
            Some((pkg, f)) => match packages.iter().find(|p| p["name"] == pkg) {
                Some(p) if !has(p, f) => {
                    let mut known: Vec<&str> = p["features"]
                        .as_object()
                        .map(|m| m.keys().map(String::as_str).collect())
                        .unwrap_or_default();
                    known.retain(|k| *k != "default");
                    out.push(format!(
                        "{name}: 패키지 {pkg}에 feature {f}가 없음 (있는 것: {})",
                        if known.is_empty() {
                            "없음".to_string()
                        } else {
                            known.join(", ")
                        }
                    ));
                }
                Some(_) => {}
                None => {
                    let depends = packages.iter().any(|p| {
                        p["dependencies"].as_array().into_iter().flatten().any(|d| {
                            d["rename"]
                                .as_str()
                                .unwrap_or(d["name"].as_str().unwrap_or(""))
                                == pkg
                        })
                    });
                    if !depends {
                        out.push(format!(
                            "{name}: {pkg}는 workspace 패키지도 그 의존성도 아님"
                        ));
                    }
                }
            },
        }
    }
    out
}

/// Checks the feature names before indexing. rust-analyzer does not stop on a name cargo refuses:
/// it indexes the workspace without its dependencies (`cargo metadata --no-deps`) and exits 0.
fn check_features(dir: &Path, f: &Features) -> anyhow::Result<()> {
    if f.list.is_empty() {
        return Ok(());
    }
    let out = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(dir)
        .output()
        .context("cargo metadata 실행 실패")?;
    if !out.status.success() {
        bail!(
            "cargo metadata 실패: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("cargo metadata 출력 형식")?;
    let bad = unknown_features(&metadata, &f.list);
    if !bad.is_empty() {
        bail!("cargo가 받지 않는 feature: {}", bad.join("; "));
    }
    Ok(())
}

/// rust-analyzer's warning that `cargo metadata` failed (a feature cargo refuses, a dependency it
/// cannot get) and it went on with `--no-deps`: the index then has no dependencies.
fn metadata_fallback(log: &str) -> Option<String> {
    let at = log.find("returning succeeded result with `--no-deps`")?;
    let start = log[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = log[at..].find("\n\n").map_or(log.len(), |i| at + i);
    Some(log[start..end].trim().to_string())
}

/// `--no-code` (B8): every function body goes, and what the tools read from it stays as
/// `signature`, `metrics` and `endLine`. `hash` is still the body's.
pub(crate) fn strip_code(atlas: &mut Atlas) {
    let deltas =
        (atlas.commits.iter_mut().flatten()).filter_map(|c| c.delta.as_mut()?.functions.as_mut());
    let changed = deltas.flat_map(|d| d.added.iter_mut().chain(d.modified.iter_mut()).flatten());
    for f in atlas.base.functions.iter_mut().chain(changed) {
        if f.code.is_empty() {
            continue;
        }
        let m = atlas_engine::StaticMetrics::of(f);
        // the declaration ends at the body's `{`; code without one (Python, a plain script) would
        // go into the signature whole, so only its first line does
        let head = if f.file.ends_with(".py") || !f.code.contains('{') {
            f.code.lines().next().unwrap_or_default()
        } else {
            &f.code
        };
        f.signature
            .get_or_insert_with(|| atlas_engine::extract_signature(head));
        f.metrics.get_or_insert(FunctionMetrics {
            cyclomatic: m.cyclomatic,
            max_nesting: m.max_nesting,
            params: m.params,
            loop_depth: (m.loop_depth > 0).then_some(m.loop_depth),
        });
        // the line count was the code's when no end line was recorded
        f.end_line.get_or_insert(f.line + m.lines.max(1) - 1);
        f.code.clear();
    }
    atlas.no_code = Some(true);
}

pub enum Outcome {
    Built(Box<Built>),
    /// `--append` found no commit after the data's last one
    UpToDate {
        last: String,
    },
}

pub struct Built {
    pub atlas: Atlas,
    /// the last snapshot's report
    pub report: BuildReport,
    /// the rust-analyzer command used to index (`None` when `--scip` was given)
    pub rust_analyzer: Option<String>,
    /// snapshots extracted (1 without history)
    pub snapshots: usize,
    /// with `--append`: the data's commits after it (snapshots is the commits added)
    pub commits_total: Option<usize>,
    /// (step, seconds)
    pub times: Vec<(&'static str, f64)>,
}

const DEFAULT_RA: &str = "rust-analyzer";
const PINNED_TOOLCHAIN: &str = "1.99.1";
const RA_HINT: &str = "대상 저장소의 툴체인에 rust-analyzer가 없으면 rustup component add rust-analyzer, 또는 --rust-analyzer \"rustup run <툴체인> rust-analyzer\"";

fn tail_lines(log: &str, n: usize) -> String {
    let mut tail: Vec<&str> = log.lines().rev().take(n).collect();
    tail.reverse();
    tail.join("\n")
}

/// True when rustup's proxy failed because `rust-analyzer` is missing from the active toolchain
/// (Windows writes `'rust-analyzer.exe'`, Linux writes `'rust-analyzer'`).
fn is_rustup_missing_ra(stderr: &str) -> bool {
    stderr.contains("Unknown binary 'rust-analyzer")
        || (stderr.contains("rust-analyzer")
            && (stderr.contains("not installed for the toolchain")
                || stderr.contains("is not applicable")))
}

fn parse_toolchain_list(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| !name.is_empty())
        .map(String::from)
        .collect()
}

fn has_ra_component(out: &str) -> bool {
    out.lines()
        .map(str::trim)
        .any(|line| line == "rust-analyzer" || line.starts_with("rust-analyzer-"))
}

fn is_pinned_toolchain(tc: &str) -> bool {
    tc == PINNED_TOOLCHAIN
        || tc
            .strip_prefix(PINNED_TOOLCHAIN)
            .is_some_and(|rest| rest.starts_with('-'))
}

/// Orders fallback commands: the pinned toolchain (`1.99.1`) first when installed with
/// rust-analyzer, then the other installed toolchains that have the rust-analyzer component.
fn order_fallback_toolchains(
    toolchains: &[String],
    mut has_ra: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut pinned_added = false;
    for tc in toolchains {
        if is_pinned_toolchain(tc) && !pinned_added && has_ra(tc) {
            out.push(format!("rustup run {PINNED_TOOLCHAIN} rust-analyzer"));
            pinned_added = true;
        }
    }
    for tc in toolchains {
        if is_pinned_toolchain(tc) {
            continue;
        }
        if has_ra(tc) {
            out.push(format!("rustup run {tc} rust-analyzer"));
        }
    }
    out
}

fn fallback_candidates() -> Vec<String> {
    let Ok(out) = std::process::Command::new("rustup")
        .args(["toolchain", "list"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let toolchains = parse_toolchain_list(&String::from_utf8_lossy(&out.stdout));
    order_fallback_toolchains(&toolchains, |tc| {
        std::process::Command::new("rustup")
            .args(["component", "list", "--toolchain", tc, "--installed"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && has_ra_component(&String::from_utf8_lossy(&o.stdout))
            })
    })
}

enum RaAttempt {
    Ok(Vec<u8>),
    MissingBinary(String),
    Failed(anyhow::Error),
}

/// Runs one `ra` command (`rust-analyzer` or `rustup run <toolchain> rust-analyzer`).
fn run_rust_analyzer_once(
    dir: &Path,
    ra: &str,
    target_dir: Option<&Path>,
    features: &Features,
) -> RaAttempt {
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let tmp = std::env::temp_dir();
    let out_file = tmp.join(format!("repo-atlas-{}-{run}.scip", std::process::id()));
    let config_file = tmp.join(format!("repo-atlas-{}-{run}.json", std::process::id()));
    let mut words = ra.split_whitespace();
    let Some(program) = words.next() else {
        return RaAttempt::Failed(anyhow::anyhow!("--rust-analyzer가 비어 있음"));
    };
    let mut command = std::process::Command::new(program);
    if let Some(t) = target_dir {
        command.env("CARGO_TARGET_DIR", t);
    }
    command
        .args(words)
        .args(["scip", "."])
        .arg("--output")
        .arg(&out_file);
    if !features.is_default() {
        if let Err(e) = std::fs::write(&config_file, features.ra_config().to_string())
            .with_context(|| format!("{} 쓰기 실패", config_file.display()))
        {
            return RaAttempt::Failed(e);
        }
        command.arg("--config-path").arg(&config_file);
    }
    let status = command
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .output();
    if !features.is_default() {
        let _ = std::fs::remove_file(&config_file);
    }
    let status = match status {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return RaAttempt::MissingBinary(format!("{ra} 실행 실패: {e}"));
        }
        Err(e) => {
            return RaAttempt::Failed(
                anyhow::Error::from(e).context(format!("{ra} 실행 실패. {RA_HINT}")),
            );
        }
    };
    if !status.status.success() {
        // rust-analyzer logs a lot; the end says what went wrong
        let log = String::from_utf8_lossy(&status.stderr);
        if is_rustup_missing_ra(&log) {
            return RaAttempt::MissingBinary(log.into_owned());
        }
        return RaAttempt::Failed(anyhow::anyhow!(
            "{ra} scip 실패 ({}). {RA_HINT}\n{}",
            status.status,
            tail_lines(&log, 20)
        ));
    }
    let bytes = match std::fs::read(&out_file)
        .with_context(|| format!("{} 읽기 실패", out_file.display()))
    {
        Ok(b) => b,
        Err(e) => return RaAttempt::Failed(e),
    };
    let _ = std::fs::remove_file(&out_file);
    if !features.is_default()
        && let Some(warning) = metadata_fallback(&String::from_utf8_lossy(&status.stderr))
    {
        return RaAttempt::Failed(anyhow::anyhow!(
            "{ra} scip이 {}로 cargo metadata를 읽지 못하고 의존성 없이 색인함. feature 이름과 의존성을 확인할 것\n{warning}",
            features.args()
        ));
    }
    RaAttempt::Ok(bytes)
}

/// `explicit_ra` is `--rust-analyzer` when given; only that command runs. When omitted, tries
/// `rust-analyzer` and, on a rustup missing-binary error, falls back to `1.99.1` and then any
/// installed toolchain with the `rust-analyzer` component. Returns `(scip_bytes, used_command)`.
fn index_with_rust_analyzer(
    dir: &Path,
    explicit_ra: Option<&str>,
    target_dir: Option<&Path>,
    features: &Features,
) -> anyhow::Result<(Vec<u8>, String)> {
    if let Some(ra) = explicit_ra {
        return match run_rust_analyzer_once(dir, ra, target_dir, features) {
            RaAttempt::Ok(bytes) => Ok((bytes, ra.to_string())),
            RaAttempt::MissingBinary(log) => {
                bail!("{ra} scip 실패. {RA_HINT}\n{}", tail_lines(&log, 20))
            }
            RaAttempt::Failed(e) => Err(e),
        };
    }
    match run_rust_analyzer_once(dir, DEFAULT_RA, target_dir, features) {
        RaAttempt::Ok(bytes) => Ok((bytes, DEFAULT_RA.to_string())),
        RaAttempt::Failed(e) => Err(e),
        RaAttempt::MissingBinary(first_log) => {
            for cand in fallback_candidates() {
                match run_rust_analyzer_once(dir, &cand, target_dir, features) {
                    RaAttempt::Ok(bytes) => return Ok((bytes, cand)),
                    RaAttempt::Failed(e) => return Err(e),
                    RaAttempt::MissingBinary(_) => continue,
                }
            }
            bail!(
                "rust-analyzer를 찾지 못함(기본 툴체인과 설치된 다른 툴체인 모두에 없음). rustup component add rust-analyzer 로 설치하거나 --rust-analyzer \"rustup run <툴체인> rust-analyzer\" 로 지정할 것\n{}",
                tail_lines(&first_log, 20)
            )
        }
    }
}

/// `ra --version` in `dir`: the version, `Ok(None)` when the command is not there (rustup's
/// missing-binary error, or no such program), `Err` on any other failure.
fn ra_version(dir: &Path, ra: &str) -> Result<Option<String>, ()> {
    let mut words = ra.split_whitespace();
    let program = words.next().ok_or(())?;
    match std::process::Command::new(program)
        .args(words)
        .arg("--version")
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => Ok(Some(String::from_utf8_lossy(&o.stdout).into_owned())),
        Ok(o) if is_rustup_missing_ra(&String::from_utf8_lossy(&o.stderr)) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(()),
    }
}

/// The command [`index_with_rust_analyzer`] would index `dir` with, found with `--version`
/// instead of indexing, and its version. None when that cannot be told without indexing.
pub(crate) fn resolve_ra(dir: &Path, explicit_ra: Option<&str>) -> Option<(String, String)> {
    if let Some(ra) = explicit_ra {
        return ra_version(dir, ra).ok()?.map(|v| (ra.to_string(), v));
    }
    if let Some(v) = ra_version(dir, DEFAULT_RA).ok()? {
        return Some((DEFAULT_RA.to_string(), v));
    }
    for cand in fallback_candidates() {
        if let Some(v) = ra_version(dir, &cand).ok()? {
            return Some((cand, v));
        }
    }
    None
}

/// Output of indexing with rust-analyzer (or hitting the SCIP cache).
struct IndexedScip {
    bytes: Vec<u8>,
    ra: String,
    version: Option<String>,
    cache_hit: bool,
}

fn is_standard_ra_cmd(ra: &str) -> bool {
    let words: Vec<&str> = ra.split_whitespace().collect();
    matches!(
        words[..],
        ["rust-analyzer"] | ["rustup", "run", _, "rust-analyzer"]
    )
}

fn parse_rustc_host(vv: &str) -> Option<String> {
    vv.lines()
        .find_map(|l| l.strip_prefix("host:").map(|r| r.trim().to_string()))
        .filter(|s| !s.is_empty())
}

fn cargo_config_target(dir: &Path) -> CargoConfigTarget {
    let Some(paths) = crate::scip_cache::cargo_config_paths(dir) else {
        return CargoConfigTarget::Unset;
    };
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_cargo_config_target(&text) {
            Some(CargoConfigTarget::Unset) | None => continue,
            Some(found) => return found,
        }
    }
    CargoConfigTarget::Unset
}

fn rustflags_args() -> Vec<String> {
    if let Ok(encoded) = std::env::var("CARGO_ENCODED_RUSTFLAGS")
        && !encoded.is_empty()
    {
        return encoded.split('\x1f').map(String::from).collect();
    }
    if let Ok(raw) = std::env::var("RUSTFLAGS")
        && !raw.is_empty()
    {
        return raw.split_whitespace().map(String::from).collect();
    }
    Vec::new()
}

fn probe_build_env(
    dir: &Path,
    o: &Options,
    config: &Config,
    indexed: Option<&IndexedScip>,
) -> BuildEnv {
    let requested_source = if o.features.is_some() {
        RequestSource::Cli
    } else if !Features::of(config).is_default() {
        RequestSource::AtlasToml
    } else {
        RequestSource::Default
    };
    let Some(idx) = indexed else {
        return BuildEnv {
            index_source: IndexSource::ExternalScip,
            requested_source,
            ..BuildEnv::default()
        };
    };

    let ra_ver = idx.version.clone().or_else(|| {
        is_standard_ra_cmd(&idx.ra)
            .then(|| {
                ra_version(dir, &idx.ra)
                    .ok()
                    .flatten()
                    .map(|v| v.trim().to_string())
            })
            .flatten()
    });

    let host_triple = crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["-vV"])
        .and_then(|vv| parse_rustc_host(&vv));
    let env_target = std::env::var("CARGO_BUILD_TARGET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let (target_triple, target_source, target_multi) = if let Some(t) = env_target {
        (Some(t), Some("env:CARGO_BUILD_TARGET".to_string()), None)
    } else {
        match cargo_config_target(dir) {
            CargoConfigTarget::Single(t) => (Some(t), Some(".cargo/config.toml".to_string()), None),
            CargoConfigTarget::Multiple(ts) => (None, None, Some(ts)),
            CargoConfigTarget::Unset => match host_triple.clone() {
                Some(h) => (Some(h), Some("rustc -vV".to_string()), None),
                None => (None, None, None),
            },
        }
    };

    let cfg_out = if target_multi.is_some() {
        None
    } else {
        match (&target_triple, &host_triple) {
            (Some(t), Some(h)) if t != h => {
                crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["--print=cfg", "--target", t])
            }
            (Some(t), None) => {
                crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["--print=cfg", "--target", t])
            }
            _ => crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["--print=cfg"]),
        }
    };
    let (target_cfg, cfg_source) = match cfg_out {
        Some(out) => {
            let mut tc = TargetCfg::from_rustc_print_cfg(&out);
            let before = tc.clone();
            tc.apply_rustflags(rustflags_args());
            let src = if tc != before {
                "rustc --print=cfg + RUSTFLAGS"
            } else {
                "rustc --print=cfg"
            };
            (Some(tc), Some(src.to_string()))
        }
        None => (None, None),
    };

    BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        requested_source,
        rust_analyzer_command: Some(idx.ra.clone()),
        rust_analyzer_version: ra_ver,
        scip_cache_hit: Some(idx.cache_hit),
        target_triple,
        target_source,
        target_multi,
        target_cfg,
        cfg_source,
    }
}

/// [`index_with_rust_analyzer`] through the SCIP cache ([`crate::scip_cache`]) when it can be
/// used for the checkout at `dir` (the workspace of `members`): the same SCIP and command, and on
/// a miss the same run of rust-analyzer and the same errors.
fn index_cached(
    dir: &Path,
    explicit_ra: Option<&str>,
    target_dir: Option<&Path>,
    features: &Features,
    members: &[&str],
    resolved: Option<&(String, String)>,
) -> anyhow::Result<IndexedScip> {
    let cached = crate::scip_cache::Cache::from_env().and_then(|cache| {
        let source = crate::scip_cache::Source::read(dir, members)?;
        let (ra, version) = resolved.cloned().or_else(|| resolve_ra(dir, explicit_ra))?;
        let settings = if features.is_default() {
            String::new()
        } else {
            features.ra_config().to_string()
        };
        let key = source.key(&ra, &version, &settings)?;
        Some((cache, ra, version.trim().to_string(), key))
    });
    let Some((cache, ra, version, key)) = cached else {
        let (bytes, ra) = index_with_rust_analyzer(dir, explicit_ra, target_dir, features)?;
        return Ok(IndexedScip {
            bytes,
            ra,
            version: None,
            cache_hit: false,
        });
    };
    if let Some(bytes) = cache.get(&key) {
        return Ok(IndexedScip {
            bytes,
            ra,
            version: Some(version),
            cache_hit: true,
        });
    }
    match run_rust_analyzer_once(dir, &ra, target_dir, features) {
        RaAttempt::Ok(bytes) => {
            cache.put(&key, &bytes);
            Ok(IndexedScip {
                bytes,
                ra,
                version: Some(version),
                cache_hit: false,
            })
        }
        RaAttempt::Failed(e) => Err(e),
        RaAttempt::MissingBinary(_) => {
            let (bytes, ra) = index_with_rust_analyzer(dir, explicit_ra, target_dir, features)?;
            Ok(IndexedScip {
                bytes,
                ra,
                version: None,
                cache_hit: false,
            })
        }
    }
}

fn load_config(o: &Options) -> anyhow::Result<Config> {
    let path = match &o.config {
        Some(p) => p.clone(),
        None => {
            let p = o.dir.join("atlas.toml");
            if !p.exists() {
                return Ok(Config::default());
            }
            p
        }
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    Ok(Config::from_toml(&text)?)
}

fn repo_name(o: &Options) -> anyhow::Result<String> {
    Ok(match &o.name {
        Some(n) => n.clone(),
        None => std::path::absolute(&o.dir)?
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into()),
    })
}

// Cargo resolves hierarchical config, includes, and target-specific tables for us.
fn cargo_settings(dir: &Path, ra: &str) -> Option<serde_json::Value> {
    let (cargo, prefix) = crate::mir::cargo_for_ra(ra)?;
    let output = std::process::Command::new(cargo)
        .args(prefix)
        .args(["-Zunstable-options", "config", "get", "--format=json"])
        .env("RUSTC_BOOTSTRAP", "1")
        .current_dir(dir)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| serde_json::from_slice(&output.stdout).ok())
        .flatten()
}

fn compatible_flags(settings: &serde_json::Value) -> bool {
    let conflicts = |flags: &str| {
        let words = flags.split(|c: char| c.is_whitespace() || c == '\x1f');
        if words.clone().any(|word| word.starts_with('@')) {
            return true;
        }
        let flags = words
            .collect::<String>()
            .replace("--codegen=", "-C")
            .replace("--codegen", "-C")
            .replace('_', "-");
        [
            "-Zmir",
            "-Zdump-mir",
            "-Zunpretty",
            "-Ztrim-diagnostic-paths",
            "-Copt-level",
            "--emit",
        ]
        .iter()
        .any(|option| flags.contains(option))
    };
    let custom = |flags: &serde_json::Value| match flags {
        serde_json::Value::String(s) => conflicts(s),
        serde_json::Value::Array(a) => conflicts(
            &a.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => false,
    };
    !custom(&settings["build"]["rustflags"])
        && !settings["target"]
            .as_object()
            .is_some_and(|targets| targets.values().any(|v| custom(&v["rustflags"])))
        && !std::env::vars_os().any(|(k, v)| {
            k.to_str().is_some_and(|k| {
                k == "RUSTFLAGS"
                    || k == "CARGO_ENCODED_RUSTFLAGS"
                    || k == "CARGO_BUILD_RUSTFLAGS"
                    || k.starts_with("CARGO_TARGET_") && k.ends_with("_RUSTFLAGS")
            }) && conflicts(&v.to_string_lossy())
        })
}

fn single_job_requested() -> bool {
    use clap::Parser;
    matches!(crate::Cli::try_parse(), Ok(crate::Cli { command: crate::Command::Build(args) }) if args.jobs == Some(1))
}

fn overlap_budget(jobs: Option<i64>, cpus: usize) -> bool {
    cpus > 1
        && match jobs {
            Some(n) if n < 0 => (cpus as i64).saturating_add(n) > 1,
            Some(n) => n > 1,
            None => true,
        }
}

fn same_compiler(probe: &BuildEnv, actual: &BuildEnv) -> bool {
    probe.rust_analyzer_command == actual.rust_analyzer_command
        && probe.rust_analyzer_version == actual.rust_analyzer_version
        && probe.target_cfg == actual.target_cfg
        && probe.target_triple == actual.target_triple
        && probe.target_multi == actual.target_multi
        && probe.index_source == actual.index_source
}

fn finish_compiler<T>(
    speculative: Option<(BuildEnv, T)>,
    actual: &BuildEnv,
    collect: impl FnOnce() -> T,
) -> T {
    speculative
        .filter(|(probe, _)| same_compiler(probe, actual))
        .map(|(_, output)| output)
        .unwrap_or_else(collect)
}

/// One snapshot of the checkout at `dir`.
#[allow(clippy::too_many_arguments)]
fn snapshot(
    dir: &Path,
    scip: Option<Vec<u8>>,
    o: &Options,
    ra_override: Option<&str>,
    config: &Config,
    commit: BaseCommit,
    times: &mut Vec<(&'static str, f64)>,
    target_dir: Option<&Path>,
    allow_overlap: bool,
) -> anyhow::Result<(Atlas, BuildReport, Option<String>)> {
    let t = Instant::now();
    let workspace =
        Workspace::load(dir).with_context(|| format!("{} 의 cargo workspace", dir.display()))?;
    let features = Features::of(config);
    check_features(dir, &features)?;
    let explicit_ra = ra_override.or(o.rust_analyzer.as_deref());
    let compiler = crate::mir::Compiler {
        dir,
        workspace: &workspace,
        config,
        features: &features,
        target_dir,
    };
    let (bytes, build_env, collected) = if let Some(bytes) = scip {
        let env = probe_build_env(dir, o, config, None);
        let collected = compiler.collect(&env, None, false, o.no_ir);
        (bytes, env, collected)
    } else {
        let members: Vec<_> = workspace.packages.iter().map(|p| p.name.as_str()).collect();
        let resolved = explicit_ra
            .is_none_or(is_standard_ra_cmd)
            .then(|| resolve_ra(dir, explicit_ra))
            .flatten()
            .filter(|(ra, ver)| is_standard_ra_cmd(ra) && ver.starts_with("rust-analyzer "));
        let settings = resolved
            .as_ref()
            .and_then(|(ra, _)| cargo_settings(dir, ra));
        let default_flags = settings.as_ref().is_some_and(compatible_flags);
        let jobs = std::env::var("CARGO_BUILD_JOBS")
            .ok()
            .and_then(|v| v.parse().ok())
            .or_else(|| settings.as_ref()?.pointer("/build/jobs")?.as_i64());
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let candidate = resolved
            .as_ref()
            .filter(|_| allow_overlap && settings.is_some() && overlap_budget(jobs, cpus));
        std::thread::scope(|scope| -> anyhow::Result<_> {
            let worker = candidate.map(|(ra, ver)| {
                scope.spawn(|| {
                    let probe = probe_build_env(
                        dir,
                        o,
                        config,
                        Some(&IndexedScip {
                            bytes: vec![],
                            ra: ra.clone(),
                            version: Some(ver.trim().into()),
                            cache_hit: false,
                        }),
                    );
                    let output = compiler.collect(&probe, Some(ra), default_flags, o.no_ir);
                    (probe, output)
                })
            });
            let indexed = index_cached(
                dir,
                explicit_ra,
                target_dir,
                &features,
                &members,
                resolved.as_ref(),
            )?;
            times.push(("색인", t.elapsed().as_secs_f64()));
            let speculative = worker.map(|w| w.join().expect("compiler collector"));
            let env = probe_build_env(dir, o, config, Some(&indexed));
            let collected = finish_compiler(speculative, &env, || {
                let flags =
                    default_flags && resolved.as_ref().is_some_and(|(ra, _)| ra == &indexed.ra);
                compiler.collect(&env, Some(&indexed.ra), flags, o.no_ir)
            });
            Ok((indexed.bytes, env, collected))
        })?
    };
    let used_ra = build_env.rust_analyzer_command.clone();
    let (mir_units, mir_report) = collected.mir;
    let mono_ir = collected.ir;
    times.extend(collected.times);
    let t = Instant::now();
    let index = Index::from_bytes(&bytes)?;
    drop(bytes);
    let source = atlas_extract::source_input::SourceReader::new(dir);
    let read = |rel: &str| source.read(rel);
    let input = Input {
        index: &index,
        workspace: &workspace,
        read: &read,
        repo: Repo {
            name: repo_name(o)?,
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit,
        config,
    };
    let (mut atlas, mut report) =
        atlas_extract::try_extract_with_compiler(&input, &build_env, &mir_units, mono_ir.as_ref())?;
    crate::merge::build_and_merge_ts(&mut atlas, dir, &config.exclude)?;
    report.implicit_drop_mir = Some(mir_report);
    report.source_input = Some(source.finish());
    times.push(("추출", t.elapsed().as_secs_f64()));
    eprintln!(
        "{}",
        report
            .timings
            .iter()
            .map(|p| format!("{} {:.1}ms", p.phase, p.wall_ms))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok((atlas, report, used_ra))
}

/// Candidate worktree folder names (`stable`, `fallback`) for Rust history job `job`. `stable` is
/// the same each run (from the repository's path and the job), so the build scripts and proc macros
/// cargo builds there for rust-analyzer are found again in the shared target folder next time. When
/// another run holds `stable`, `fallback` scopes the path to this process instead.
fn worktree_names(repo: &Path, job: usize) -> std::io::Result<(String, String)> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::path::absolute(repo)?.hash(&mut h);
    let stable = format!("repo-atlas-wt-{:016x}-{job}", h.finish());
    let mine = format!("repo-atlas-wt-{}-{job}", std::process::id());
    Ok((stable, mine))
}

/// The target folder of the checkout at `dir` (`cargo metadata`), for the history worktrees: the
/// dependencies' build scripts and proc macros are then built once, not once per worktree. `None`
/// when `CARGO_TARGET_DIR` is set (cargo already uses one folder) or cargo does not say.
fn shared_target_dir(dir: &Path) -> Option<PathBuf> {
    if std::env::var_os("CARGO_TARGET_DIR").is_some() {
        return None;
    }
    let out = std::process::Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(dir)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v.get("target_directory")?.as_str().map(PathBuf::from)
}

/// One extracted commit; `files` is what changed since the commit before it, none for the base.
struct Extracted {
    commit: BaseCommit,
    files: Option<Vec<FileChange>>,
    atlas: Atlas,
}

/// What one history job extracted: the snapshots of its commits in order, the last one's report,
/// the rust-analyzer command used, and the step times.
type Chunk = (
    Vec<(BaseCommit, Atlas)>,
    BuildReport,
    Option<String>,
    Vec<(&'static str, f64)>,
);

/// Extracts `shas` (numbers `first`.. of `total`) one after another in worktree `job`.
fn walk_chunk(
    o: &Options,
    config: &Config,
    job: usize,
    shas: &[String],
    (first, total): (usize, usize),
    target_dir: Option<&Path>,
) -> anyhow::Result<Chunk> {
    let start = shas.first().context("색인할 커밋이 없음")?;
    // a workspace in a subfolder of its repository (a monorepo): the worktree holds the whole
    // repository and the workspace is at the same place in it
    let prefix = git(&o.dir, &["rev-parse", "--show-prefix"])?;
    let (stable, mine) = worktree_names(&o.dir, job)?;
    let wt = atlas_extract::git::Worktree::add(&o.dir, &stable, &mine, start)?;
    let dir = match prefix.trim() {
        "" => wt.path().to_path_buf(),
        p => wt.path().join(p),
    };
    let mut out = Vec::with_capacity(shas.len());
    let mut report = BuildReport::default();
    let mut used_ra: Option<String> = None;
    let mut times = Vec::new();
    for (i, sha) in shas.iter().enumerate() {
        let t = Instant::now();
        if i > 0 {
            git(wt.path(), &["checkout", "--quiet", "--detach", sha])?;
        }
        let commit = atlas_extract::git::commit(&o.dir, sha)?;
        let (atlas, r, ra) = snapshot(
            &dir,
            None,
            o,
            used_ra.as_deref(),
            config,
            commit.clone(),
            &mut times,
            target_dir,
            shas.len() == total && !single_job_requested(),
        )
        .with_context(|| format!("커밋 {sha}"))?;
        if ra.is_some() {
            used_ra = ra;
        }
        eprintln!(
            "[{}/{total}] {} {:.1}초  {}",
            first + i + 1,
            commit.sha,
            t.elapsed().as_secs_f64(),
            commit.title.as_deref().unwrap_or("")
        );
        report = r;
        out.push((commit, atlas));
    }
    Ok((out, report, used_ra, times))
}

/// Checks out each of `shas` in a temporary worktree and extracts it. `prev` is the commit before
/// the first one; without it the first is the base snapshot and has no changed files. With
/// `o.jobs` above 1 the commits are split into that many runs of consecutive commits, each in its
/// own worktree and thread; every snapshot is extracted on its own, so the result is the same.
fn walk(
    o: &Options,
    config: &Config,
    prev: Option<&str>,
    shas: &[String],
    times: &mut Vec<(&'static str, f64)>,
) -> anyhow::Result<(Vec<Extracted>, BuildReport, Option<String>)> {
    if shas.is_empty() {
        bail!("색인할 커밋이 없음");
    }
    let total = shas.len();
    let target = shared_target_dir(&o.dir);
    // as even as can be: 5 commits in 3 jobs are 2, 2, 1
    let jobs = o.jobs.clamp(1, total);
    let mut ranges = Vec::with_capacity(jobs);
    let mut at = 0;
    for job in 0..jobs {
        let n = total / jobs + usize::from(job < total % jobs);
        ranges.push(at..at + n);
        at += n;
    }
    let chunks: Vec<anyhow::Result<Chunk>> = std::thread::scope(|s| {
        let running: Vec<_> = ranges
            .into_iter()
            .enumerate()
            .map(|(job, r)| {
                let target = target.as_deref();
                let first = r.start;
                let list = &shas[r];
                s.spawn(move || walk_chunk(o, config, job, list, (first, total), target))
            })
            .collect();
        running
            .into_iter()
            .map(|h| h.join().expect("history job"))
            .collect()
    });
    let mut out = Vec::with_capacity(total);
    let mut report = BuildReport::default();
    let mut used_ra = None;
    for chunk in chunks {
        let (list, r, ra, t) = chunk?;
        times.extend(t);
        report = r;
        if ra.is_some() {
            used_ra = ra;
        }
        for (commit, atlas) in list {
            let i = out.len();
            let before = if i > 0 {
                Some(shas[i - 1].as_str())
            } else {
                prev
            };
            // --relative: only the workspace's files, by paths from its folder (the same as
            // without it when the workspace is the repository's root)
            let files = match before {
                Some(p) => Some(history::numstat(&git(
                    &o.dir,
                    &[
                        "diff",
                        "--numstat",
                        "--no-renames",
                        "--relative",
                        p,
                        &shas[i],
                    ],
                )?)),
                None => None,
            };
            out.push(Extracted {
                commit,
                files,
                atlas,
            });
        }
    }
    Ok((out, report, used_ra))
}

fn steps(list: impl IntoIterator<Item = Extracted>) -> Vec<Step> {
    list.into_iter()
        .map(|e| Step {
            commit: e.commit,
            files: e.files.unwrap_or_default(),
            atlas: e.atlas,
        })
        .collect()
}

/// Per-step times summed.
fn summed(times: Vec<(&'static str, f64)>) -> Vec<(&'static str, f64)> {
    let mut out: Vec<(&'static str, f64)> = Vec::new();
    for (k, v) in times {
        match out.iter_mut().find(|(n, _)| *n == k) {
            Some((_, s)) => *s += v,
            None => out.push((k, v)),
        }
    }
    out
}

pub fn run(o: &Options) -> anyhow::Result<Outcome> {
    let mut config = load_config(o)?;
    // the command line's feature options replace atlas.toml's as a whole
    if let Some(f) = &o.features {
        config.index = Some(f.to_config());
    }
    let features = Features::of(&config);
    if features.all && (features.no_default || !features.list.is_empty()) {
        bail!(
            "--all-features는 --features, --no-default-features와 함께 쓸 수 없음 (atlas.toml의 [index]도 같음)"
        );
    }
    if let Some(path) = &o.append {
        if o.commits.is_some() || o.last.is_some() || o.scip.is_some() {
            bail!("--append는 --commits, --last, --scip과 함께 쓸 수 없음");
        }
        return append(o, &config, path);
    }
    if o.to.is_some() {
        bail!("--to는 --append와 함께만 씀");
    }
    let range = match (&o.commits, o.last) {
        (Some(_), Some(_)) => bail!("--commits와 --last는 함께 쓸 수 없음"),
        (Some(r), None) => Some(r.clone()),
        (None, Some(n)) => Some(format!("HEAD~{n}..HEAD")),
        (None, None) => None,
    };
    let mut times = Vec::new();
    let Some(range) = range else {
        let scip = match &o.scip {
            Some(p) => {
                Some(std::fs::read(p).with_context(|| format!("{} 읽기 실패", p.display()))?)
            }
            None => None,
        };
        let commit = crate::head_commit(&o.dir);
        let (mut atlas, report, rust_analyzer) = snapshot(
            &o.dir,
            scip,
            o,
            None,
            &config,
            commit,
            &mut times,
            None,
            !single_job_requested(),
        )?;
        atlas.index = features.settings();
        return Ok(Outcome::Built(Box::new(Built {
            atlas,
            report,
            rust_analyzer,
            snapshots: 1,
            commits_total: None,
            times,
        })));
    };
    if o.scip.is_some() {
        bail!("--scip은 스냅샷 하나에만 쓸 수 있음. 히스토리는 커밋마다 다시 색인함");
    }
    let Some((from, to)) = range.split_once("..") else {
        bail!("--commits는 A..B 형식")
    };
    let base = rev_parse(&o.dir, from)?;
    let list = first_parent(&o.dir, &base, to)?;
    let mut shas = vec![base];
    shas.extend(list);
    let (mut list, report, rust_analyzer) = walk(o, &config, None, &shas, &mut times)?;
    let rest = list.split_off(1);
    let first = list.pop().expect("base snapshot");
    let mut atlas = history::assemble(first.atlas, steps(rest));
    atlas.index = features.settings();
    Ok(Outcome::Built(Box::new(Built {
        atlas,
        report,
        rust_analyzer,
        snapshots: shas.len(),
        commits_total: None,
        times: summed(times),
    })))
}

/// The working tree at `dir` as one snapshot for `repo-atlas update`, indexed with the cargo
/// feature options `base` was built with.
pub(crate) fn rust_snapshot_for_update(
    dir: &Path,
    base: &Atlas,
    config: Option<&Path>,
    no_ir: bool,
) -> anyhow::Result<Atlas> {
    let outcome = run(&Options {
        dir: dir.into(),
        scip: None,
        name: Some(base.repo.name.clone()),
        rust_analyzer: None,
        config: config.map(Into::into),
        commits: None,
        last: None,
        append: None,
        to: None,
        jobs: 1,
        features: Some(Features::from_settings(base.index.as_ref())),
        no_ir,
    })?;
    match outcome {
        Outcome::Built(b) => Ok(b.atlas),
        Outcome::UpToDate { .. } => unreachable!("only --append is up to date"),
    }
}

/// `--append`: the existing data plus the first-parent commits after its last commit, up to
/// `--to` (HEAD). The same data as building the whole range with `--commits`.
fn append(o: &Options, config: &Config, path: &Path) -> anyhow::Result<Outcome> {
    let mut times = Vec::new();
    let t = Instant::now();
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .with_context(|| format!("{} JSON 형식 오류", path.display()))?;
    drop(text);
    // the git checks come first: a CI run with nothing new does not wait for the whole check
    let data = <Atlas as serde::Deserialize>::deserialize(&value).with_context(|| {
        format!(
            "{}: 기존 데이터 읽기 실패. repo-atlas validate로 확인하세요",
            path.display()
        )
    })?;
    // every snapshot of one data is indexed the same way
    let stored = Features::from_settings(data.index.as_ref());
    let now = Features::of(config);
    if stored != now {
        bail!(
            "{}: 기존 데이터는 {}로 색인했고 이번 설정은 {}. 같은 feature 옵션(또는 atlas.toml의 [index])으로 이어 붙이거나 --commits로 처음부터 다시 만들 것",
            path.display(),
            stored.args(),
            now.args()
        );
    }
    let Some(last) = data.commits().last().map(|c| c.sha.clone()) else {
        bail!(
            "{}에 커밋 히스토리가 없어 이어 붙일 곳을 모름. 처음 한 번은 --commits A..B 또는 --last N으로 만들 것",
            path.display()
        );
    };
    let end_rev = o.to.as_deref().unwrap_or("HEAD");
    let last_full = rev_parse(&o.dir, &last)
        .with_context(|| format!("기존 데이터의 마지막 커밋 {last}을 저장소에서 찾지 못함"))?;
    let end = rev_parse(&o.dir, end_rev)?;
    if last_full == end {
        return Ok(Outcome::UpToDate { last });
    }
    if !is_ancestor(&o.dir, &last_full, &end)? {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}({})의 조상이 아님. 히스토리를 다시 썼거나(rebase, force push) 다른 브랜치임. --commits로 처음부터 다시 만들 것",
            &end[..last.len().min(end.len())]
        );
    }
    let list = first_parent(&o.dir, &last_full, &end)?;
    // an ancestor reached only through a merged branch: the first-parent line skips it
    let joined = match list.first() {
        Some(first) => git(&o.dir, &["rev-parse", &format!("{first}^1")])?.trim() == last_full,
        None => false,
    };
    if !joined {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}의 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). --commits로 처음부터 다시 만들 것"
        );
    }
    let checked = atlas_model::validate(&value);
    if !checked.ok() {
        let codes: Vec<String> = checked
            .errors
            .iter()
            .take(3)
            .map(|e| e.code.to_string())
            .collect();
        bail!(
            "{}: 기존 데이터 검사 오류 {}건 ({}). repo-atlas validate로 확인하세요",
            path.display(),
            checked.errors.len(),
            codes.join(", ")
        );
    }
    drop(value);
    let prev = history::last_snapshot(&data);
    times.push(("기존 데이터 읽기", t.elapsed().as_secs_f64()));
    let (atlas, added, report, rust_analyzer) = if history::needs_legacy_test_upgrade(&data) {
        let mut shas = Vec::with_capacity(list.len() + 1);
        shas.push(last_full.clone());
        shas.extend(list);
        let (mut extracted, report, rust_analyzer) = walk(o, config, None, &shas, &mut times)?;
        let rest = extracted.split_off(1);
        let tip = extracted.pop().expect("legacy tip snapshot");
        let added = rest.len();
        let atlas =
            history::extend_with_tip_tests(data, prev, tip.atlas.tests.as_deref(), steps(rest));
        (atlas, added, report, rust_analyzer)
    } else {
        let (list, report, rust_analyzer) = walk(o, config, Some(&last_full), &list, &mut times)?;
        let added = list.len();
        let atlas = history::extend(data, prev, steps(list));
        (atlas, added, report, rust_analyzer)
    };
    Ok(Outcome::Built(Box::new(Built {
        commits_total: Some(atlas.commits().len()),
        atlas,
        report,
        rust_analyzer,
        snapshots: added,
        times: summed(times),
    })))
}

/// The report as lines for people.
pub fn text(b: &Built) -> String {
    let r = &b.report;
    let edges: Vec<String> = r.edges.iter().map(|(k, v)| format!("{k} {v}")).collect();
    let mut s = format!(
        "파일 {}, 함수 {}, 엣지 {} (추론 {}), 커맨드 {}, 테스트 {} (진입 함수 없음 {})\n",
        r.files,
        r.functions,
        if edges.is_empty() {
            "0".into()
        } else {
            edges.join(", ")
        },
        r.inferred_edges,
        r.commands,
        r.tests,
        r.tests_without_entry
    );
    s.push_str(&format!(
        "요약 없음 {}, 공통 유틸 {} (호출 지점 {} 이상), 본문 없는 trait 선언 {}, 읽지 못한 정의 {}\n",
        r.summary_missing,
        r.hubs.len(),
        r.hub_threshold,
        r.trait_declarations,
        r.unreadable.len()
    ));
    s.push_str(&format!(
        "커맨드 도달 {}/{} ({:.1}%), 커맨드 미도달 {} (라이브러리 {}, 라이브러리 경유 {}, 나머지 {})\n",
        r.reached,
        r.functions,
        r.reached_ratio * 100.0,
        r.unreached.total,
        r.unreached.library,
        r.unreached.under_library,
        r.unreached.nowhere,
    ));
    let nb = &r.unreached.nowhere_breakdown;
    if r.unreached.nowhere > 0 || nb.scope == atlas_extract::ReachScope::Unknown {
        match nb.scope {
            atlas_extract::ReachScope::Complete => {
                s.push_str(&format!(
                    "커맨드 미도달 나머지 {}: 테스트만 {}, 예제만 {}, 테스트+예제 {}, 분석한 루트에서 미도달 {}\n",
                    r.unreached.nowhere,
                    nb.test_only.unwrap_or(0),
                    nb.example_only.unwrap_or(0),
                    nb.test_and_example.unwrap_or(0),
                    nb.unreached.unwrap_or(0),
                ));
            }
            atlas_extract::ReachScope::Unknown => {
                s.push_str(&format!(
                    "커맨드 미도달 나머지 {}: 테스트·예제 분석 범위 미상 ({})\n",
                    r.unreached.nowhere,
                    nb.missing_roots.join(", "),
                ));
            }
        }
    }
    if let Some(input) = &r.source_input {
        s.push_str(&format!("{input}\n"));
    }
    if !r.excluded_crates.is_empty() {
        let items: Vec<String> = r
            .excluded_crates
            .iter()
            .map(|c| format!("{} ({})", c.name, c.reason.as_str()))
            .collect();
        s.push_str(&format!(
            "공개 그래프 crate {}/{} (제외 {}: {})\n",
            r.graph_crates,
            r.workspace_crates,
            r.excluded_crates.len(),
            items.join(", "),
        ));
    }
    s.push_str(&format!(
        "색인 문서 {} 중 workspace {}\n",
        r.index_documents, r.matched_documents
    ));
    if let Some(ra) = &b.rust_analyzer {
        s.push_str(&format!("rust-analyzer: {ra}\n"));
    }
    if let Some(mir) = &r.implicit_drop_mir {
        match mir.status {
            atlas_extract::MirCollectionStatus::Complete => {
                s.push_str(&format!(
                    "암시적 Drop MIR: {}/{} 타깃 ({:.1} KB)\n",
                    mir.targets_collected,
                    mir.targets_expected,
                    mir.total_bytes as f64 / 1024.0
                ));
            }
            atlas_extract::MirCollectionStatus::Partial => {
                let failed: Vec<String> = mir
                    .targets_failed
                    .iter()
                    .map(|f| format!("{}:{}:{}", f.package, f.kind, f.target_name))
                    .collect();
                s.push_str(&format!(
                    "암시적 Drop MIR: 일부 실패 {}/{} 타깃 (실패: {})\n",
                    mir.targets_collected,
                    mir.targets_expected,
                    failed.join(", ")
                ));
            }
            atlas_extract::MirCollectionStatus::Failed => {
                s.push_str(&format!(
                    "암시적 Drop MIR: 실패 0/{} 타깃 ({})\n",
                    mir.targets_expected,
                    mir.reason.as_deref().unwrap_or("오류")
                ));
            }
            atlas_extract::MirCollectionStatus::Unavailable => {
                s.push_str(&format!(
                    "암시적 Drop MIR: 미수집 ({})\n",
                    mir.reason.as_deref().unwrap_or("미지원")
                ));
            }
        }
    }
    if b.atlas.index.is_some() {
        s.push_str(&format!(
            "색인한 cargo feature: {}\n",
            Features::from_settings(b.atlas.index.as_ref()).args()
        ));
    }
    if !r.config_missing_roots.is_empty() {
        s.push_str(&format!(
            "atlas.toml 커맨드 중 시작 함수가 없어 뺀 것: {}\n",
            r.config_missing_roots.join(", ")
        ));
    }
    if let Some(total) = b.commits_total {
        s.push_str(&format!(
            "이어 붙인 커밋 {} (데이터의 커밋 {total}). 위 수치는 마지막 스냅샷\n",
            b.snapshots
        ));
    } else if b.snapshots > 1 {
        s.push_str(&format!(
            "스냅샷 {} (기준 커밋 + 커밋 {}). 위 수치는 마지막 스냅샷\n",
            b.snapshots,
            b.snapshots - 1
        ));
    }
    let times: Vec<String> = b
        .times
        .iter()
        .map(|(k, v)| format!("{k} {v:.1}초"))
        .collect();
    s.push_str(&times.join(", "));
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(list: &[&str], all: bool, no_default: bool) -> Features {
        let list: Vec<String> = list.iter().map(|s| s.to_string()).collect();
        Features::new(&list, all, no_default)
    }

    #[test]
    fn speculative_collection_requires_the_final_toolchain_and_cfg() {
        let probe = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            rust_analyzer_command: Some(DEFAULT_RA.into()),
            target_cfg: Some(TargetCfg::from_rustc_print_cfg("unix")),
            ..Default::default()
        };
        let mut actual = probe.clone();
        actual.scip_cache_hit = Some(true);
        assert_eq!(
            finish_compiler(Some((probe.clone(), 1)), &actual, || panic!(
                "unexpected rerun"
            )),
            1
        );
        actual.target_cfg = Some(TargetCfg::from_rustc_print_cfg("windows"));
        assert_eq!(finish_compiler(Some((probe.clone(), 1)), &actual, || 2), 2);
        actual = probe.clone();
        actual.rust_analyzer_command = Some("rustup run another rust-analyzer".into());
        assert_eq!(finish_compiler(Some((probe.clone(), 1)), &actual, || 2), 2);
        assert_eq!(finish_compiler(None, &actual, || 2), 2);
        assert!(!overlap_budget(Some(1), 8));
        assert!(!overlap_budget(None, 1));
        assert!(overlap_budget(Some(2), 8));
        assert!(!compatible_flags(
            &serde_json::json!({"target":{"cfg(unix)":{"rustflags":["-Z", "mir-opt-level=0"]}}})
        ));
    }

    #[test]
    fn features_are_kept_in_one_order() {
        let a = f(&["b,a", "c a", " "], false, false);
        assert_eq!(a.list, ["a", "b", "c"]);
        assert_eq!(a.args(), "--features a,b,c");
        assert!(f(&[""], false, false).is_default());
        assert_eq!(f(&[], false, false).settings(), None);
        let s = f(&["x"], false, true).settings().expect("settings");
        assert_eq!(s.features.as_deref(), Some(&["x".to_string()][..]));
        assert_eq!((s.all_features, s.no_default_features), (None, Some(true)));
        assert_eq!(Features::from_settings(Some(&s)), f(&["x"], false, true));
        assert_eq!(Features::from_settings(None), Features::default());
        assert_eq!(
            f(&["x"], false, true).args(),
            "--no-default-features --features x"
        );
        assert_eq!(
            f(&["a", "p/b"], false, false).ra_config(),
            serde_json::json!({"cargo": {"features": ["a", "p/b"], "noDefaultFeatures": false}})
        );
        assert_eq!(
            f(&[], true, false).ra_config(),
            serde_json::json!({"cargo": {"features": "all", "noDefaultFeatures": false}})
        );
    }

    #[test]
    fn feature_names_are_checked_like_cargo() {
        let m = serde_json::json!({"packages": [
            {"name": "app", "features": {"default": ["fast"], "fast": [], "self-update": []},
             "dependencies": [{"name": "tokio", "rename": null}, {"name": "serde_json", "rename": "json"}]},
            {"name": "dev", "features": {"render": []}, "dependencies": []},
            {"name": "bare", "features": {}, "dependencies": []},
        ]});
        let names =
            |l: &[&str]| unknown_features(&m, &l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(
            names(&[
                "self-update",
                "render",
                "dev/render",
                "tokio/tracing",
                "json/raw"
            ])
            .is_empty()
        );
        let bad = names(&["nope", "dev/fast", "bare/x", "serde_json/raw", "other/x"]);
        assert_eq!(bad.len(), 5, "{bad:?}");
        assert!(bad[0].starts_with("nope: "));
        assert!(bad[1].contains("(있는 것: render)"), "{}", bad[1]);
        assert!(bad[2].contains("(있는 것: 없음)"), "{}", bad[2]);
        assert!(bad[3].contains("의존성도 아님"), "{}", bad[3]);
    }

    #[test]
    fn the_no_deps_fallback_is_found_in_the_log() {
        let log = "rust-analyzer: Loading cargo metadata: started\n2026-11-26T08:19:12Z  WARN `cargo metadata` failed and returning succeeded result with `--no-deps` error=`cargo metadata` exited with an error: error: none of the selected packages contains this feature: nope\nselected packages: a, b\n\n\nStack backtrace:\n   0: x\n";
        let w = metadata_fallback(log).expect("warning");
        assert!(w.starts_with("2026-11-26T08:19:12Z  WARN"), "{w}");
        assert!(w.ends_with("selected packages: a, b"), "{w}");
        assert_eq!(metadata_fallback("Generating SCIP finished\n"), None);
    }

    #[test]
    fn rustup_proxy_error_and_toolchain_ordering() {
        assert!(is_rustup_missing_ra(
            "error: Unknown binary 'rust-analyzer.exe' in official toolchain 'stable-x86_64-pc-windows-msvc'."
        ));
        assert!(is_rustup_missing_ra(
            "error: Unknown binary 'rust-analyzer' in official toolchain 'stable-x86_64-unknown-linux-gnu'."
        ));
        assert!(is_rustup_missing_ra(
            "error: 'rust-analyzer' is not installed for the toolchain 'stable'."
        ));
        assert!(!is_rustup_missing_ra(
            "error: failed to load workspace: cargo metadata exited with error"
        ));

        let list = parse_toolchain_list(
            "stable-x86_64-pc-windows-msvc (default)\n1.98.1-x86_64-pc-windows-msvc\n1.99.1-x86_64-pc-windows-msvc (active)\n",
        );
        assert_eq!(
            list,
            [
                "stable-x86_64-pc-windows-msvc",
                "1.98.1-x86_64-pc-windows-msvc",
                "1.99.1-x86_64-pc-windows-msvc",
            ]
        );
        assert!(has_ra_component(
            "cargo-x86_64-pc-windows-msvc\nrust-analyzer-x86_64-pc-windows-msvc\n"
        ));
        assert!(!has_ra_component("cargo-x86_64-pc-windows-msvc\nrustc\n"));

        let ordered = order_fallback_toolchains(&list, |tc| !tc.starts_with("stable"));
        assert_eq!(
            ordered,
            [
                "rustup run 1.99.1 rust-analyzer",
                "rustup run 1.98.1-x86_64-pc-windows-msvc rust-analyzer",
            ]
        );
        let tc_file = include_str!("../../../rust-toolchain.toml");
        assert!(
            tc_file.contains(&format!("channel = \"{PINNED_TOOLCHAIN}\"")),
            "PINNED_TOOLCHAIN({PINNED_TOOLCHAIN}) must match rust-toolchain.toml"
        );
    }

    #[test]
    fn probes_rustc_host_and_cargo_config_target() {
        let vv = "rustc 1.99.1 (58cf8f9c3 2026-10-13)\nbinary: rustc\nhost: x86_64-pc-windows-msvc\nrelease: 1.99.1\n";
        assert_eq!(
            parse_rustc_host(vv).as_deref(),
            Some("x86_64-pc-windows-msvc")
        );
        let cfg_double = "[net]\ngit-fetch-with-cli = true\n\n[build]\n# comment\ntarget = \"wasm32-unknown-unknown\"\n";
        assert_eq!(
            parse_cargo_config_target(cfg_double),
            Some(CargoConfigTarget::Single("wasm32-unknown-unknown".into()))
        );
        let cfg_single = "[build]\ntarget = 'x86_64-unknown-linux-gnu'\n";
        assert_eq!(
            parse_cargo_config_target(cfg_single),
            Some(CargoConfigTarget::Single("x86_64-unknown-linux-gnu".into()))
        );
        let multi =
            "[build]\ntarget = ['x86_64-unknown-linux-gnu', \"aarch64-unknown-linux-gnu\"]\n";
        assert_eq!(
            parse_cargo_config_target(multi),
            Some(CargoConfigTarget::Multiple(vec![
                "x86_64-unknown-linux-gnu".into(),
                "aarch64-unknown-linux-gnu".into(),
            ]))
        );
        assert!(is_standard_ra_cmd("rust-analyzer"));
        assert!(is_standard_ra_cmd("rustup run 1.99.1 rust-analyzer"));
        assert!(!is_standard_ra_cmd("cmd /C fake-ra.cmd"));

        // End-to-end check of `probe_build_env`: a multi-target `.cargo/config.toml` must NOT
        // fall back to host triple or host cfg.
        let dir = std::env::temp_dir().join(format!(
            "repo-atlas-multi-target-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        std::fs::write(
            dir.join(".cargo/config.toml"),
            "[build]\ntarget = ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu']\n",
        )
        .unwrap();
        let opts = Options {
            dir: dir.clone(),
            scip: None,
            name: None,
            rust_analyzer: None,
            config: None,
            commits: None,
            last: None,
            append: None,
            to: None,
            jobs: 1,
            features: None,
            no_ir: false,
        };
        let indexed = IndexedScip {
            bytes: Vec::new(),
            ra: "rust-analyzer".into(),
            version: Some("rust-analyzer 1.99.1".into()),
            cache_hit: false,
        };
        let env = probe_build_env(&dir, &opts, &Config::default(), Some(&indexed));
        assert_eq!(env.target_triple, None);
        assert_eq!(env.target_cfg, None);
        assert_eq!(
            env.target_multi,
            Some(vec![
                "x86_64-unknown-linux-gnu".into(),
                "aarch64-unknown-linux-gnu".into(),
            ])
        );

        // Single-quoted `.cargo/config.toml` target is parsed properly too.
        std::fs::write(
            dir.join(".cargo/config.toml"),
            "[build]\ntarget = 'wasm32-unknown-unknown'\n",
        )
        .unwrap();
        let env_single = probe_build_env(&dir, &opts, &Config::default(), Some(&indexed));
        assert_eq!(
            env_single.target_triple.as_deref(),
            Some("wasm32-unknown-unknown")
        );
        assert_eq!(
            env_single.target_source.as_deref(),
            Some(".cargo/config.toml")
        );
        assert_eq!(env_single.target_multi, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_report_includes_implicit_drop_mir_summary() {
        let make = |mir: atlas_extract::ImplicitDropMirReport| {
            let report = BuildReport {
                implicit_drop_mir: Some(mir),
                ..BuildReport::default()
            };
            let atlas = Atlas {
                schema: atlas_model::SCHEMA.into(),
                repo: Repo {
                    name: "demo".into(),
                    badge: None,
                    example: None,
                    version: None,
                    lang: None,
                },
                index: None,
                snapshot: None,
                compile_config: None,
                surfaces: None,
                refs: None,
                no_code: None,
                crates: Vec::new(),
                base: atlas_model::schema::Base {
                    test_coverage: None,
                    commit: BaseCommit {
                        sha: "abc".into(),
                        title: None,
                        pr: None,
                        merged_at: None,
                    },
                    functions: Vec::new(),
                    edges: Vec::new(),
                    commands: Vec::new(),
                    tests: None,
                },
                commits: None,
                tests: None,
                couplings: None,
                policy: None,
                ui: None,
                statechart: None,
            };
            text(&Built {
                atlas,
                report,
                rust_analyzer: None,
                snapshots: 1,
                commits_total: None,
                times: vec![("MIR", 0.4), ("추출", 0.1)],
            })
        };

        let complete = make(atlas_extract::ImplicitDropMirReport {
            status: atlas_extract::MirCollectionStatus::Complete,
            reason: None,
            targets_expected: 2,
            targets_collected: 2,
            collected_targets: vec!["a:lib:a".into(), "b:bin:b".into()],
            targets_failed: Vec::new(),
            total_bytes: 2048,
        });
        assert!(
            complete.contains("암시적 Drop MIR: 2/2 타깃 (2.0 KB)\n"),
            "{complete}"
        );

        let partial = make(atlas_extract::ImplicitDropMirReport {
            status: atlas_extract::MirCollectionStatus::Partial,
            reason: Some("일부 실패".into()),
            targets_expected: 2,
            targets_collected: 1,
            collected_targets: vec!["a:lib:a".into()],
            targets_failed: vec![atlas_extract::MirTargetFailure {
                package: "b".into(),
                target_name: "b".into(),
                kind: "bin".into(),
                root_file: "crates/b/src/main.rs".into(),
                error: "compile error".into(),
            }],
            total_bytes: 1024,
        });
        assert!(
            partial.contains("암시적 Drop MIR: 일부 실패 1/2 타깃 (실패: b:bin:b)\n"),
            "{partial}"
        );

        let unavailable = make(atlas_extract::ImplicitDropMirReport {
            status: atlas_extract::MirCollectionStatus::Unavailable,
            reason: Some("external-scip".into()),
            targets_expected: 0,
            targets_collected: 0,
            collected_targets: Vec::new(),
            targets_failed: Vec::new(),
            total_bytes: 0,
        });
        assert!(
            unavailable.contains("암시적 Drop MIR: 미수집 (external-scip)\n"),
            "{unavailable}"
        );
    }

    #[test]
    fn rust_worktree_names_preserve_job_and_stable_prefix() {
        let repo = Path::new(".");
        let (s0, m0) = worktree_names(repo, 0).expect("job 0");
        let (s0_again, m0_again) = worktree_names(repo, 0).expect("job 0 again");
        let (s1, m1) = worktree_names(repo, 1).expect("job 1");
        assert_eq!(s0, s0_again);
        assert_eq!(m0, m0_again);
        assert_ne!(s0, s1);
        assert!(s0.starts_with("repo-atlas-wt-"), "{s0}");
        assert!(s0.ends_with("-0"), "{s0}");
        assert_eq!(s0.len(), "repo-atlas-wt-".len() + 16 + "-0".len());
        assert_eq!(m0, format!("repo-atlas-wt-{}-0", std::process::id()));
        assert_eq!(m1, format!("repo-atlas-wt-{}-1", std::process::id()));
    }
}
