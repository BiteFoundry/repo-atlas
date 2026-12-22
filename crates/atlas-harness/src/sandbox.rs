use crate::config::{Execution, Sandbox};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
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
    Build,
    Test,
    Measure,
    Profile,
    Compare,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mount {
    pub source: PathBuf,
    pub target: PathBuf,
    pub writable: bool,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxError {
    pub code: &'static str,
    pub stage: String,
    pub path: Option<String>,
    pub path_kind: Option<&'static str>,
    pub reason: String,
    pub fix: String,
}

impl SandboxError {
    fn new(stage: &Stage, code: &'static str, reason: &'static str, fix: &'static str) -> Self {
        Self {
            code,
            stage: format!("{stage:?}").to_ascii_lowercase(),
            path: None,
            path_kind: None,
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
    "/etc/ca-certificates",
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/passwd",
    "/etc/group",
];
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

fn validate_ro(paths: &[PathBuf], protected: &[PathBuf]) -> Result<()> {
    for path in paths {
        ensure!(
            path.is_absolute(),
            "ro_paths must be absolute: {}",
            path.display()
        );
        let real = path
            .canonicalize()
            .with_context(|| path.display().to_string())?;
        for p in protected {
            let other = p.canonicalize().unwrap_or(std::path::absolute(p)?);
            ensure!(
                !real.starts_with(&other)
                    && !other.starts_with(&real)
                    && !path.starts_with(p)
                    && !p.starts_with(path),
                "ro_paths {} overlaps protected {}",
                path.display(),
                p.display()
            );
        }
    }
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
    check_sandbox(execution, original).map_err(|err| {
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

fn check_sandbox(execution: &Execution, original: &Path) -> Result<()> {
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
    validate_ro(&execution.ro_paths, &[original.to_owned()])?;
    let out = run(
        execution,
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

fn build_bwrap_args(
    inv: &Invocation,
    readonly: &[PathBuf],
    masks: &[PathBuf],
) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = [
        "--unshare-net",
        "--unshare-pid",
        "--die-with-parent",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/home",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
    ]
    .map(Into::into)
    .into();
    for path in readonly {
        args.extend(["--ro-bind".into(), path.into(), path.into()]);
    }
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
            !readonly
                .iter()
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
    Tmpfs(&'static str),
    Special(&'static str),
    Bind {
        host_source: &'a Path,
        host_canonical: PathBuf,
        target: &'a Path,
    },
}

impl MountLayer<'_> {
    fn target(&self) -> &Path {
        match self {
            Self::Tmpfs(p) | Self::Special(p) => Path::new(p),
            Self::Bind { target, .. } => target,
        }
    }
}

struct MountTable<'a> {
    layers: Vec<MountLayer<'a>>,
    stage: &'a Stage,
}

#[derive(Debug, PartialEq, Eq)]
enum SandboxPathKind {
    HostBacked(PathBuf),
    VirtualDir,
    Missing,
}

impl<'a> MountTable<'a> {
    fn new(readonly: &'a [PathBuf], inv: &'a Invocation) -> Result<Self> {
        use MountLayer::*;
        let mut layers = vec![
            Tmpfs("/tmp"),
            Tmpfs("/home"),
            Special("/dev"),
            Special("/proc"),
        ];
        for (host_source, target) in readonly
            .iter()
            .map(|p| (p, p))
            .chain(inv.mounts.iter().map(|m| (&m.source, &m.target)))
        {
            let host_canonical = host_source.canonicalize().with_context(|| {
                SandboxError::isolation(
                    &inv.stage,
                    target,
                    "unmaskable",
                    "Cannot resolve bind source",
                )
            })?;
            layers.push(Bind {
                host_source,
                host_canonical,
                target,
            });
        }
        Ok(Self {
            layers,
            stage: &inv.stage,
        })
    }

    fn lookup(&self, path: &Path) -> SandboxPathKind {
        for layer in self.layers.iter().rev() {
            if let MountLayer::Bind {
                host_source,
                target,
                ..
            } = layer
                && let Ok(rel) = path.strip_prefix(target)
            {
                return SandboxPathKind::HostBacked(join_nonempty(host_source, rel));
            }
        }
        if path == Path::new("/") || self.layers.iter().any(|l| l.target().starts_with(path)) {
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
                SandboxPathKind::Missing => return Ok(Unreachable(next)),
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

fn plan_p4_masks(
    inv: &Invocation,
    readonly: &[PathBuf],
    candidates: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    let table = MountTable::new(readonly, inv)?;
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

fn bwrap(execution: &Execution, inv: &Invocation, path: &OsStr) -> Result<Command> {
    ensure!(cfg!(target_os = "linux"), "bwrap requires Linux");
    let protected: Vec<_> = ["HOME", "P4TICKETS"]
        .into_iter()
        .filter_map(env::var_os)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect();
    validate_ro(&execution.ro_paths, &protected)?;
    let mut readonly: Vec<_> = SYSTEM
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();
    readonly.extend_from_slice(&execution.ro_paths);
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
    for path in &execution.ro_paths {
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
    let candidates: Vec<_> = env::split_paths(path)
        .chain(env::split_paths(&host_path))
        .map(|dir| dir.join("p4"))
        .collect();
    let masks = plan_p4_masks(inv, &readonly, &candidates)?;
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
    cmd.args(build_bwrap_args(inv, &readonly, &masks)?);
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
    let workspace = target(&["src", "frozen-src"]).unwrap_or(&inv.cwd);
    let slot = workspace.parent().unwrap_or(workspace);
    for arg in &args[1..] {
        cmd.arg(
            arg.replace("{workspace}", &workspace.to_string_lossy())
                .replace("{build_dir}", &slot.join("build").to_string_lossy())
                .replace("{gen_dir}", &slot.join("gen").to_string_lossy())
                .replace("{tmp}", &slot.join("tmp").to_string_lossy()),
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

fn drain(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        pipe.read_to_end(&mut buf)?;
        Ok(buf)
    })
}

pub fn run(execution: &Execution, invocation: &Invocation) -> Result<RunOutput> {
    let inv = invocation;
    ensure!(!inv.argv.is_empty(), "empty sandbox invocation");
    let mut cmd = match execution.sandbox {
        Sandbox::Custom => custom(execution, inv)?,
        Sandbox::Bwrap => {
            let path = inv
                .env
                .get("PATH")
                .or_else(|| execution.env.get("PATH"))
                .map(OsString::from)
                .or_else(|| env::var_os("PATH"))
                .unwrap_or_default();
            bwrap(execution, inv, &path)?
        }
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
    let timeout = Duration::from_secs(execution.command_timeout_seconds);
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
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
    Ok(RunOutput {
        exit_code: child.wait()?.code(),
        stdout: stdout.join().unwrap()?,
        stderr: stderr.join().unwrap()?,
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
        };
        inv.mounts = vec![
            mount("/src", true),
            mount("/src/locked", false),
            mount("/atlas/base.json", false),
            mount("/bench/before-bin", false),
            mount("/bench/after-bin", false),
        ];
        let build = |i: &Invocation| build_bwrap_args(i, &["/usr".into()], &["/usr/bin/p4".into()]);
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
        assert!(
            args.windows(3)
                .any(|w| w == ["--ro-bind", "/dev/null", "/usr/bin/p4"])
        );
        assert!(args.ends_with(&["--", "cc", "a.c"]));
        inv.mounts.swap(0, 1);
        assert!(build(&inv).is_err());
        inv.mounts = vec![mount("/bench/after-bin", true)];
        assert!(build(&inv).is_err());
        let here = env::current_dir()?;
        assert!(validate_ro(std::slice::from_ref(&here), &[here.join("tickets")]).is_err());
        assert!(
            validate_ro(
                std::slice::from_ref(&here),
                &[here.parent().unwrap().to_owned()]
            )
            .is_err()
        );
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
        plan_p4_masks(inv, &[], &[path.into()])
    }

    #[test]
    fn virtual_roots_and_usrmerge() -> Result<()> {
        use SandboxPathKind::*;
        let f = Fixture::new("usrmerge")?;
        let p4 = f.tool("usr/bin/p4")?;
        let mut inv = invocation(&["cc"]);
        inv.cwd = "/".into();
        inv.stage = Stage::Preflight;
        inv.mounts = vec![f.bind("usr", "/usr"), f.bind("usr/bin", "/bin")];
        let table = MountTable::new(&[], &inv)?;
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
        let table = MountTable::new(&[], &inv)?;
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
        let f = Fixture::new("files")?;
        let source = f.tool("bin/tool")?;
        f.tool("other")?;
        let mut inv = invocation(&["cc"]);
        inv.cwd = "/a".into();
        inv.mounts.push(f.bind("bin/tool", "/a/p4"));
        let table = MountTable::new(&[], &inv)?;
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
        let table = MountTable::new(&[], &inv)?;
        assert_eq!(
            table.lookup(Path::new("/c/tool")),
            SandboxPathKind::HostBacked(f.0.join("other"))
        );
        assert_eq!(table.sandbox_visible_targets(&source.canonicalize()?), both);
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
        Ok(())
    }
}
