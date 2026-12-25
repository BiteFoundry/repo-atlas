// Callers read the fields of a SandboxError, so it is returned by value.
#![allow(clippy::result_large_err)]

use crate::config::{self, Execution, Sandbox, StageName, StageSandboxPolicy};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    Preflight,
    Agent,
    Generate,
    Cdb,
    Index,
    Build,
    Test,
    Measure,
    Profile,
    Compare,
}

impl Stage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Preflight => "preflight",
            Self::Agent => "agent",
            Self::Generate => "generate",
            Self::Cdb => "cdb",
            Self::Index => "index",
            Self::Build => "build",
            Self::Test => "test",
            Self::Measure => "measure",
            Self::Profile => "profile",
            Self::Compare => "compare",
        }
    }

    fn policy<'a>(&self, execution: &'a Execution) -> Option<&'a StageSandboxPolicy> {
        execution
            .stage
            .iter()
            .find(|(name, _)| Self::from(**name).as_str() == self.as_str())
            .map(|(_, policy)| policy)
    }
}

impl From<StageName> for Stage {
    fn from(name: StageName) -> Self {
        match name {
            StageName::Agent => Self::Agent,
            StageName::Generate => Self::Generate,
            StageName::Cdb => Self::Cdb,
            StageName::Index => Self::Index,
            StageName::Build => Self::Build,
            StageName::Test => Self::Test,
            StageName::Measure => Self::Measure,
            StageName::Profile => Self::Profile,
            StageName::Compare => Self::Compare,
        }
    }
}

/// Host paths no sandbox may expose through ro_paths. An empty path is not set.
#[derive(Debug, Clone, Default)]
pub struct ProtectedContext {
    /// The repository given on the command line, also when a prepared copy is analyzed.
    pub original: PathBuf,
    pub prepared_dir: Option<PathBuf>,
    /// All runs under the state root.
    pub runs_dir: PathBuf,
    /// The current run's private folder.
    pub extra_private: Option<PathBuf>,
    /// Cross-run RSI learning memory file, if enabled.
    pub memory_file: Option<PathBuf>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mount {
    pub source: PathBuf,
    pub target: PathBuf,
    pub writable: bool,
    /// In a preview, the `local_key` of every path below the source that a slot gets. None is all.
    #[serde(skip)]
    pub only: Option<Arc<BTreeSet<String>>>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invocation {
    pub stage: Stage,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: std::collections::BTreeMap<String, String>,
    pub mounts: Vec<Mount>,
    pub stdin: Vec<u8>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

pub const OUTPUT_TAIL_CHARS: usize = 4000;

/// The exit code and the end of the output. stderr takes the budget first, stdout what is left.
pub fn format_output_tail(out: &RunOutput) -> String {
    let mut text = format!("exit={:?}", out.exit_code);
    let mut budget = OUTPUT_TAIL_CHARS;
    for (name, bytes) in [("stderr", &out.stderr), ("stdout", &out.stdout)] {
        let all = String::from_utf8_lossy(bytes);
        let all = all.trim_end();
        if all.is_empty() {
            continue;
        }
        let skipped = all.chars().count().saturating_sub(budget);
        budget = budget.saturating_sub(all.chars().count());
        let from = all
            .char_indices()
            .nth(skipped)
            .map_or(all.len(), |(i, _)| i);
        let cut = if skipped > 0 { "...(truncated)\n" } else { "" };
        text.push_str(&format!("\n{name}:\n{cut}{}", &all[from..]));
    }
    text
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxError {
    pub code: &'static str,
    pub stage: String,
    pub path: Option<String>,
    pub path_kind: Option<&'static str>,
    #[serde(rename = "protectedRule", skip_serializing_if = "Option::is_none")]
    pub protected_rule: Option<&'static str>,
    pub reason: String,
    pub fix: String,
}

impl SandboxError {
    fn new(
        stage: &Stage,
        code: &'static str,
        reason: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            code,
            stage: stage.as_str().into(),
            path: None,
            path_kind: None,
            protected_rule: None,
            reason: reason.into(),
            fix: fix.into(),
        }
    }

    fn isolation(stage: &Stage, path: &Path, kind: &'static str, reason: &'static str) -> Self {
        Self {
            path: Some(path.display().to_string()),
            path_kind: Some(kind),
            ..Self::new(
                stage,
                "p4_isolation_failed",
                reason,
                "Check mount permissions and remove p4 from the sandbox tool paths.",
            )
        }
    }

    fn executable(
        stage: &Stage,
        path: &Path,
        code: &'static str,
        reason: &'static str,
        fix: &'static str,
    ) -> Self {
        Self {
            path: Some(path.display().to_string()),
            ..Self::new(stage, code, reason, fix)
        }
    }

    fn unmounted(stage: &Stage, path: &Path) -> Self {
        Self::executable(
            stage,
            path,
            "sandbox_executable_unreachable",
            "Executable symlink target is not mounted inside the sandbox",
            "Add the target parent directory to [execution.stage.<stage>].ro_paths or use a mounted path.",
        )
    }

    fn protected(stage: &Stage, path: &Path, rule: &'static str) -> Self {
        let fix = match rule {
            "HOME" => format!(
                "List a specific folder below HOME in [execution.stage.{}].ro_paths.",
                match stage {
                    Stage::Preflight => "<name>",
                    stage => stage.as_str(),
                }
            ),
            _ => "Choose a path that neither contains nor lies in the protected path.".into(),
        };
        Self {
            path: Some(path.display().to_string()),
            protected_rule: Some(rule),
            ..Self::new(
                stage,
                "sandbox_ro_path_protected",
                format!("ro_paths overlaps protected {rule} path"),
                fix,
            )
        }
    }
}

impl std::error::Error for SandboxError {}
impl std::fmt::Display for SandboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}): {}", self.code, self.stage, self.reason)?;
        if let Some(path) = &self.path {
            write!(f, " at {path}")?;
        }
        write!(f, ". {}", self.fix)
    }
}

const SYSTEM: &[&str] = &[
    "/usr",
    "/lib",
    "/lib64",
    "/bin",
    "/sbin",
    "/etc/alternatives",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/ssl",
    "/etc/pki",
    "/etc/ca-certificates",
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/passwd",
    "/etc/group",
];
const P4_CREDENTIALS: [&str; 3] = [".p4tickets", ".p4config", ".p4enviro"];
const POLL: Duration = Duration::from_millis(25);

fn wrapper(execution: &Execution) -> Result<&[String]> {
    let args = execution
        .sandbox_cmd
        .as_ref()
        .context("missing sandbox_cmd")?
        .argv();
    ensure!(
        args.first().is_some_and(|s| !s.trim().is_empty()),
        "empty sandbox_cmd"
    );
    Ok(args)
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
            || (path.extension().is_none()
                && path.with_extension(env::consts::EXE_EXTENSION).is_file())
    }
}

pub struct ProtectedPath {
    rule: &'static str,
    raw: PathBuf,
    /// Links resolved, also above a path that does not exist yet.
    real: PathBuf,
}

/// Whether the file is named as one that holds P4 credentials or settings.
pub fn is_p4_credential(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| P4_CREDENTIALS.iter().any(|c| n.eq_ignore_ascii_case(c)))
}

fn real_path(path: &Path) -> PathBuf {
    config::normalized(path).unwrap_or_else(|_| path.to_owned())
}

/// Every path the context and the host and configured environments protect.
pub fn protected_paths(execution: &Execution, ctx: &ProtectedContext) -> Vec<ProtectedPath> {
    let mut paths = vec![
        ("original", ctx.original.clone()),
        ("runs", ctx.runs_dir.clone()),
    ];
    paths.extend(ctx.prepared_dir.clone().map(|p| ("prepared", p)));
    paths.extend(ctx.extra_private.clone().map(|p| ("private", p)));
    paths.extend(ctx.memory_file.clone().map(|p| ("memory_file", p)));
    for key in ["HOME", "P4TICKETS"] {
        let configured = execution.env.get(key).map(OsString::from);
        for path in env::var_os(key).into_iter().chain(configured) {
            let path = PathBuf::from(path);
            if key == "HOME" && !path.as_os_str().is_empty() {
                paths.extend(P4_CREDENTIALS.map(|name| ("p4_credential", path.join(name))));
            }
            paths.push((key, path));
        }
    }
    paths
        .into_iter()
        .filter(|(_, path)| !path.as_os_str().is_empty())
        .map(|(rule, path)| ProtectedPath {
            rule,
            real: real_path(&path),
            raw: std::path::absolute(&path).unwrap_or(path),
        })
        .collect()
}

/// Rejects a path that contains or lies in a protected one, as written or with links resolved.
/// `allow_home_subpath` accepts what is strictly below HOME. The path need not exist.
pub fn validate_path_against_protected(
    stage: &Stage,
    path: &Path,
    protected: &[ProtectedPath],
    allow_home_subpath: bool,
) -> Result<(), SandboxError> {
    let real = real_path(path);
    let overlaps = |p: &&ProtectedPath| {
        let inside = path.starts_with(&p.raw) || real.starts_with(&p.real);
        let contains = p.raw.starts_with(path) || p.real.starts_with(&real);
        contains || inside && !(p.rule == "HOME" && allow_home_subpath)
    };
    // Name the closest rule: HOME contains the credentials and often the repository too.
    let depth = |p: &Path| p.components().count();
    let nearest = protected
        .iter()
        .filter(overlaps)
        .min_by_key(|p| depth(&real).abs_diff(depth(&p.real)));
    match nearest {
        Some(p) => Err(SandboxError::protected(stage, path, p.rule)),
        None => Ok(()),
    }
}

fn validate_ro(
    stage: &Stage,
    paths: &[PathBuf],
    protected: &[ProtectedPath],
    allow_home_subpath: bool,
) -> Result<(), SandboxError> {
    for path in paths {
        let invalid = |code, reason: &str, fix: &str| SandboxError {
            path: Some(path.display().to_string()),
            ..SandboxError::new(stage, code, reason, fix)
        };
        if !path.is_absolute() {
            return Err(invalid(
                "sandbox_ro_path_invalid",
                "ro_paths entry must be an absolute path",
                "Write the full path. Variables such as $HOME are not expanded.",
            ));
        }
        if path.canonicalize().is_err() {
            return Err(invalid(
                "sandbox_ro_path_missing",
                "ro_paths entry does not exist or cannot be accessed",
                "Correct the path or remove the entry.",
            ));
        }
        validate_path_against_protected(stage, path, protected, allow_home_subpath)?;
    }
    Ok(())
}

/// Checks every name a read-only bind of `paths` exposes. Returns the p4 files and links to mask.
/// Links are checked but not entered: the sandbox resolves them against its own mounts, so what
/// they point to is visible only when another bind, checked itself, holds it.
fn scan_ro(
    stage: &Stage,
    paths: &[PathBuf],
    protected: &[ProtectedPath],
) -> Result<Vec<PathBuf>, SandboxError> {
    let mut p4 = Vec::new();
    let mut pending = paths.to_vec();
    while let Some(path) = pending.pop() {
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        let target = meta
            .is_symlink()
            .then(|| path.canonicalize().ok())
            .flatten();
        let names = [Some(path.as_path()), target.as_deref()].map(|p| p.and_then(Path::file_name));
        let named = |name: &str| names.iter().flatten().any(|n| *n == name);
        if [Some(path.as_path()), target.as_deref()]
            .into_iter()
            .flatten()
            .any(is_p4_credential)
        {
            return Err(SandboxError::protected(stage, &path, "p4_credential"));
        }
        if let Some(target) = &target {
            let real = real_path(target);
            if let Some(p) = protected
                .iter()
                .find(|p| p.rule != "HOME" && p.real == real)
            {
                return Err(SandboxError::protected(stage, &path, p.rule));
            }
        }
        if !meta.is_dir() && named("p4") {
            p4.push(path.clone());
        }
        // bwrap follows a link only when it is the bind source itself.
        if meta.is_dir() || paths.contains(&path) {
            // A folder this user cannot list stays closed to the same user in the sandbox.
            pending.extend(
                fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path()),
            );
        }
    }
    Ok(p4)
}

fn check_ro(
    stage: &Stage,
    paths: &[PathBuf],
    protected: &[ProtectedPath],
    allow_home_subpath: bool,
) -> Result<Vec<PathBuf>, SandboxError> {
    validate_ro(stage, paths, protected, allow_home_subpath)?;
    scan_ro(stage, paths, protected)
}

/// Checks a canonical `--corpus` folder, which the measurement stages bind. `analysis` is the folder
/// analyzed. Only a folder strictly below the prepared copy may lie in the workspace.
pub fn check_corpus(
    execution: &Execution,
    ctx: &ProtectedContext,
    analysis: &Path,
    corpus: &Path,
) -> Result<(), SandboxError> {
    let mut protected = protected_paths(execution, ctx);
    protected.push(ProtectedPath {
        rule: "original",
        raw: analysis.into(),
        real: real_path(analysis),
    });
    let real = real_path(corpus);
    let prepared = ctx.prepared_dir.as_deref().map(real_path);
    if prepared.is_some_and(|p| real != p && real.starts_with(p)) {
        protected
            .retain(|p| !matches!(p.rule, "original" | "prepared") || p.real.starts_with(&real));
    }
    check_ro(
        &Stage::Measure,
        &[corpus.to_owned()],
        &protected,
        true,
    )
    .map_err(|e| SandboxError {
        reason: format!(
            "--corpus overlaps protected {} path",
            e.protected_rule.unwrap_or_default()
        ),
        fix: "Choose a corpus folder outside the workspace, the runs and HOME itself, without P4 files."
            .into(),
        ..e
    })?;
    Ok(())
}

// Keep paths out of the script. The trailing colon preserves a final empty PATH entry.
const CHECK_P4: &str = r#"
set -f
check() {
    p=$1
    if [ -f "$p" ] && [ -x "$p" ]; then
        printf '%s' "$p"
        exit 97
    fi
}
for p in "$@"; do check "$p"; done
rest=$PATH:
while [ -n "$rest" ]; do
    dir=${rest%%:*}
    rest=${rest#*:}
    check "${dir:-.}/p4"
done
exit 0
"#;

pub fn preflight(execution: &Execution, original: &Path) -> Result<()> {
    preflight_with_context(
        execution,
        &ProtectedContext {
            original: original.to_owned(),
            ..Default::default()
        },
    )
}

pub fn preflight_with_context(execution: &Execution, ctx: &ProtectedContext) -> Result<()> {
    check_sandbox(execution, ctx).map_err(|err| {
        if err.is::<SandboxError>() {
            err
        } else {
            err.context(SandboxError::new(
                &Stage::Preflight,
                "sandbox_preflight_failed",
                "Sandbox preflight failed",
                "Check the launcher, read-only paths and namespace permissions.",
            ))
        }
    })
}

fn check_sandbox(execution: &Execution, ctx: &ProtectedContext) -> Result<()> {
    if execution.sandbox == Sandbox::Custom {
        let name = Path::new(&wrapper(execution)?[0]);
        let path = execution
            .env
            .get("PATH")
            .map(OsString::from)
            .or_else(|| env::var_os("PATH"))
            .unwrap_or_default();
        let found = if name.components().count() > 1 {
            executable(name)
        } else {
            env::split_paths(&path).any(|p| executable(&p.join(name)))
        };
        ensure!(
            found,
            "sandbox_cmd executable not found: {}",
            name.display()
        );
        return Ok(());
    }
    ensure!(cfg!(target_os = "linux"), "bwrap requires Linux");
    // The run below checks the global paths. No stage of the run may start with a bad policy.
    let protected = protected_paths(execution, ctx);
    for (name, policy) in &execution.stage {
        check_ro(&Stage::from(*name), &policy.ro_paths, &protected, true)?;
    }
    let out = run_with_context(
        execution,
        ctx,
        &Invocation {
            stage: Stage::Preflight,
            argv: ["/bin/sh", "-c", CHECK_P4, "_"].map(String::from).into(),
            cwd: "/".into(),
            env: Default::default(),
            mounts: vec![],
            stdin: vec![],
        },
    )?;
    verify_preflight(&out)
}

fn verify_preflight(out: &RunOutput) -> Result<()> {
    if out.exit_code == Some(97) && !out.timed_out {
        return Err(SandboxError::isolation(
            &Stage::Preflight,
            Path::new(String::from_utf8_lossy(&out.stdout).as_ref()),
            "file",
            "Executable p4 remains visible",
        )
        .into());
    }
    ensure!(
        !out.timed_out && out.exit_code == Some(0),
        "bwrap preflight failed ({:?}, timeout={}): {}",
        out.exit_code,
        out.timed_out,
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

/// What the sandbox root holds below the mounts of an invocation. The bwrap arguments and
/// [`MountTable`] apply it in the same order.
#[derive(Default)]
struct Root {
    network: bool,
    system: Vec<PathBuf>,
    home: Option<PathBuf>,
    readonly: Vec<PathBuf>,
}

/// The HOME of the command when the sandbox can hold an empty folder there. A HOME that contains
/// a system bind, such as /, would hide it.
fn sandbox_home(execution: &Execution, inv: &Invocation) -> Option<PathBuf> {
    let home = inv
        .env
        .get("HOME")
        .or_else(|| execution.env.get("HOME"))
        .map(OsString::from)
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)?;
    (home.has_root()
        && !home.components().any(|c| c == Component::ParentDir)
        && home != Path::new("/home")
        && !SYSTEM.iter().any(|s| Path::new(s).starts_with(&home)))
    .then_some(home)
}

fn build_root(execution: &Execution, inv: &Invocation) -> Root {
    let mut root = Root {
        system: SYSTEM
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .collect(),
        home: sandbox_home(execution, inv),
        readonly: execution.ro_paths.clone(),
        network: false,
    };
    if let Some(policy) = inv.stage.policy(execution) {
        root.readonly.extend_from_slice(&policy.ro_paths);
        root.network = policy.network;
    }
    root
}

/// The one PATH the command runs with. The first place that sets it wins.
fn effective_path(execution: &Execution, inv: &Invocation) -> OsString {
    inv.env
        .get("PATH")
        .or_else(|| execution.env.get("PATH"))
        .map(OsString::from)
        .or_else(|| env::var_os("PATH"))
        .unwrap_or_default()
}

fn build_bwrap_args(inv: &Invocation, root: &Root, masks: &[PathBuf]) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = Vec::new();
    if !root.network {
        args.push("--unshare-net".into());
    }
    args.extend(["--unshare-pid", "--die-with-parent"].map(Into::into));
    let ro_bind = |args: &mut Vec<OsString>, paths: &[PathBuf]| {
        for path in paths {
            args.extend(["--ro-bind".into(), path.into(), path.into()]);
        }
    };
    ro_bind(&mut args, &root.system);
    args.extend(
        [
            "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/home",
        ]
        .map(Into::into),
    );
    if let Some(home) = &root.home {
        let kind = if home.starts_with("/home") {
            "--dir"
        } else {
            "--tmpfs"
        };
        args.extend([kind.into(), home.into()]);
    }
    ro_bind(&mut args, &root.readonly);
    for (i, m) in inv.mounts.iter().enumerate() {
        let target = &m.target;
        ensure!(
            target.has_root()
                && !target.components().any(|c| c == Component::ParentDir)
                && target.parent().is_some(),
            "invalid mount target {}",
            target.display()
        );
        for prev in &inv.mounts[..i] {
            ensure!(
                !prev.target.starts_with(target)
                    && (prev.writable || !m.writable || !target.starts_with(&prev.target)),
                "mount {} overrides {}",
                target.display(),
                prev.target.display()
            );
        }
        ensure!(
            !root
                .system
                .iter()
                .chain(&root.readonly)
                .any(|p| p.starts_with(target) || m.writable && target.starts_with(p))
                && !["/proc", "/dev"].iter().any(|p| target.starts_with(p))
                && target != Path::new("/home")
                && target != Path::new("/tmp"),
            "mount overrides protected path {}",
            target.display()
        );
        if target.starts_with("/atlas") || target.starts_with("/bench") {
            ensure!(
                !m.writable
                    && matches!(
                        target.to_str(),
                        Some(
                            "/atlas/base.json"
                                | "/atlas/bin/repo-atlas"
                                | "/atlas/mcp-config.json"
                                | "/atlas/metrics.json"
                                | "/atlas/coverage.json"
                                | "/bench/before-bin"
                                | "/bench/after-bin"
                        )
                    ),
                "invalid protected mount {}",
                target.display()
            );
        }
        args.extend([
            if m.writable { "--bind" } else { "--ro-bind" }.into(),
            m.source.as_os_str().into(),
            target.into(),
        ]);
    }
    // Mask last so a parent bind cannot re-expose the executable.
    for path in masks {
        args.extend(["--ro-bind".into(), "/dev/null".into(), path.into()]);
    }
    args.extend(["--chdir".into(), inv.cwd.as_os_str().into(), "--".into()]);
    args.extend(inv.argv.iter().map(OsString::from));
    Ok(args)
}

// Joining "" adds a separator, which makes a single-file bind look like a directory.
fn join_nonempty(base: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() {
        base.to_owned()
    } else {
        base.join(rel)
    }
}

enum MountLayer<'a> {
    Tmpfs(PathBuf),
    Special(&'static str),
    Bind {
        host_source: &'a Path,
        host_canonical: PathBuf,
        target: &'a Path,
        only: Option<&'a BTreeSet<String>>,
    },
}

impl MountLayer<'_> {
    fn target(&self) -> &Path {
        match self {
            Self::Tmpfs(p) => p,
            Self::Special(p) => Path::new(p),
            Self::Bind { target, .. } => target,
        }
    }
}

struct MountTable<'a> {
    layers: Vec<MountLayer<'a>>,
    /// Empty folders made inside a tmpfs.
    virtual_dirs: Vec<PathBuf>,
    stage: &'a Stage,
}

#[derive(Debug, PartialEq, Eq)]
enum SandboxPathKind {
    HostBacked(PathBuf),
    VirtualDir,
    /// Below a mount, on the host too, but not in what a slot gets.
    NotCopied,
    Missing,
}

impl<'a> MountTable<'a> {
    fn new(root: &'a Root, inv: &'a Invocation) -> Result<Self> {
        use MountLayer::*;
        let bind = |host_source: &'a PathBuf, target: &'a PathBuf| {
            let host_canonical = host_source.canonicalize().with_context(|| {
                SandboxError::isolation(
                    &inv.stage,
                    target,
                    "unmaskable",
                    "Cannot resolve bind source",
                )
            })?;
            Ok(Bind {
                host_source,
                host_canonical,
                target,
                only: None,
            })
        };
        let mut layers = root
            .system
            .iter()
            .map(|p| bind(p, p))
            .collect::<Result<Vec<_>>>()?;
        layers.extend([
            Special("/dev"),
            Special("/proc"),
            Tmpfs("/tmp".into()),
            Tmpfs("/home".into()),
        ]);
        let mut virtual_dirs = Vec::new();
        if let Some(home) = &root.home {
            if home.starts_with("/home") {
                virtual_dirs.push(home.clone());
            } else {
                layers.push(Tmpfs(home.clone()));
            }
        }
        for p in &root.readonly {
            layers.push(bind(p, p)?);
        }
        for m in &inv.mounts {
            let mut layer = bind(&m.source, &m.target)?;
            if let Bind { only, .. } = &mut layer {
                *only = m.only.as_deref();
            }
            layers.push(layer);
        }
        Ok(Self {
            layers,
            virtual_dirs,
            stage: &inv.stage,
        })
    }

    fn lookup(&self, path: &Path) -> SandboxPathKind {
        for layer in self.layers.iter().rev() {
            match layer {
                MountLayer::Bind {
                    host_source,
                    target,
                    only,
                    ..
                } => {
                    if let Ok(rel) = path.strip_prefix(target) {
                        let key = || crate::p4::local_key(&rel.to_string_lossy());
                        if only.is_some_and(|only| !only.contains(&key())) {
                            return SandboxPathKind::NotCopied;
                        }
                        return SandboxPathKind::HostBacked(join_nonempty(host_source, rel));
                    }
                }
                // It hides every bind below it.
                MountLayer::Tmpfs(target) if path.starts_with(target) => break,
                MountLayer::Tmpfs(_) | MountLayer::Special(_) => {}
            }
        }
        if path == Path::new("/")
            || self.virtual_dirs.iter().any(|d| d.starts_with(path))
            || self.layers.iter().any(|l| l.target().starts_with(path))
        {
            SandboxPathKind::VirtualDir
        } else {
            SandboxPathKind::Missing
        }
    }

    fn sandbox_visible_targets(&self, canonical: &Path) -> Vec<PathBuf> {
        let mut visible = Vec::new();
        for (i, layer) in self.layers.iter().enumerate() {
            if let MountLayer::Bind {
                host_canonical,
                target,
                ..
            } = layer
                && let Ok(rel) = canonical.strip_prefix(host_canonical)
            {
                let cand = join_nonempty(target, rel);
                // A later layer covering this path also eliminates duplicate targets.
                if !self.layers[i + 1..]
                    .iter()
                    .any(|l| cand.starts_with(l.target()))
                {
                    visible.push(cand);
                }
            }
        }
        visible
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ResolvedInSandbox {
    Unreachable(PathBuf),
    Directory(PathBuf),
    RegularFile {
        sandbox_path: PathBuf,
        host_path: PathBuf,
        executable: bool,
    },
}

fn resolve_in_sandbox(
    start_cwd: &Path,
    raw_path: &Path,
    table: &MountTable<'_>,
) -> Result<ResolvedInSandbox> {
    use ResolvedInSandbox::*;
    let mut cur = PathBuf::from("/");
    let mut pending = start_cwd.join(raw_path);
    let mut links = BTreeSet::new();
    'walk: loop {
        let mut parts = pending.components();
        while let Some(part) = parts.next() {
            let next = match part {
                Component::Normal(seg) => cur.join(seg),
                Component::ParentDir => {
                    cur.pop();
                    continue;
                }
                Component::CurDir => continue,
                Component::RootDir | Component::Prefix(_) => {
                    cur = "/".into();
                    continue;
                }
            };
            let host = match table.lookup(&next) {
                SandboxPathKind::Missing | SandboxPathKind::NotCopied => {
                    return Ok(Unreachable(next));
                }
                SandboxPathKind::VirtualDir => {
                    cur = next;
                    continue;
                }
                SandboxPathKind::HostBacked(host) => host,
            };
            let unmaskable = || {
                SandboxError::isolation(
                    table.stage,
                    &next,
                    "unmaskable",
                    "Cannot inspect sandbox path",
                )
            };
            let meta = match fs::symlink_metadata(&host) {
                // bwrap follows the source of a bind on the host. Links inside it
                // are resolved in the sandbox instead.
                Ok(m) if m.is_symlink() && table.layers.iter().any(|l| l.target() == next) => {
                    fs::metadata(&host).with_context(unmaskable)?
                }
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Unreachable(next)),
                Err(e) => return Err(anyhow::Error::new(e).context(unmaskable())),
            };
            if meta.is_symlink() {
                let rest = parts.as_path();
                if links.len() == 40 || !links.insert((next.clone(), rest.to_owned())) {
                    return Err(SandboxError::isolation(
                        table.stage,
                        &next,
                        "symlink",
                        "Symlink loop or too many links",
                    )
                    .into());
                }
                let dest = fs::read_link(&host).with_context(unmaskable)?;
                // A root component resets cur. Relative links start at their containing directory.
                pending = join_nonempty(&dest, rest);
                continue 'walk;
            }
            if meta.is_file() && parts.as_path().as_os_str().is_empty() {
                return Ok(RegularFile {
                    sandbox_path: next,
                    executable: executable(&host),
                    host_path: host,
                });
            }
            if !meta.is_dir() {
                return Ok(Unreachable(next));
            }
            cur = next;
        }
        return Ok(Directory(cur));
    }
}

/// Whether `exe` lies outside every mount of the invocation, so that it needs a bind of its own.
pub(crate) fn needs_auto_bind(execution: &Execution, inv: &Invocation, exe: &Path) -> Result<bool> {
    let root = build_root(execution, inv);
    let table = MountTable::new(&root, inv)?;
    Ok(!matches!(
        table.lookup(exe),
        SandboxPathKind::HostBacked(_) | SandboxPathKind::NotCopied
    ))
}

pub(crate) fn preview_cwd_is_dir(execution: &Execution, inv: &Invocation) -> Result<bool> {
    let root = build_root(execution, inv);
    let table = MountTable::new(&root, inv)?;
    let cwd = resolve_in_sandbox(Path::new("/"), &inv.cwd, &table)?;
    Ok(matches!(cwd, ResolvedInSandbox::Directory(_)))
}

fn is_bare_name(program: &Path) -> bool {
    program.file_name() == Some(program.as_os_str())
}

/// Resolves a program as execvp does: a bare name on `path`, anything else from the cwd.
fn resolve_program(
    program: &Path,
    path: &OsStr,
    inv: &Invocation,
    table: &MountTable<'_>,
) -> Result<ResolvedInSandbox> {
    use ResolvedInSandbox::*;
    if !is_bare_name(program) {
        return resolve_in_sandbox(&inv.cwd, program, table);
    }
    // execvp also goes on after a PATH entry it cannot search.
    Ok(env::split_paths(path)
        .filter_map(|dir| resolve_in_sandbox(&inv.cwd, &dir.join(program), table).ok())
        .find(|r| matches!(r, RegularFile { executable, .. } if *executable))
        .unwrap_or_else(|| Unreachable(program.to_owned())))
}

/// The command in the arguments of an env shebang. None when quoting or a new PATH decides it.
fn env_command(args: &str) -> Option<&str> {
    let mut words = args.split_ascii_whitespace();
    while let Some(word) = words.next() {
        match word.strip_prefix("-S").unwrap_or(word) {
            "-u" | "--unset" | "-C" | "--chdir" => {
                words.next();
            }
            w if w.starts_with("PATH=") || w.contains(['"', '\'', '\\', '$']) => return None,
            w if w.is_empty() || w.starts_with('-') || w.contains('=') => {}
            w => return Some(w),
        }
    }
    None
}

/// The interpreter a script names and, for env, the command env starts. None for a binary.
fn shebang(script: &Path) -> Option<(String, Option<String>)> {
    let mut head = Vec::new();
    let file = fs::File::open(script).ok()?;
    file.take(256).read_to_end(&mut head).ok()?;
    let line = head.strip_prefix(b"#!")?.split(|b| *b == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?.trim();
    let (interpreter, args) = line.split_once([' ', '\t']).unwrap_or((line, ""));
    let command = if interpreter.rsplit('/').next() == Some("env") {
        env_command(args)
    } else {
        None
    };
    (!interpreter.is_empty()).then(|| (interpreter.into(), command.map(String::from)))
}

pub struct SandboxExecCheck {
    /// The executable lies outside every mount and passed the checks for a bind of its own.
    pub needs_auto_bind: bool,
    pub resolved_sandbox_path: PathBuf,
}

/// Checks that the sandbox of `inv` can start `exe` and the interpreter its `#!` line names.
/// Only `SandboxError.path` may name a path: --redact leaves `reason` and `fix` as they are.
pub fn verify_executable_in_sandbox(
    execution: &Execution,
    ctx: &ProtectedContext,
    inv: &Invocation,
    exe: &Path,
) -> Result<SandboxExecCheck, SandboxError> {
    use ResolvedInSandbox::*;
    let stage = &inv.stage;
    let not_found = |path: &Path| {
        SandboxError::executable(
            stage,
            path,
            "sandbox_executable_not_found",
            "Executable not found on sandbox PATH",
            "Install the command in a mounted directory or configure stage ro_paths.",
        )
    };
    let not_executable = |path: &Path| {
        SandboxError::executable(
            stage,
            path,
            "sandbox_executable_not_executable",
            "Path inside sandbox is not an executable regular file",
            "Set execute permission or point to an executable file.",
        )
    };
    let typed = |err: anyhow::Error| {
        err.downcast().unwrap_or_else(|_| {
            SandboxError::executable(
                stage,
                exe,
                "sandbox_executable_unreachable",
                "Cannot inspect the executable inside the sandbox",
                "Check the mounts and their permissions.",
            )
        })
    };
    let root = build_root(execution, inv);
    let table = MountTable::new(&root, inv).map_err(typed)?;
    let path = effective_path(execution, inv);
    let target = inv.cwd.join(exe);
    let (needs_auto_bind, resolved_sandbox_path, host_path) =
        match resolve_program(exe, &path, inv, &table).map_err(typed)? {
            RegularFile {
                sandbox_path,
                host_path,
                executable: true,
            } => (false, sandbox_path, host_path),
            _ if is_bare_name(exe) => return Err(not_found(exe)),
            // bwrap follows the links of a bind source on the host.
            _ if needs_auto_bind(execution, inv, &target).map_err(typed)? => {
                if !target.exists() {
                    return Err(not_found(&target));
                }
                if !executable(&target) {
                    return Err(not_executable(&target));
                }
                let protected = protected_paths(execution, ctx);
                validate_path_against_protected(stage, &target, &protected, true)
                    .and_then(|()| scan_ro(stage, std::slice::from_ref(&target), &protected))
                    .map_err(|e| SandboxError {
                        reason: "Executable overlaps a protected path".into(),
                        fix: "Move the executable out of the protected path.".into(),
                        ..e
                    })?;
                (true, target.clone(), target)
            }
            Unreachable(missing) => return Err(SandboxError::unmounted(stage, &missing)),
            _ => return Err(not_executable(&target)),
        };
    if let Some((interpreter, command)) = shebang(&host_path) {
        let reachable = |program: &str, found: Result<ResolvedInSandbox>| {
            let missing = match found.map_err(typed)? {
                RegularFile {
                    executable: true, ..
                } => return Ok(()),
                Unreachable(missing) => missing,
                _ => program.into(),
            };
            Err(SandboxError::executable(
                stage,
                &missing,
                "sandbox_interpreter_unreachable",
                "Script interpreter is not accessible inside the sandbox",
                "Add the interpreter directory to [execution.stage.<stage>].ro_paths or use a mounted interpreter.",
            ))
        };
        // The kernel does not search PATH for the interpreter itself.
        let found = resolve_in_sandbox(&inv.cwd, Path::new(&interpreter), &table);
        reachable(&interpreter, found)?;
        if let Some(command) = command {
            let found = resolve_program(Path::new(&command), &path, inv, &table);
            reachable(&command, found)?;
        }
    }
    Ok(SandboxExecCheck {
        needs_auto_bind,
        resolved_sandbox_path,
    })
}

fn plan_p4_masks(inv: &Invocation, root: &Root, candidates: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let table = MountTable::new(root, inv)?;
    let mut masks = BTreeSet::new();
    for path in candidates {
        if let ResolvedInSandbox::RegularFile {
            host_path,
            sandbox_path,
            executable: true,
        } = resolve_in_sandbox(&inv.cwd, path, &table)?
        {
            let unmaskable = || {
                SandboxError::isolation(
                    &inv.stage,
                    &sandbox_path,
                    "unmaskable",
                    "Cannot locate p4 bind targets",
                )
            };
            let canonical = host_path.canonicalize().with_context(unmaskable)?;
            let visible = table.sandbox_visible_targets(&canonical);
            ensure!(!visible.is_empty(), unmaskable());
            masks.extend(visible);
        }
    }
    Ok(masks.into_iter().collect())
}

fn bwrap(execution: &Execution, ctx: &ProtectedContext, inv: &Invocation) -> Result<Command> {
    ensure!(cfg!(target_os = "linux"), "bwrap requires Linux");
    let protected = protected_paths(execution, ctx);
    let mut exposed_p4 = check_ro(&inv.stage, &execution.ro_paths, &protected, false)?;
    if let Some(policy) = inv.stage.policy(execution) {
        exposed_p4.extend(check_ro(&inv.stage, &policy.ro_paths, &protected, true)?);
    }
    let root = build_root(execution, inv);
    for m in &inv.mounts {
        if m.target.starts_with("/atlas") || m.target.starts_with("/bench") {
            ensure!(
                m.source.symlink_metadata()?.is_file(),
                "expected single file {}",
                m.source.display()
            );
        }
    }
    // A second writable name for the same host tree would bypass a read-only bind.
    let mut mounts = Vec::new();
    for path in &root.readonly {
        mounts.push((path.canonicalize()?, path));
    }
    for m in inv.mounts.iter().filter(|m| !m.writable) {
        mounts.push((m.source.canonicalize()?, &m.target));
    }
    for m in inv.mounts.iter().filter(|m| m.writable) {
        let real = m.source.canonicalize()?;
        for (ro, target) in &mounts {
            ensure!(!real.starts_with(ro), "writable alias of {}", ro.display());
            if let Ok(relative) = ro.strip_prefix(&real) {
                ensure!(
                    m.target.join(relative) == **target,
                    "unprotected alias of {}",
                    ro.display()
                );
            }
        }
    }
    let host_path = env::var_os("PATH").unwrap_or_default();
    let candidates: Vec<_> = env::split_paths(&effective_path(execution, inv))
        .chain(env::split_paths(&host_path))
        .map(|dir| dir.join("p4"))
        .chain(exposed_p4)
        .collect();
    let masks = plan_p4_masks(inv, &root, &candidates)?;
    let check = verify_executable_in_sandbox(execution, ctx, inv, Path::new(&inv.argv[0]))?;
    // The mounts are final here, so nothing binds it any more.
    if check.needs_auto_bind {
        return Err(SandboxError::unmounted(&inv.stage, &check.resolved_sandbox_path).into());
    }
    // Resolve the launcher before applying the sandbox's PATH override.
    let launcher = env::split_paths(&host_path)
        .map(|d| d.join("bwrap"))
        .find(|p| executable(p))
        .ok_or_else(|| {
            SandboxError::new(
                &inv.stage,
                "bwrap_missing",
                "bwrap not found",
                "Install bubblewrap on the host PATH.",
            )
        })?;
    let mut cmd = Command::new(launcher);
    cmd.args(build_bwrap_args(inv, &root, &masks)?);
    if matches!(inv.stage, Stage::Preflight) {
        cmd.args(candidates).args(masks);
    }
    Ok(cmd)
}

fn custom(execution: &Execution, inv: &Invocation) -> Result<Command> {
    let args = wrapper(execution)?;
    let mut cmd = Command::new(&args[0]);
    let target = |names: &[&str]| {
        inv.mounts.iter().map(|m| m.target.as_path()).find(|p| {
            p.file_name()
                .is_some_and(|name| names.iter().any(|n| name == *n))
        })
    };
    let workspace = target(&["src", "edit-src"]).unwrap_or(&inv.cwd);
    let slot = workspace.parent().unwrap_or(workspace);
    for arg in &args[1..] {
        cmd.arg(
            arg.replace("{workspace}", &workspace.to_string_lossy())
                .replace("{build_dir}", &slot.join("build").to_string_lossy())
                .replace("{gen_dir}", &slot.join("gen").to_string_lossy())
                .replace("{tmp}", &slot.join("tmp").to_string_lossy())
                .replace("{stage}", inv.stage.as_str()),
        );
    }
    cmd.args(&inv.argv).current_dir(&inv.cwd);
    Ok(cmd)
}

fn environment(cmd: &mut Command, execution: &Execution, inv: &Invocation) {
    cmd.env_clear();
    for (key, value) in env::vars_os().chain(
        execution
            .env
            .iter()
            .chain(&inv.env)
            .map(|(k, v)| (k.into(), v.into())),
    ) {
        if !key
            .as_encoded_bytes()
            .get(..2)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"P4"))
        {
            cmd.env(key, value);
        }
    }
    cmd.envs([
        ("P4CONFIG", "__atlas_harness_disabled__"),
        ("P4PORT", "disabled:0"),
        ("P4CLIENT", "__disabled__"),
        ("P4TICKETS", "/nonexistent"),
        ("ATLAS_SANDBOX_STAGE", inv.stage.as_str()),
    ]);
}

fn terminate(child: &mut Child) -> Result<()> {
    #[cfg(unix)]
    {
        let group = format!("-{}", child.id());
        let signal = |sig: &str| {
            Command::new("/bin/kill")
                .args([sig, "--", &group])
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if signal("-TERM") {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if child.try_wait()?.is_some() && !signal("-0") {
                    return Ok(());
                }
                thread::sleep(POLL);
            }
        }
        signal("-KILL");
    }
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .output();
    let _ = child.kill();
    child.wait()?;
    Ok(())
}

/// Reads the pipe to its end. `sink` gets each chunk as it comes, so that a run that is killed
/// leaves what it printed, and comes back for what follows the output.
fn drain_to(
    mut pipe: impl Read + Send + 'static,
    mut sink: Option<File>,
) -> thread::JoinHandle<io::Result<(Vec<u8>, Option<File>)>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            let n = match pipe.read(&mut chunk) {
                Ok(0) => return Ok((buf, sink)),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            buf.extend_from_slice(&chunk[..n]);
            if let Some(file) = &mut sink {
                file.write_all(&chunk[..n])?;
                file.flush()?;
            }
        }
    })
}

fn start_log(path: &Path) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = File::create(path)?;
    file.write_all(b"== stdout ==\n")?;
    file.flush()?;
    Ok(file)
}

pub fn run(execution: &Execution, invocation: &Invocation) -> Result<RunOutput> {
    run_with_context(execution, &ProtectedContext::default(), invocation)
}

pub fn run_with_context(
    execution: &Execution,
    ctx: &ProtectedContext,
    inv: &Invocation,
) -> Result<RunOutput> {
    run_with_context_to_log(execution, ctx, inv, None)
}

/// As [`run_with_context`], and writes `log_path` as `== stdout ==\n…\n== stderr ==\n…`: stdout
/// while the command runs, stderr at its end, also when it timed out.
pub fn run_with_context_to_log(
    execution: &Execution,
    ctx: &ProtectedContext,
    inv: &Invocation,
    log_path: Option<&Path>,
) -> Result<RunOutput> {
    ensure!(!inv.argv.is_empty(), "empty sandbox invocation");
    let mut cmd = match execution.sandbox {
        Sandbox::Custom => custom(execution, inv)?,
        Sandbox::Bwrap => bwrap(execution, ctx, inv)?,
    };
    environment(&mut cmd, execution, inv);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    let timeout = Duration::from_secs(execution.timeout_seconds(&inv.stage));
    let start_log = |path: &Path| start_log(path).with_context(|| path.display().to_string());
    let log = match log_path.map(start_log).transpose() {
        Ok(log) => log,
        Err(e) => {
            // the command runs already, and nothing else would end it
            let _ = terminate(&mut child);
            return Err(e);
        }
    };
    let stdout = drain_to(child.stdout.take().unwrap(), log);
    let stderr = drain_to(child.stderr.take().unwrap(), None);
    let mut pipe = child.stdin.take().unwrap();
    let input = inv.stdin.clone();
    let writer = thread::spawn(move || pipe.write_all(&input));
    let timed_out = loop {
        if child.try_wait()?.is_some()
            && stdout.is_finished()
            && stderr.is_finished()
            && writer.is_finished()
        {
            break false;
        }
        if start.elapsed() >= timeout {
            terminate(&mut child)?;
            break true;
        }
        thread::sleep(POLL);
    };
    if let Err(e) = writer.join().unwrap()
        && !timed_out
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(e.into());
    }
    let exit_code = child.wait()?.code();
    let (stdout, log) = stdout.join().unwrap()?;
    let (stderr, _) = stderr.join().unwrap()?;
    if let Some(mut file) = log {
        file.write_all(b"\n== stderr ==\n")?;
        file.write_all(&stderr)?;
        file.flush()?;
    }
    Ok(RunOutput {
        exit_code,
        stdout,
        stderr,
        timed_out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CmdSpec;

    fn invocation(argv: &[&str]) -> Invocation {
        Invocation {
            stage: Stage::Test,
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: env::current_dir().unwrap(),
            mounts: vec![],
            stdin: vec![],
            env: Default::default(),
        }
    }

    #[test]
    fn minimum_root_and_mount_order() -> Result<()> {
        let mut inv = invocation(&["cc", "a.c"]);
        let mount = |s: &str, writable| Mount {
            source: s.into(),
            target: s.into(),
            writable,
            only: None,
        };
        inv.mounts = vec![
            mount("/src", true),
            mount("/src/locked", false),
            mount("/atlas/base.json", false),
            mount("/atlas/metrics.json", false),
            mount("/atlas/coverage.json", false),
            mount("/bench/before-bin", false),
            mount("/bench/after-bin", false),
        ];
        let root = Root {
            system: vec!["/usr".into()],
            ..Default::default()
        };
        let build = |i: &Invocation| build_bwrap_args(i, &root, &["/usr/bin/p4".into()]);
        let args = build(&inv)?;
        let args: Vec<_> = args.iter().map(|s| s.to_str().unwrap()).collect();
        for flag in ["--unshare-pid", "--unshare-net", "--die-with-parent"] {
            assert!(args.contains(&flag));
        }
        assert!(args.windows(6).any(|w| w
            == [
                "--bind",
                "/src",
                "/src",
                "--ro-bind",
                "/src/locked",
                "/src/locked"
            ]));
        for sidecar in ["/atlas/metrics.json", "/atlas/coverage.json"] {
            assert!(
                args.windows(3)
                    .any(|w| w == ["--ro-bind", sidecar, sidecar]),
                "{sidecar}: {args:?}"
            );
        }
        assert!(
            args.windows(3)
                .any(|w| w == ["--ro-bind", "/dev/null", "/usr/bin/p4"])
        );
        assert!(args.ends_with(&["--", "cc", "a.c"]));
        inv.mounts.swap(0, 1);
        assert!(build(&inv).is_err());
        inv.mounts = vec![mount("/bench/after-bin", true)];
        assert!(build(&inv).is_err());
        inv.mounts = vec![mount("/atlas/metrics.json", true)];
        assert!(build(&inv).is_err());
        let here = env::current_dir()?;
        for tickets in [here.join("tickets"), here.parent().unwrap().to_owned()] {
            let exec = Execution {
                env: [("P4TICKETS".into(), tickets.display().to_string())].into(),
                ..Default::default()
            };
            let protected = protected_paths(&exec, &ProtectedContext::default());
            let err = validate_ro(
                &Stage::Preflight,
                std::slice::from_ref(&here),
                &protected,
                false,
            );
            assert!(err.is_err());
        }
        Ok(())
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str) -> Result<Self> {
            let root = env::temp_dir().join(format!("atlas-sandbox-{tag}-{}", std::process::id()));
            fs::create_dir(&root)?;
            Ok(Self(root))
        }

        fn tool(&self, name: &str) -> Result<PathBuf> {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, "#!/bin/sh\nexit 0\n")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            }
            Ok(path)
        }

        fn bind(&self, source: &str, target: &str) -> Mount {
            Mount {
                source: self.0.join(source),
                target: target.into(),
                writable: false,
                only: None,
            }
        }

        #[cfg(unix)]
        fn link(&self, name: &str, dest: impl AsRef<Path>) -> Result<()> {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            std::os::unix::fs::symlink(dest, path)?;
            Ok(())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn masks(inv: &Invocation, path: &str) -> Result<Vec<PathBuf>> {
        plan_p4_masks(inv, &Root::default(), &[path.into()])
    }

    #[test]
    fn virtual_roots_and_usrmerge() -> Result<()> {
        let root = Root::default();
        use SandboxPathKind::*;
        let f = Fixture::new("usrmerge")?;
        let p4 = f.tool("usr/bin/p4")?;
        let mut inv = invocation(&["cc"]);
        inv.cwd = "/".into();
        inv.stage = Stage::Preflight;
        inv.mounts = vec![f.bind("usr", "/usr"), f.bind("usr/bin", "/bin")];
        let table = MountTable::new(&root, &inv)?;
        for root in ["/", "/tmp", "/home", "/proc", "/dev"] {
            assert_eq!(table.lookup(Path::new(root)), VirtualDir);
            assert_eq!(
                resolve_in_sandbox(&inv.cwd, Path::new(root), &table)?,
                ResolvedInSandbox::Directory(root.into())
            );
        }
        for absent in ["/tmp/p4", "/home/p4", "/dev/p4", "/proc/p4", "/opt"] {
            assert_eq!(table.lookup(Path::new(absent)), Missing);
        }
        assert_eq!(table.lookup(Path::new("/bin/p4")), HostBacked(p4));
        for entry in [
            "/usr/bin/p4",
            "/bin/p4",
            "/tmp/../usr/bin/p4",
            "/home/../bin/p4",
        ] {
            assert_eq!(
                masks(&inv, entry)?,
                [Path::new("/bin/p4"), Path::new("/usr/bin/p4")]
            );
        }
        Ok(())
    }

    #[test]
    fn virtual_ancestors_child_binds_and_stage_working_directory() -> Result<()> {
        let root = Root::default();
        let f = Fixture::new("tools")?;
        f.tool("tools/p4")?;
        fs::create_dir(f.0.join("prepared"))?;
        let mut inv = invocation(&["cc"]);
        inv.cwd = "/tmp/slot".into();
        inv.mounts = vec![
            f.bind("prepared", "/prepared"),
            f.bind("tools", "/tmp/slot/tools"),
            f.bind("tools", "/opt/deep/tools"),
        ];
        let table = MountTable::new(&root, &inv)?;
        for dir in ["/tmp/slot", "/opt", "/opt/deep"] {
            assert_eq!(table.lookup(Path::new(dir)), SandboxPathKind::VirtualDir);
        }
        assert!(masks(&inv, "/prepared/p4")?.is_empty());
        assert!(masks(&inv, "/tmp/absent/../slot/tools/p4")?.is_empty());
        let expected = [
            Path::new("/opt/deep/tools/p4"),
            Path::new("/tmp/slot/tools/p4"),
        ];
        for stage in [Stage::Build, Stage::Profile, Stage::Compare] {
            inv.stage = stage;
            assert_eq!(masks(&inv, "tools/p4")?, expected);
            assert_eq!(masks(&inv, "/opt/deep/tools/p4")?, expected);
        }
        Ok(())
    }

    #[test]
    fn single_file_binds_keep_exact_names_and_shadow_earlier_layers() -> Result<()> {
        let root = Root::default();
        let f = Fixture::new("files")?;
        let source = f.tool("bin/tool")?;
        f.tool("other")?;
        let mut inv = invocation(&["cc"]);
        inv.cwd = "/a".into();
        inv.mounts.push(f.bind("bin/tool", "/a/p4"));
        let table = MountTable::new(&root, &inv)?;
        let SandboxPathKind::HostBacked(host) = table.lookup(Path::new("/a/p4")) else {
            panic!("single file must be host-backed")
        };
        assert_eq!(host.as_os_str(), source.as_os_str());
        assert_eq!(masks(&inv, "p4")?[0].as_os_str(), "/a/p4");
        inv.mounts.push(f.bind("bin/tool", "/b/p4"));
        let both = masks(&inv, "p4")?;
        assert_eq!(
            both.iter().map(|p| p.as_os_str()).collect::<Vec<_>>(),
            ["/a/p4", "/b/p4"]
        );
        inv.mounts
            .extend([f.bind("bin", "/c"), f.bind("other", "/c/tool")]);
        let table = MountTable::new(&root, &inv)?;
        assert_eq!(
            table.lookup(Path::new("/c/tool")),
            SandboxPathKind::HostBacked(f.0.join("other"))
        );
        assert_eq!(table.sandbox_visible_targets(&source.canonicalize()?), both);
        Ok(())
    }

    #[test]
    fn stage_policy_and_home_shape_the_root_in_order() -> Result<()> {
        let mut inv = invocation(&["cc"]);
        inv.mounts = vec![Mount {
            source: "/src".into(),
            target: "/src".into(),
            writable: true,
            only: None,
        }];
        for (home, kind) in [("/home/u", "--dir"), ("/data/u", "--tmpfs")] {
            let root = Root {
                network: true,
                system: vec!["/usr".into()],
                home: Some(home.into()),
                readonly: vec!["/opt".into()],
            };
            let args = build_bwrap_args(&inv, &root, &["/opt/p4".into()])?;
            let args: Vec<_> = args.iter().map(|s| s.to_str().unwrap()).collect();
            let want = format!(
                "--unshare-pid --die-with-parent --ro-bind /usr /usr --dev /dev --proc /proc \
                 --tmpfs /tmp --tmpfs /home {kind} {home} --ro-bind /opt /opt --bind /src /src \
                 --ro-bind /dev/null /opt/p4 --chdir"
            );
            assert!(args.join(" ").starts_with(&want), "{args:?}");
        }
        let mut exec: Execution =
            toml::from_str("[stage.agent]\nnetwork = true\n[stage.index]\nro_paths = ['/x']")?;
        assert!(Stage::Agent.policy(&exec).unwrap().network);
        assert!(!Stage::Index.policy(&exec).unwrap().network);
        assert!(Stage::Build.policy(&exec).is_none() && Stage::Preflight.policy(&exec).is_none());
        for (home, kept) in [
            ("/home/u", true),
            ("/home", false),
            ("/", false),
            ("u", false),
        ] {
            exec.env.insert("HOME".into(), home.into());
            assert_eq!(sandbox_home(&exec, &inv).is_some(), kept, "{home}");
        }
        Ok(())
    }

    #[test]
    fn tmpfs_home_hides_earlier_binds_but_not_later_ones() -> Result<()> {
        use SandboxPathKind::*;
        let inv = invocation(&["cc"]);
        #[cfg(unix)]
        {
            let root = Root {
                system: vec!["/usr".into()],
                home: Some("/usr/bin".into()),
                readonly: vec!["/usr/bin/env".into()],
                ..Default::default()
            };
            let table = MountTable::new(&root, &inv)?;
            for (path, want) in [
                ("/usr/lib", HostBacked("/usr/lib".into())),
                ("/usr/bin", VirtualDir),
                ("/usr/bin/sh", Missing),
                ("/usr/bin/env", HostBacked("/usr/bin/env".into())),
            ] {
                assert_eq!(table.lookup(Path::new(path)), want, "{path}");
            }
        }
        let root = Root {
            home: Some("/home/u".into()),
            ..Default::default()
        };
        let table = MountTable::new(&root, &inv)?;
        assert_eq!(table.lookup(Path::new("/home/u")), VirtualDir);
        assert_eq!(table.lookup(Path::new("/home/u/x")), Missing);
        Ok(())
    }

    #[test]
    fn ro_paths_name_the_protected_rule_and_stages_may_use_home_subfolders() -> Result<()> {
        let f = Fixture::new("protected")?;
        for dir in [
            "home/sub",
            "home/repo/src",
            "prepared",
            "state/runs/1/private",
            "free",
        ] {
            fs::create_dir_all(f.0.join(dir))?;
        }
        fs::write(f.0.join("tickets"), "")?;
        let at = |p: &str| f.0.join(p);
        let exec = Execution {
            env: [
                ("HOME".into(), at("home").display().to_string()),
                ("P4TICKETS".into(), at("tickets").display().to_string()),
            ]
            .into(),
            ..Default::default()
        };
        let ctx = ProtectedContext {
            original: at("home/repo"),
            prepared_dir: Some(at("prepared")),
            runs_dir: at("state/runs"),
            extra_private: Some(at("state/runs/1/private")),
            memory_file: Some(at("lessons/rsi-memory.jsonl")),
        };
        fs::create_dir_all(at("lessons/other"))?;
        fs::write(at("lessons/rsi-memory.jsonl"), "")?;
        // The host's own HOME also holds the temporary folder on Windows.
        let mut protected = protected_paths(&exec, &ctx);
        protected.retain(|p| p.raw.starts_with(&f.0));
        for (path, global, stage) in [
            ("free", None, None),
            ("home/sub", Some("HOME"), None),
            ("home", Some("HOME"), Some("HOME")),
            ("home/repo", Some("original"), Some("original")),
            ("home/repo/src", Some("original"), Some("original")),
            ("prepared", Some("prepared"), Some("prepared")),
            ("state", Some("runs"), Some("runs")),
            ("state/runs/1/private", Some("private"), Some("private")),
            ("tickets", Some("P4TICKETS"), Some("P4TICKETS")),
            (
                "lessons/rsi-memory.jsonl",
                Some("memory_file"),
                Some("memory_file"),
            ),
            ("lessons", Some("memory_file"), Some("memory_file")),
            ("lessons/other", None, None),
        ] {
            for (allow_home, want) in [(false, global), (true, stage)] {
                let result = validate_ro(&Stage::Agent, &[at(path)], &protected, allow_home);
                let rule = result.as_ref().err().and_then(|e| e.protected_rule);
                assert_eq!(rule, want, "{path} {allow_home}");
                if let Err(e) = result {
                    assert_eq!(e.code, "sandbox_ro_path_protected");
                    let json = serde_json::to_value(&e)?;
                    assert_eq!(json["protectedRule"], want.unwrap());
                    assert_eq!(json["path"], at(path).display().to_string());
                    assert_eq!(json["stage"], "agent");
                    let hint = e.fix.contains("[execution.stage.agent].ro_paths");
                    assert_eq!(hint, want == Some("HOME"));
                }
            }
        }
        // A cache folder that does not exist yet is checked the same way.
        let check = |p: &str| {
            validate_path_against_protected(&Stage::Index, &at(p), &protected, true)
                .err()
                .and_then(|e| e.protected_rule)
        };
        assert_eq!(check("home/cache-pch"), None);
        assert_eq!(check("home/.p4tickets"), Some("p4_credential"));
        assert_eq!(check("free/../prepared/cache"), Some("prepared"));
        for (path, code) in [
            (PathBuf::from("relative"), "sandbox_ro_path_invalid"),
            (at("absent"), "sandbox_ro_path_missing"),
        ] {
            let err = validate_ro(&Stage::Preflight, &[path], &protected, false).unwrap_err();
            assert_eq!((err.code, err.path.is_some()), (code, true));
            assert!(serde_json::to_value(&err)?.get("protectedRule").is_none());
        }
        Ok(())
    }

    #[test]
    fn ro_scan_rejects_nested_credentials_and_finds_p4_off_path() -> Result<()> {
        let f = Fixture::new("scan")?;
        let nested = f.tool("tools/bin/p4")?;
        let single = f.tool("single/p4")?;
        f.tool("tools/lib/p4/readme")?;
        let scan = |paths: &[PathBuf]| check_ro(&Stage::Build, paths, &[], true);
        let paths = [f.0.join("tools"), single.clone()];
        let mut found = scan(&paths)?;
        found.sort();
        assert_eq!(found, [single, nested]);
        for name in P4_CREDENTIALS {
            let file = f.0.join("tools/deep").join(name);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(&file, "")?;
            for path in [&paths[0], &file] {
                let err = scan(std::slice::from_ref(path)).unwrap_err();
                assert_eq!(err.protected_rule, Some("p4_credential"));
                assert_eq!(err.path.map(PathBuf::from).as_ref(), Some(&file));
            }
            fs::remove_file(file)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn ro_scan_checks_link_targets_and_ends_on_loops() -> Result<()> {
        let f = Fixture::new("scan-links")?;
        f.tool("real/p4")?;
        f.tool("real/client")?;
        f.link("tools/loop", "../tools")?;
        f.link("tools/perforce", "../real/p4")?;
        f.link("entry", "real/p4")?;
        f.link("dir", "real")?;
        let at = |p: &str| f.0.join(p);
        let protected = [ProtectedPath {
            rule: "original",
            raw: at("repo"),
            real: real_path(&at("repo")),
        }];
        let scan = |p: &str| check_ro(&Stage::Agent, &[at(p)], &protected, true);
        assert_eq!(scan("tools")?, [at("tools/perforce")]);
        assert_eq!(scan("entry")?, [at("entry")]);
        assert_eq!(scan("dir")?, [at("dir/p4")]);
        // The p4 behind the renamed bind source is masked under its new name.
        let root = Root {
            readonly: vec![at("entry")],
            ..Default::default()
        };
        assert_eq!(
            plan_p4_masks(&invocation(&["cc"]), &root, &scan("entry")?)?,
            [at("entry")]
        );
        fs::create_dir(at("repo"))?;
        f.link("tools/alias", "../repo")?;
        let err = scan("tools").unwrap_err();
        assert_eq!(err.protected_rule, Some("original"));
        assert_eq!(err.path, Some(at("tools/alias").display().to_string()));
        fs::remove_file(at("tools/alias"))?;
        f.tool("real/.p4config")?;
        f.link("tools/config", "../real/.p4config")?;
        assert_eq!(
            scan("tools").unwrap_err().protected_rule,
            Some("p4_credential")
        );
        Ok(())
    }

    #[test]
    fn custom_wrapper_and_environment_name_the_stage() -> Result<()> {
        let exec = Execution {
            sandbox: Sandbox::Custom,
            sandbox_cmd: Some(CmdSpec::Args(vec!["wrap".into(), "--stage={stage}".into()])),
            env: [("ATLAS_SANDBOX_STAGE".into(), "forged".into())].into(),
            ..Default::default()
        };
        for (stage, name) in [(Stage::Generate, "generate"), (Stage::Index, "index")] {
            let mut inv = invocation(&["cc"]);
            assert_eq!(serde_json::to_value(&stage)?, name);
            inv.stage = stage;
            let mut cmd = custom(&exec, &inv)?;
            environment(&mut cmd, &exec, &inv);
            assert_eq!(cmd.get_args().next().unwrap(), &*format!("--stage={name}"));
            let env = cmd.get_envs().find(|(k, _)| *k == "ATLAS_SANDBOX_STAGE");
            assert_eq!(env.unwrap().1.unwrap(), name);
        }
        Ok(())
    }

    #[cfg(unix)]
    fn linked_tools(f: &Fixture) -> Result<Vec<Mount>> {
        f.tool("tools/native/client")?;
        f.tool("external/bin/p4")?;
        f.tool("external/p4")?;
        f.tool("hidden/p4")?;
        f.link("tools/internal/p4", "../native/client")?;
        f.link("tools/absolute/p4", "/tools/native/client")?;
        f.link("tools/relative/p4", "../../external/p4")?;
        f.link("tools/direct/p4", "/external/p4")?;
        f.link("tools/middle", "/external/bin")?;
        f.link("tools/multi/p4", "/external/hop")?;
        f.link("external/hop", "bin/p4")?;
        f.link("tools/outside/p4", "../../hidden/p4")?;
        f.link("tools/hidden", f.0.join("hidden"))?;
        f.link("tools/chain/p4", "../hidden/p4")?;
        f.link("tools/dangling/p4", "gone")?;
        Ok(vec![
            f.bind("tools", "/tools"),
            f.bind("external", "/external"),
        ])
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_resolve_each_component_in_the_sandbox_before_parent_dirs() -> Result<()> {
        let f = Fixture::new("links")?;
        let mut inv = invocation(&["cc"]);
        inv.cwd = "/tools".into();
        inv.mounts = linked_tools(&f)?;
        for (path, dest) in [
            ("internal/p4", "/tools/native/client"),
            ("absolute/p4", "/tools/native/client"),
            ("direct/p4", "/external/p4"),
            ("relative/p4", "/external/p4"),
            ("middle/p4", "/external/bin/p4"),
            ("middle/../p4", "/external/p4"),
            ("multi/p4", "/external/bin/p4"),
        ] {
            assert_eq!(masks(&inv, path)?, [Path::new(dest)], "{path}");
        }
        inv.cwd = "/tools/middle".into();
        assert_eq!(masks(&inv, "../p4")?, [Path::new("/external/p4")]);
        for name in ["outside", "hidden", "chain", "dangling"] {
            let path = format!("/tools/{name}/p4");
            assert!(masks(&inv, &path)?.is_empty(), "{path}");
        }
        fs::write(f.0.join("tools/p4"), "no execute bit")?;
        assert!(masks(&inv, "/tools/p4")?.is_empty());
        assert!(masks(&inv, "/tools/native")?.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn bind_source_links_follow_the_host_before_entering_the_sandbox() -> Result<()> {
        let f = Fixture::new("source")?;
        f.tool("bin/p4")?;
        f.link("dir-link", "bin")?;
        f.link("file-link", "bin/p4")?;
        let mut inv = invocation(&["cc"]);
        inv.cwd = "/".into();
        inv.mounts = vec![f.bind("dir-link", "/tools"), f.bind("file-link", "/a/p4")];
        for path in ["/tools/p4", "/a/p4"] {
            assert_eq!(
                masks(&inv, path)?,
                [Path::new("/a/p4"), Path::new("/tools/p4")]
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loop_and_hop_limit_report_the_invocation_stage() -> Result<()> {
        let f = Fixture::new("loop")?;
        f.tool("40")?;
        for i in 0..40 {
            f.link(&i.to_string(), (i + 1).to_string())?;
        }
        f.link("long", "0")?;
        f.link("loop", "loop")?;
        let mut inv = invocation(&["cc"]);
        inv.stage = Stage::Build;
        inv.cwd = "/tools".into();
        inv.mounts.push(f.bind(".", "/tools"));
        assert_eq!(masks(&inv, "0")?, [Path::new("/tools/40")]);
        for name in ["loop", "long"] {
            let err = masks(&inv, name).unwrap_err();
            let error = err.downcast_ref::<SandboxError>().unwrap();
            assert_eq!(error.code, "p4_isolation_failed");
            assert_eq!(error.stage, "build");
            assert_eq!(error.path_kind, Some("symlink"));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn inaccessible_path_is_unmaskable() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("denied")?;
        let file = f.tool("private/p4")?;
        let dir = file.parent().unwrap();
        let mut inv = invocation(&["cc"]);
        inv.mounts.push(f.bind(".", "/tools"));
        let permissions = dir.metadata()?.permissions();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o000))?;
        let denied = file
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied);
        let result = masks(&inv, "/tools/private/p4");
        fs::set_permissions(dir, permissions)?;
        if denied {
            let err = result.unwrap_err();
            let error = err.downcast_ref::<SandboxError>().unwrap();
            assert_eq!(error.code, "p4_isolation_failed");
            assert_eq!(error.path_kind, Some("unmaskable"));
            assert_eq!(error.path.as_deref(), Some("/tools/private/p4"));
        } else {
            // A privileged test runner can still read the file.
            assert_eq!(result?, [Path::new("/tools/private/p4")]);
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn preflight_checks_literal_candidates_and_empty_path_entries() -> Result<()> {
        let f = Fixture::new("check")?;
        f.tool("p4")?;
        f.tool("tools * [$]/p4")?;
        let check = |path: &str, args: &[&str]| {
            Command::new("/bin/sh")
                .args(["-c", CHECK_P4, "_"])
                .args(args)
                .current_dir(&f.0)
                .env("PATH", path)
                .output()
        };
        for path in ["", ":missing", "missing::none", "missing:", "tools * [$]"] {
            assert_eq!(check(path, &[])?.status.code(), Some(97), "{path}");
        }
        let out = check("missing", &["tools * [$]/p4", "missing"])?;
        assert_eq!(out.status.code(), Some(97));
        assert_eq!(out.stdout, b"tools * [$]/p4");
        let err = verify_preflight(&RunOutput {
            exit_code: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
            timed_out: false,
        })
        .unwrap_err();
        let error = err.downcast_ref::<SandboxError>().unwrap();
        assert_eq!(error.code, "p4_isolation_failed");
        assert_eq!(error.stage, "preflight");
        assert_eq!(error.path.as_deref(), Some("tools * [$]/p4"));
        assert_eq!(error.path_kind, Some("file"));
        assert!(
            check("tools*", &[".", "*/p4", "$(exit 99)"])?
                .status
                .success()
        );
        Ok(())
    }

    #[test]
    fn executables_and_interpreters_resolve_inside_the_sandbox() -> Result<()> {
        let f = Fixture::new("exec-check")?;
        let run = f.tool("tools/run")?;
        f.tool("tools/env")?;
        f.tool("tools/sh")?;
        let outside = f.tool("outside/run")?;
        let guarded = f.tool("repo/run")?;
        fs::write(&outside, "#!/tools/sh\n")?;
        let exec = Execution::default();
        let ctx = ProtectedContext {
            original: f.0.join("repo"),
            ..Default::default()
        };
        let mut inv = invocation(&["run"]);
        inv.cwd = "/tools".into();
        inv.mounts = vec![f.bind("tools", "/tools")];
        inv.env.insert("PATH".into(), "/tools".into());
        let check = |exe: &Path| verify_executable_in_sandbox(&exec, &ctx, &inv, exe);
        let error = |exe: &Path| {
            let err = check(exe).err().unwrap();
            for text in [&err.reason, &err.fix] {
                assert!(
                    !text.contains("/tools") && !text.contains("exec-check"),
                    "{text}"
                );
            }
            (err.code, err.path.unwrap())
        };
        // A binary, CRLF, padding, env options and what only env itself can decide.
        for head in [
            "\u{7f}ELF",
            "#!/tools/sh",
            "#! \t/tools/sh\t-e\r\n",
            "#!/tools/env sh\n",
            "#!/tools/env -S -i -u HOME A=b sh -e\n",
            "#!/tools/env -Ssh -e\n",
            "#!/tools/env -S PATH=/x gone\n",
            "#!/tools/env -S \"gone\"\n",
        ] {
            fs::write(&run, head)?;
            for exe in ["run", "./run", "/tools/run", "/tmp/../tools/run"] {
                let ok = check(Path::new(exe)).map_err(|e| anyhow::anyhow!("{head:?} {e}"))?;
                assert!(!ok.needs_auto_bind, "{exe}");
                assert_eq!(ok.resolved_sandbox_path, Path::new("/tools/run"));
            }
        }
        for (head, path) in [
            ("#!/opt/py\n", "/opt"),
            ("#!/tools/gone -x\n", "/tools/gone"),
            ("#!/tools\n", "/tools"),
            ("#!/tools/env gone\n", "gone"),
            ("#!/tools/env -S -i A=b gone sh\n", "gone"),
            ("#!/tools/env /tools/gone\n", "/tools/gone"),
        ] {
            fs::write(&run, head)?;
            let (code, at) = error(Path::new("run"));
            assert_eq!(code, "sandbox_interpreter_unreachable", "{head}");
            assert_eq!(Path::new(&at), Path::new(path), "{head}");
        }
        for (exe, code) in [
            (Path::new("gone"), "sandbox_executable_not_found"),
            (Path::new("/tools/gone"), "sandbox_executable_unreachable"),
            (Path::new("/tools"), "sandbox_executable_not_executable"),
            (&f.0.join("gone"), "sandbox_executable_not_found"),
            (&f.0, "sandbox_executable_not_executable"),
            (&guarded, "sandbox_ro_path_protected"),
        ] {
            let (found, at) = error(exe);
            assert_eq!((found, Path::new(&at)), (code, exe));
        }
        let ok = check(&outside)?;
        assert!(ok.needs_auto_bind);
        assert_eq!(ok.resolved_sandbox_path, outside);
        fs::write(&outside, "#!/opt/py\n")?;
        assert_eq!(error(&outside).0, "sandbox_interpreter_unreachable");
        assert!(needs_auto_bind(&exec, &inv, &outside)?);
        assert!(!needs_auto_bind(&exec, &inv, Path::new("/tools/run"))?);
        for (cwd, want) in [("/tools", true), ("/tools/run", false), ("/gone", false)] {
            inv.cwd = cwd.into();
            assert_eq!(preview_cwd_is_dir(&exec, &inv)?, want, "{cwd}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn executable_links_follow_the_sandbox_inside_a_mount_and_the_host_outside() -> Result<()> {
        let f = Fixture::new("exec-links")?;
        fs::write(f.tool("outside/run")?, "#!/tools/sh\n")?;
        f.tool("tools/sh")?;
        f.link("tools/leaves", "/outside/run")?;
        f.link("tools/stays", "sh")?;
        f.link("single", "outside/run")?;
        fs::write(f.0.join("tools/plain"), "")?;
        let mut inv = invocation(&["run"]);
        inv.cwd = "/tools".into();
        inv.mounts = vec![f.bind("tools", "/tools"), f.bind("single", "/bound/run")];
        let check = |exe: &Path| {
            verify_executable_in_sandbox(
                &Execution::default(),
                &ProtectedContext::default(),
                &inv,
                exe,
            )
        };
        let err = check(Path::new("/tools/leaves")).err().unwrap();
        assert_eq!(err.code, "sandbox_executable_unreachable");
        assert_eq!(err.path.as_deref(), Some("/outside"));
        let err = check(Path::new("/tools/plain")).err().unwrap();
        assert_eq!(err.code, "sandbox_executable_not_executable");
        assert_eq!(
            check(Path::new("./stays"))?.resolved_sandbox_path,
            Path::new("/tools/sh")
        );
        for (exe, bind) in [
            (Path::new("/bin/sh"), false),
            (Path::new("/bound/run"), false),
            (&f.0.join("single"), true),
        ] {
            assert_eq!(check(exe)?.needs_auto_bind, bind);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bwrap_checks_the_program_against_the_final_mounts() -> Result<()> {
        let f = Fixture::new("exec-final")?;
        let tool = f.tool("run")?;
        for (exe, code) in [
            (tool.to_str().unwrap(), "sandbox_executable_unreachable"),
            ("atlas-no-such-tool", "sandbox_executable_not_found"),
        ] {
            let mut inv = invocation(&[exe]);
            inv.env.insert("PATH".into(), "/usr/bin".into());
            let err = run(&Execution::default(), &inv).unwrap_err();
            assert_eq!(err.downcast_ref::<SandboxError>().unwrap().code, code);
        }
        Ok(())
    }

    #[test]
    fn output_tail_gives_stderr_the_budget_first() {
        let tail = |stderr: &str, stdout: &str| {
            format_output_tail(&RunOutput {
                exit_code: Some(3),
                stdout: stdout.into(),
                stderr: stderr.into(),
                timed_out: false,
            })
        };
        assert_eq!(tail("", ""), "exit=Some(3)");
        assert_eq!(tail("e\n", "o"), "exit=Some(3)\nstderr:\ne\nstdout:\no");
        let long = "한".repeat(OUTPUT_TAIL_CHARS - 1);
        assert_eq!(
            tail(&long, "abc"),
            format!("exit=Some(3)\nstderr:\n{long}\nstdout:\n...(truncated)\nc")
        );
        assert_eq!(
            tail(&format!("x한{long}"), "abc"),
            format!("exit=Some(3)\nstderr:\n...(truncated)\n한{long}\nstdout:\n...(truncated)\n")
        );
    }

    fn custom_execution() -> Execution {
        #[cfg(windows)]
        let args = ["cmd.exe", "/D", "/C"];
        #[cfg(not(windows))]
        let args = ["/bin/sh", "-c"];
        Execution {
            sandbox: Sandbox::Custom,
            sandbox_cmd: Some(CmdSpec::Args(args.into_iter().map(String::from).collect())),
            command_timeout_seconds: 5,
            ..Default::default()
        }
    }
    #[test]
    fn custom_env_and_pipes() -> Result<()> {
        let mut exec = custom_execution();
        exec.env.insert("P4USER".into(), "blocked".into());
        exec.env.insert("ATLAS_TEST".into(), "first".into());
        preflight(&exec, Path::new("."))?;
        #[cfg(windows)]
        let mut inv = invocation(&["set"]);
        #[cfg(not(windows))]
        let mut inv = invocation(&["cat; env; echo error >&2"]);
        inv.env.insert("p4secret".into(), "blocked".into());
        inv.env.insert("P4PORT".into(), "blocked".into());
        inv.env.insert("ATLAS_TEST".into(), "last".into());
        inv.stdin = b"payload\n".to_vec();
        let out = run(&exec, &inv)?;
        assert_eq!(out.exit_code, Some(0));
        assert!(!out.timed_out);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("ATLAS_TEST=last"));
        assert_eq!(
            text.lines()
                .filter(|l| l.to_ascii_uppercase().starts_with("P4"))
                .count(),
            4
        );
        for kv in [
            "P4CONFIG=__atlas_harness_disabled__",
            "P4PORT=disabled:0",
            "P4CLIENT=__disabled__",
            "P4TICKETS=/nonexistent",
        ] {
            assert!(text.lines().any(|l| l == kv));
        }
        #[cfg(unix)]
        {
            assert!(text.starts_with("payload\n"));
            assert_eq!(out.stderr, b"error\n");
        }
        exec.sandbox_cmd = Some(CmdSpec::Args(vec![]));
        let err = preflight(&exec, Path::new(".")).unwrap_err();
        let error = err.downcast_ref::<SandboxError>().unwrap();
        assert_eq!(error.code, "sandbox_preflight_failed");
        assert_eq!(error.stage, "preflight");
        Ok(())
    }
    #[test]
    fn timeout_reaps_tree_with_blocked_stdin() -> Result<()> {
        let mut exec = custom_execution();
        exec.command_timeout_seconds = 1;
        #[cfg(windows)]
        let mut inv = invocation(&["ping", "-n", "30", "127.0.0.1"]);
        #[cfg(not(windows))]
        let mut inv = invocation(&["trap '' TERM; sleep 30 & wait"]);
        inv.stdin = vec![1; 1024 * 1024];
        let start = Instant::now();
        let out = run(&exec, &inv)?;
        assert!(out.timed_out);
        assert!(start.elapsed() < Duration::from_secs(12));
        Ok(())
    }

    #[test]
    fn the_agent_stage_has_its_own_timeout() -> Result<()> {
        let mut exec = custom_execution();
        exec.agent_timeout_seconds = Some(1);
        #[cfg(windows)]
        let two_seconds = "ping -n 3 127.0.0.1 >NUL";
        #[cfg(not(windows))]
        let two_seconds = "sleep 2";
        let run_as = |exec: &Execution, stage| {
            let mut inv = invocation(&[two_seconds]);
            inv.stage = stage;
            run(exec, &inv)
        };
        assert!(run_as(&exec, Stage::Agent)?.timed_out);
        let out = run_as(&exec, Stage::Test)?;
        assert_eq!((out.timed_out, out.exit_code), (false, Some(0)));
        // without one it is that of every command
        exec.agent_timeout_seconds = None;
        assert!(!run_as(&exec, Stage::Agent)?.timed_out);
        Ok(())
    }

    #[test]
    fn a_log_has_the_output_of_a_command_that_ends_or_is_killed() -> Result<()> {
        let dir = env::temp_dir().join(format!("atlas-sandbox-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut exec = custom_execution();
        exec.command_timeout_seconds = 1;
        #[cfg(windows)]
        let (print, wait) = ("echo partial& echo oops>&2", "& ping -n 30 127.0.0.1 >NUL");
        #[cfg(not(windows))]
        let (print, wait) = ("echo partial; echo oops >&2", "; sleep 30");
        for (name, script, timed_out) in [
            ("ended/agent.log", print.to_owned(), false),
            ("killed/agent.log", format!("{print}{wait}"), true),
        ] {
            let log = dir.join(name);
            let inv = invocation(&[&script]);
            let ctx = ProtectedContext::default();
            let out = run_with_context_to_log(&exec, &ctx, &inv, Some(&log))?;
            assert_eq!(out.timed_out, timed_out);
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
            assert_eq!(text(&out.stdout), "partial");
            assert_eq!(text(&out.stderr), "oops");
            let parts: [&[u8]; 4] = [
                b"== stdout ==\n",
                &out.stdout,
                b"\n== stderr ==\n",
                &out.stderr,
            ];
            assert_eq!(fs::read(&log)?, parts.concat(), "{name}");
        }
        // a log that cannot be made ends the command it was for
        #[cfg(windows)]
        let late = "ping -n 2 127.0.0.1 >NUL& echo late>marker";
        #[cfg(not(windows))]
        let late = "sleep 1; echo late >marker";
        let mut inv = invocation(&[late]);
        inv.cwd = dir.clone();
        let ctx = ProtectedContext::default();
        let taken = dir.join("ended/agent.log/below");
        assert!(run_with_context_to_log(&exec, &ctx, &inv, Some(&taken)).is_err());
        thread::sleep(Duration::from_millis(2500));
        assert!(!dir.join("marker").exists());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires working unprivileged bwrap namespaces"]
    fn real_bwrap() -> Result<()> {
        let exec = Execution {
            command_timeout_seconds: 10,
            ..Default::default()
        };
        let original = env::current_dir()?;
        preflight(&exec, &original)?;
        let f = Fixture::new("real")?;
        let links = linked_tools(&f)?;
        fs::copy("/bin/true", f.0.join("tools/p4"))?;
        f.link("tools/merged/p4", "/usr/bin/true")?;
        f.tool("single")?;
        let check = |stage, mounts, path: &str, masked: &[&str]| -> Result<()> {
            let mut inv = invocation(&[
                "/bin/sh",
                "-c",
                r#"
                set -e
                test ! -e "$1"
                test ! -e "$HOME/.p4tickets"
                test "$P4PORT" = disabled:0
                shift
                if [ "$#" = 0 ]; then
                    test -L "$PATH/p4" || test -L "$PATH"
                    test ! -e "$PATH/p4"
                else
                    test ! -x "$PATH/p4"
                    for p in "$@"; do
                        test -c "$p" && test ! -x "$p" || { echo "unmasked $p" >&2; exit 1; }
                    done
                fi"#,
                "sh",
                original.to_str().unwrap(),
            ]);
            inv.stage = stage;
            inv.cwd = "/tmp".into();
            inv.mounts = mounts;
            inv.env.insert("PATH".into(), path.into());
            inv.argv.extend(masked.iter().map(|s| s.to_string()));
            let out = run(&exec, &inv)?;
            assert_eq!(
                out.exit_code,
                Some(0),
                "{:?} {path}: {}",
                inv.stage,
                String::from_utf8_lossy(&out.stderr)
            );
            Ok(())
        };
        check(Stage::Agent, links, "/tools", &["/tools/p4"])?;
        let tools = || vec![f.bind("tools", "/tools"), f.bind("external", "/external")];
        for (stage, path, target) in [
            (Stage::Generate, "/tools/internal", "/tools/native/client"),
            (Stage::Cdb, "/tools/middle", "/external/bin/p4"),
            (Stage::Build, "/tools/middle/..", "/external/p4"),
            (Stage::Test, "/tools/multi", "/external/bin/p4"),
            (Stage::Measure, "/tools/relative", "/external/p4"),
        ] {
            check(stage, tools(), path, &[target])?;
        }
        for path in [
            "/tools/dangling",
            "/tools/outside",
            "/tools/hidden",
            "/tools/chain",
        ] {
            check(Stage::Test, tools(), path, &[])?;
        }
        let mut merged = vec!["/usr/bin/true"];
        if Path::new("/bin").canonicalize()? == Path::new("/usr/bin").canonicalize()? {
            merged.push("/bin/true");
        }
        check(Stage::Build, tools(), "/tools/merged", &merged)?;
        check(
            Stage::Profile,
            vec![f.bind("single", "/a/p4")],
            "/a",
            &["/a/p4"],
        )?;
        check(
            Stage::Compare,
            vec![f.bind("single", "/a/p4"), f.bind("single", "/b/p4")],
            "/a",
            &["/a/p4", "/b/p4"],
        )?;
        f.link("tool-link", "single")?;
        check(
            Stage::Build,
            vec![f.bind("tool-link", "/a/p4")],
            "/a",
            &["/a/p4"],
        )?;
        for path in ["slot/tools", "/opt/deep/tools"] {
            check(
                Stage::Build,
                vec![
                    f.bind("tools", "/tmp/slot/tools"),
                    f.bind("tools", "/opt/deep/tools"),
                ],
                path,
                &["/tmp/slot/tools/p4", "/opt/deep/tools/p4"],
            )?;
        }
        let mut with_tools = exec;
        with_tools.ro_paths.push(f.0.join("tools"));
        with_tools.env.insert(
            "PATH".into(),
            f.0.join("tools/internal").display().to_string(),
        );
        preflight(&with_tools, &original)?;

        // Only the agent stage gets the network and the folder below HOME.
        f.tool("home/.sub/bin/p4")?;
        fs::write(f.0.join("home/secret"), "")?;
        let home = f.0.join("home");
        let mut staged = Execution {
            command_timeout_seconds: 10,
            env: [("HOME".into(), home.display().to_string())].into(),
            ..Default::default()
        };
        let policy = StageSandboxPolicy {
            network: true,
            ro_paths: vec![home.join(".sub")],
        };
        staged.stage.insert(StageName::Agent, policy);
        preflight(&staged, &original)?;
        let host_net = fs::read_link("/proc/self/ns/net")?;
        for (stage, open) in [(Stage::Agent, true), (Stage::Build, false)] {
            let mut inv = invocation(&[
                "/bin/sh",
                "-c",
                r#"test -d "$HOME" && test ! -e "$HOME/secret" || exit 9
                readlink /proc/self/ns/net; echo "$ATLAS_SANDBOX_STAGE"
                test -c "$HOME/.sub/bin/p4" && echo masked; test -e "$HOME/.sub" || echo absent"#,
            ]);
            inv.cwd = "/tmp".into();
            inv.stage = stage;
            let out = run(&staged, &inv)?;
            let text = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<_> = text.lines().collect();
            assert_eq!(out.exit_code, Some(0), "{out:?}");
            assert_eq!(Path::new(lines[0]) == host_net, open);
            let want = if open {
                ["agent", "masked"]
            } else {
                ["build", "absent"]
            };
            assert_eq!(lines[1..], want);
        }
        fs::write(home.join(".sub/.p4config"), "")?;
        let err = preflight(&staged, &original).unwrap_err();
        let error = err.downcast_ref::<SandboxError>().unwrap();
        assert_eq!(error.protected_rule, Some("p4_credential"));
        assert_eq!(error.stage, "agent");
        Ok(())
    }

    #[test]
    fn check_corpus_blocks_uppercase_p4_credentials() {
        let dir = std::env::temp_dir().join(format!("atlas-corpus-case-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let original = dir.join("orig");
        let corpus = dir.join("corpus");
        fs::create_dir_all(&original).unwrap();
        fs::create_dir_all(&corpus).unwrap();
        fs::write(corpus.join(".P4TICKETS"), "ticket").unwrap();
        let ctx = ProtectedContext {
            original: original.clone(),
            ..Default::default()
        };
        let err = check_corpus(&Execution::default(), &ctx, &original, &corpus).unwrap_err();
        assert_eq!(err.protected_rule, Some("p4_credential"));
        let _ = fs::remove_dir_all(&dir);
    }
}
