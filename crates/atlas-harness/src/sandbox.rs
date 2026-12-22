use crate::config::{Execution, Sandbox};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::{OsStr, OsString},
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

pub fn preflight(execution: &Execution, original: &Path) -> Result<()> {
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
            argv: vec!["/bin/true".into()],
            cwd: "/".into(),
            env: Default::default(),
            mounts: vec![],
            stdin: vec![],
        },
    )?;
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
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/home",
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
    let mut masks = Vec::new();
    for dir in
        env::split_paths(path).chain(env::split_paths(&env::var_os("PATH").unwrap_or_default()))
    {
        let p = inv.cwd.join(dir).join("p4");
        let source = inv.mounts.iter().rev().find_map(|m| {
            p.strip_prefix(&m.target).ok().map(|rest| {
                if rest.as_os_str().is_empty() {
                    m.source.clone()
                } else {
                    m.source.join(rest)
                }
            })
        });
        if executable(source.as_deref().unwrap_or(&p)) && !masks.contains(&p) {
            masks.push(p);
        }
    }
    // Resolve the launcher before applying the sandbox's PATH override.
    let launcher = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join("bwrap"))
        .find(|p| executable(p))
        .context("bwrap not found")?;
    let mut cmd = Command::new(launcher);
    cmd.args(build_bwrap_args(inv, &readonly, &masks)?);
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
        assert!(preflight(&exec, Path::new(".")).is_err());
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
        let tools = env::temp_dir().join(format!("atlas-tools-{}", std::process::id()));
        std::fs::create_dir(&tools)?;
        std::fs::copy("/bin/true", tools.join("p4"))?;
        let mut inv = invocation(&[
            "/bin/sh",
            "-c",
            r#"test ! -e "$1" && test ! -x /tools/p4 && test ! -e "$HOME/.p4tickets" && test "$P4PORT" = disabled:0"#,
            "sh",
            original.to_str().unwrap(),
        ]);
        inv.cwd = "/tmp".into();
        inv.env.insert("PATH".into(), "/tools".into());
        inv.mounts.push(Mount {
            source: tools.clone(),
            target: "/tools".into(),
            writable: false,
        });
        let out = run(&exec, &inv)?;
        std::fs::remove_dir_all(tools)?;
        assert_eq!(
            out.exit_code,
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }
}
