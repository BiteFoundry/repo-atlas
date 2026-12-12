use super::*;

pub fn wrapper_entry() -> Option<ExitCode> {
    let result = if std::env::var_os(MONO_WRAPPER).is_some() {
        run_mono_wrapper()
    } else if std::env::var_os(COMBINED_WRAPPER).is_some()
        && std::env::var_os(WRAPPER_DIR).is_some()
    {
        run_combined_wrapper(&PathBuf::from(std::env::var_os(WRAPPER_DIR)?))
    } else {
        run_wrapper(&PathBuf::from(std::env::var_os(WRAPPER_DIR)?))
    };
    Some(match result {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(err) => {
            eprintln!("repo-atlas MIR wrapper: {err}");
            ExitCode::FAILURE
        }
    })
}

/// If Cargo composed `RUSTC_WORKSPACE_WRAPPER` over an outer `RUSTC_WRAPPER`
/// (e.g. `sccache`), unwrap the inner `rustc` so special `--emit=mir` / `-Z`
/// invocations bypass the cache wrapper while external deps keep hitting it.
pub(super) fn direct_rustc<'a>(
    prog: &'a OsStr,
    args: &'a [OsString],
) -> (&'a OsStr, &'a [OsString]) {
    if let Some((first, rest)) = args.split_first()
        && Path::new(first)
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case("rustc"))
    {
        return (first.as_os_str(), rest);
    }
    (prog, args)
}

fn direct_rustc_str<'a>(prog: &'a str, args: &'a [String]) -> (&'a str, &'a [String]) {
    if let Some((first, rest)) = args.split_first()
        && Path::new(first)
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case("rustc"))
    {
        return (first.as_str(), rest);
    }
    (prog, args)
}

fn run_mono_wrapper() -> anyhow::Result<std::process::ExitStatus> {
    let mut argv = std::env::args_os().skip(1);
    let rustc = argv
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing rustc executable"))?;
    let mut args: Vec<_> = argv.collect();
    let product = is_product(&args);
    let mut cmd = Command::new(&rustc);
    let mut unwrapped = false;
    if product
        && std::env::var_os("CARGO_PRIMARY_PACKAGE").is_some()
        && let Some(emit) = args.iter_mut().find(|arg| {
            arg.to_str()
                .and_then(|a| a.strip_prefix("--emit="))
                .is_some_and(|modes| modes.split(',').any(|mode| mode == "link"))
        })
    {
        emit.push(",llvm-ir");
        let (real_rustc, real_args) = direct_rustc(&rustc, &args);
        if real_rustc != rustc.as_os_str() {
            cmd = Command::new(real_rustc);
            args = real_args.to_vec();
            unwrapped = true;
        }
        let target_rustc = if unwrapped {
            cmd.get_program().to_os_string()
        } else {
            rustc.clone()
        };
        // Keep Cargo's workspace-wrapper identity: changing it changes -Cmetadata,
        // symbol names, IR bytes and evidence paths. Dispatch selected products to
        // the versioned emitter after Cargo has constructed the original rustc args.
        if let Some(wrapper) = std::env::var_os(COMBINED_WRAPPER)
            && target_rustc.to_str().is_some()
            && args.iter().all(|a| a.to_str().is_some())
        {
            cmd = Command::new(wrapper);
            cmd.arg(&target_rustc);
        }
        args.extend(
            [
                "-Copt-level=0",
                "-Cdebuginfo=1",
                "-Csymbol-mangling-version=v0",
                "-Ccodegen-units=1",
            ]
            .map(OsString::from),
        );
    }
    if cmd.get_program() == rustc
        || unwrapped
            && cmd.get_program()
                != std::env::var_os(COMBINED_WRAPPER)
                    .as_deref()
                    .unwrap_or_default()
    {
        cmd.env_remove(WRAPPER_DIR).env_remove(COMBINED_WRAPPER);
    }
    let result = cmd.args(&args).env_remove(MONO_WRAPPER).status();
    if result.is_err() && cmd.get_program() != rustc {
        // A read-only/noexec cache may allow installation but reject execution.
        let (fallback, fallback_args) = direct_rustc(&rustc, &args);
        return Ok(Command::new(fallback)
            .args(fallback_args)
            .env_remove(MONO_WRAPPER)
            .env_remove(WRAPPER_DIR)
            .env_remove(COMBINED_WRAPPER)
            .status()?);
    }
    Ok(result?)
}

fn is_product(args: &[OsString]) -> bool {
    // Cargo also invokes the workspace wrapper for build scripts and host proc macros.
    args.windows(2)
        .any(|a| a[0] == "--crate-type" && (a[1] == "bin" || LIB_KINDS.iter().any(|k| a[1] == *k)))
        && std::env::var_os("CARGO_CRATE_NAME").as_deref() != Some(OsStr::new("build_script_build"))
}

pub(super) fn cli_exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    #[cfg(test)]
    let exe = exe
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("repo-atlas{}", std::env::consts::EXE_SUFFIX));
    Ok(exe)
}

pub(super) fn fixed_wrapper(exe: &Path) -> anyhow::Result<PathBuf> {
    // The installed CLI may live in a read-only system directory. Use Cargo's
    // per-user directory and replace the wrapper atomically after an upgrade.
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")))
        .ok_or_else(|| anyhow::anyhow!("missing Cargo home"))?;
    let id = Sha256::digest(exe.as_os_str().as_encoded_bytes());
    let installation: String = id[..12].iter().map(|b| format!("{b:02x}")).collect();
    let dir = std::path::absolute(home)?
        .join("repo-atlas")
        .join(installation);
    fs::create_dir_all(&dir)?;
    let wrapper = dir.join(format!("{MIR_FORMAT}{}", std::env::consts::EXE_SUFFIX));
    let meta = exe.metadata()?;
    let modified = meta.modified()?;
    if wrapper
        .metadata()
        .is_ok_and(|m| m.len() == meta.len() && m.modified().ok() == Some(modified))
    {
        return Ok(wrapper);
    }
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let tmp = dir.join(format!(
        "{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let install = || -> anyhow::Result<()> {
        if fs::hard_link(exe, &tmp).is_err() {
            fs::copy(exe, &tmp)?;
            fs::File::options()
                .write(true)
                .open(&tmp)?
                .set_modified(modified)?;
        }
        fs::rename(&tmp, &wrapper)?;
        Ok(())
    };
    if let Err(err) = install() {
        let _ = fs::remove_file(tmp);
        return Err(err);
    }
    Ok(wrapper)
}

impl PlannedUnit {
    fn matches_invocation(&self, args: &[String]) -> bool {
        arg_value(args, "--crate-name") == Some(&self.target.name.replace('-', "_"))
            && arg_value(args, "--target") == self.platform.as_deref()
            && args
                .windows(2)
                .any(|a| a[0] == "--crate-type" && self.target.kind.contains(&a[1]))
            && args
                .iter()
                .filter(|a| a.ends_with(".rs"))
                .any(|a| std::path::absolute(a).is_ok_and(|p| p == self.target.src_path))
    }
}

fn run_combined_wrapper(plan: &Path) -> anyhow::Result<std::process::ExitStatus> {
    let mut argv = std::env::args().skip(1);
    let rustc = argv
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing rustc executable"))?;
    let args: Vec<_> = argv.collect();
    let mut legacy = Command::new(&rustc);
    legacy
        .args(&args)
        .env_remove(COMBINED_WRAPPER)
        .env_remove(WRAPPER_DIR);
    let Some(plan) = fs::read(plan)
        .ok()
        .and_then(|p| serde_json::from_slice::<UnitPlan>(&p).ok())
    else {
        return Ok(legacy.status()?);
    };
    let (real_rustc, real_args) = direct_rustc_str(&rustc, &args);
    // Both roles of a workspace lib may emit. Cargo's promoted artifact selects the product.
    let mut units = plan
        .units
        .into_iter()
        .filter(|u| u.matches_invocation(real_args));
    let mut cmd = Command::new(real_rustc);
    cmd.env_remove(COMBINED_WRAPPER).env_remove(WRAPPER_DIR);
    let (Some(unit), None) = (units.next(), units.next()) else {
        return Ok(legacy.status()?);
    };
    let mut args = real_args.to_vec();
    let mir = invocation_mir(&args).ok_or_else(|| anyhow::anyhow!("missing rustc output path"))?;
    match fs::remove_file(mir.with_extension(MIR_FORMAT)) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Ok(legacy.status()?),
    }
    args.iter_mut()
        .find(|a| a.starts_with("--emit="))
        .unwrap()
        .push_str(",mir");
    args.extend([
        "-Zmir-include-spans=yes".into(),
        "-Ztrim-diagnostic-paths=no".into(),
    ]);
    let modified = || mir.metadata().and_then(|m| m.modified()).ok();
    let before = modified();
    let status = cmd.env("RUSTC_BOOTSTRAP", "1").args(&args).status()?;
    if !status.success() {
        // A link failure comes after MIR emission. If the extra emission itself
        // failed, preserve the original LLVM build and recover MIR via check.
        return if before == modified() {
            Ok(legacy.status()?)
        } else {
            Ok(status)
        };
    }
    if let Err(err) = publish(&mir, unit, plan.triple, args) {
        eprintln!("MIR sidecar: {err}");
    }
    Ok(status)
}

fn publish(mir: &Path, unit: PlannedUnit, triple: String, args: Vec<String>) -> anyhow::Result<()> {
    let bytes = fs::read(mir)?;
    let emission = Emission {
        unit,
        triple,
        rustc_args: args,
        ir_modified: mir.with_extension("ll").metadata()?.modified()?,
        mir: mir.to_path_buf(),
        size: bytes.len() as u64,
    };
    let digest = emission_digest(&emission, &bytes)?;
    let tmp = mir.with_extension(format!("{MIR_FORMAT}-{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(&(emission, digest))?)?;
    fs::rename(tmp, mir.with_extension(MIR_FORMAT))?;
    Ok(())
}

fn run_wrapper(dir: &Path) -> anyhow::Result<std::process::ExitStatus> {
    let mut argv = std::env::args_os().skip(1);
    let rustc = argv
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing rustc executable"))?;
    let args: Vec<_> = argv.collect();
    let mut cmd = Command::new(rustc);
    cmd.args(&args).env_remove(WRAPPER_DIR);
    let status = cmd.status()?;
    if !status.success() {
        return Ok(status);
    }
    let values = |flag: &'static str| {
        args.windows(2)
            .filter(move |a| a[0] == flag)
            .map(|a| a[1].as_os_str())
    };
    // Cargo may also link a separate host unit of the same library for a
    // build script. Only the metadata-only check unit represents product cfg.
    let product_check = args.iter().any(|arg| arg == "--emit=dep-info,metadata");
    if let (Some(package), Some(name)) = (
        std::env::var_os("CARGO_PKG_NAME"),
        values("--crate-name").next(),
    ) && product_check
        && !args.iter().any(|arg| arg == "--test")
    {
        let targets: Vec<WrapperTarget> =
            serde_json::from_slice(&std::fs::read(dir.join("targets.json"))?)?;
        if let Some(target) = targets.iter().find(|target| {
            package == OsStr::new(&target.package)
                && name == OsStr::new(&target.crate_name)
                && values("--crate-type").any(|value| match target.kind {
                    MirTargetKind::Bin => value == "bin",
                    MirTargetKind::Lib => LIB_KINDS.iter().any(|kind| value == *kind),
                })
                && args.iter().map(Path::new).any(|path| {
                    path.extension() == Some(OsStr::new("rs"))
                        && std::path::absolute(path).is_ok_and(|input| input == target.source)
                })
        }) {
            // --emit=mir enters codegen and needs optimized MIR from dependencies.
            // Cargo check supplies metadata-only dependencies. The MIR pretty-printer
            // writes the same bodies before rustc enters codegen.
            let dest = dir.join(format!("{}.mir", target.index));
            let (real_rustc, real_args) = direct_rustc(cmd.get_program(), &args);
            let mir = Command::new(real_rustc)
                .args(real_args)
                .env_remove(WRAPPER_DIR)
                .env("RUSTC_BOOTSTRAP", "1")
                .args([
                    "-Zunpretty=mir",
                    "-Zmir-include-spans=yes",
                    "-Ztrim-diagnostic-paths=no",
                ])
                .stdout(std::fs::File::create(&dest)?)
                .status();
            if !mir.is_ok_and(|exit| exit.success()) {
                std::fs::remove_file(dest)?;
            }
        }
    }
    Ok(status)
}
