//! Batch span-aware MIR collection for workspace product libraries and binaries.
use crate::build::Features;
use atlas_extract::conditions::{BuildEnv, IndexSource};
use atlas_extract::config::Config;
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::workspace::{FeatureRequest, ResolvedFeatures, Workspace};
use atlas_extract::{ImplicitDropMirReport, MirCollectionStatus, MirTargetFailure};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const LIB_KINDS: &[&str] = &["lib", "rlib", "dylib", "cdylib", "staticlib"];
const WRAPPER_DIR: &str = "REPO_ATLAS_MIR_WRAPPER_DIR";
const MONO_WRAPPER: &str = "REPO_ATLAS_MONO_WRAPPER";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum MirTargetKind {
    Lib,
    Bin,
}

impl MirTargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lib => "lib",
            Self::Bin => "bin",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirTarget {
    pub package: String,
    pub target_name: String,
    pub kind: MirTargetKind,
    /// Workspace-relative Cargo target `src_path`, slash-normalized.
    pub root_file: String,
}

impl MirTarget {
    pub fn label(&self) -> String {
        format!(
            "{}:{}:{}",
            self.package,
            self.kind.as_str(),
            self.target_name
        )
    }
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> std::io::Result<Self> {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        loop {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Maps a standard `rust-analyzer` command to the matching `cargo` invocation.
/// Returns `None` for custom `--rust-analyzer` commands whose toolchain cannot be verified.
pub fn cargo_for_ra(ra: &str) -> Option<(String, Vec<String>)> {
    let words: Vec<&str> = ra.split_whitespace().collect();
    match words[..] {
        ["rust-analyzer"] => Some(("cargo".into(), Vec::new())),
        ["rustup", "run", tc, "rust-analyzer"] => Some((
            "rustup".into(),
            vec!["run".into(), tc.into(), "cargo".into()],
        )),
        _ => None,
    }
}

/// Selects active workspace product `lib` and `bin` targets for MIR collection, applying the same
/// dev-only crate, `atlas.toml` exclude, and `required-features` filters as extraction.
pub fn select_product_targets(
    workspace: &Workspace,
    config: &Config,
    resolved: Option<&ResolvedFeatures>,
) -> Vec<MirTarget> {
    let dev_only = workspace.dev_only_crates();
    let mut targets = Vec::new();
    for pkg in &workspace.packages {
        if dev_only.contains(pkg.name.as_str()) {
            continue;
        }
        let prod_feats = resolved.and_then(|r| r.product.get(&pkg.name));
        for t in &pkg.targets {
            let root_file = t.src_path.replace('\\', "/");
            if config.excluded(&root_file) {
                continue;
            }
            if t.kind.iter().any(|k| k == "proc-macro") {
                continue;
            }
            let kind = if t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())) {
                MirTargetKind::Lib
            } else if t.kind.iter().any(|k| k == "bin") {
                MirTargetKind::Bin
            } else {
                continue;
            };
            let active = match resolved {
                Some(_) => t
                    .required_features
                    .iter()
                    .all(|f| prod_feats.is_some_and(|ps| ps.contains(f))),
                None => !t.optional_feature,
            };
            if !active {
                continue;
            }
            targets.push(MirTarget {
                package: pkg.name.clone(),
                target_name: t.name.clone(),
                kind,
                root_file,
            });
        }
    }
    targets.sort_by(|a, b| {
        (
            a.package.as_str(),
            a.kind,
            a.target_name.as_str(),
            a.root_file.as_str(),
        )
            .cmp(&(
                b.package.as_str(),
                b.kind,
                b.target_name.as_str(),
                b.root_file.as_str(),
            ))
    });
    targets
}

/// True when `dir` (or an ancestor Cargo workspace directory) already has a `Cargo.lock`, so we
/// pass `--locked` and never mutate the user's lockfile.
fn has_cargo_lock(dir: &Path) -> bool {
    let Ok(abs) = std::path::absolute(dir) else {
        return dir.join("Cargo.lock").is_file();
    };
    for anc in abs.ancestors() {
        if anc.join("Cargo.lock").is_file() {
            return true;
        }
        if !anc.join("Cargo.toml").is_file() && anc != abs {
            break;
        }
    }
    false
}

fn concise_error(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let start = lines
        .iter()
        .position(|line| line.starts_with("error"))
        .unwrap_or_else(|| lines.len().saturating_sub(8));
    let mut joined = lines[start..]
        .iter()
        .take(8)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if joined.len() > 500 {
        let mut cut = 500;
        while cut > 0 && !joined.is_char_boundary(cut) {
            cut -= 1;
        }
        joined.truncate(cut);
        joined.push_str("...");
    }
    joined
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WrapperTarget {
    index: usize,
    package: String,
    crate_name: String,
    kind: MirTargetKind,
    source: PathBuf,
}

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
fn direct_rustc<'a>(prog: &'a OsStr, args: &'a [OsString]) -> (&'a OsStr, &'a [OsString]) {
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
    // Cargo also invokes the workspace wrapper for build scripts and host proc macros.
    let product = args
        .windows(2)
        .any(|a| a[0] == "--crate-type" && (a[1] == "bin" || LIB_KINDS.iter().any(|k| a[1] == *k)))
        && std::env::var_os("CARGO_CRATE_NAME").as_deref()
            != Some(OsStr::new("build_script_build"));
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

const COMBINED_WRAPPER: &str = "REPO_ATLAS_MIR_IR_WRAPPER";
// Bump when the emitter flags or sidecar contract changes.
const MIR_FORMAT: &str = "atlas-mir-v2";

fn cli_exe() -> std::io::Result<PathBuf> {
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

fn fixed_wrapper(exe: &Path) -> anyhow::Result<PathBuf> {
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

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq)]
struct PlannedUnit {
    pkg_id: String,
    mode: String,
    target: ArtifactTarget,
    platform: Option<String>,
    profile: serde_json::Value,
    features: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
struct UnitPlan {
    triple: String,
    units: Vec<PlannedUnit>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Emission {
    unit: PlannedUnit,
    triple: String,
    rustc_args: Vec<String>,
    mir: PathBuf,
    size: u64,
    ir_modified: std::time::SystemTime,
}

// Hash the invocation as well as its output. This detects corruption of fields
// which Cargo does not repeat in a fresh compiler-artifact message.
fn emission_digest(emission: &Emission, bytes: &[u8]) -> anyhow::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(emission)?);
    hash.update(bytes);
    Ok(hash.finalize().into())
}

fn arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|a| a[0] == flag)
        .map(|a| a[1].as_str())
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

fn invocation_mir(args: &[String]) -> Option<PathBuf> {
    let name = arg_value(args, "--crate-name")?;
    let suffix = args
        .windows(2)
        .rev()
        .find_map(|a| {
            if a[0] == "-C" {
                a[1].strip_prefix("extra-filename=")
            } else {
                a[1].strip_prefix("-Cextra-filename=")
            }
        })
        .unwrap_or("");
    Some(Path::new(arg_value(args, "--out-dir")?).join(format!("{name}{suffix}.mir")))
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
    let publish = || -> anyhow::Result<()> {
        let bytes = fs::read(&mir)?;
        let emission = Emission {
            unit,
            triple: plan.triple,
            rustc_args: args,
            ir_modified: mir.with_extension("ll").metadata()?.modified()?,
            mir: mir.clone(),
            size: bytes.len() as u64,
        };
        let digest = emission_digest(&emission, &bytes)?;
        let tmp = mir.with_extension(format!("{MIR_FORMAT}-{}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_vec(&(emission, digest))?)?;
        fs::rename(tmp, mir.with_extension(MIR_FORMAT))?;
        Ok(())
    };
    if let Err(err) = publish() {
        eprintln!("MIR sidecar: {err}");
    }
    Ok(status)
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

#[allow(clippy::too_many_arguments)]
fn emit_workspace_mir(
    dir: &Path,
    mut cmd: Command,
    target_dir: Option<&Path>,
    features: &Features,
    workspace: &Workspace,
    targets: &[MirTarget],
    run_dir: &Path,
    verified: &[Option<String>],
) -> anyhow::Result<std::process::Output> {
    let root = std::path::absolute(dir)?;
    let requested: Vec<_> = targets
        .iter()
        .enumerate()
        .filter(|(i, _)| verified[*i].is_none())
        .map(|(index, t)| WrapperTarget {
            index,
            package: t.package.clone(),
            crate_name: t.target_name.replace('-', "_"),
            kind: t.kind,
            source: root.join(&t.root_file),
        })
        .collect();
    std::fs::write(
        run_dir.join("targets.json"),
        serde_json::to_vec(&requested)?,
    )?;

    // Cargo keys workspace artifacts by the wrapper path. A fresh wrapper
    // path re-emits this run's MIR while ordinary dependencies stay cached.
    let exe = cli_exe()?;
    let wrapper = run_dir.join(format!("mir-wrapper{}", std::env::consts::EXE_SUFFIX));
    if std::fs::hard_link(&exe, &wrapper).is_err() {
        std::fs::copy(&exe, &wrapper)?;
    }
    cmd.arg("check");
    product_args(&mut cmd, dir, target_dir, features, workspace, targets);
    cmd.env("RUSTC_WORKSPACE_WRAPPER", wrapper)
        .env(WRAPPER_DIR, run_dir);
    Ok(cmd.output()?)
}

fn product_args(
    cmd: &mut Command,
    dir: &Path,
    target_dir: Option<&Path>,
    features: &Features,
    workspace: &Workspace,
    targets: &[MirTarget],
) {
    cmd.args(["--workspace", "--keep-going"]);
    // Cargo rejects an explicit --lib when the selected packages only have bins.
    for kind in [MirTargetKind::Lib, MirTargetKind::Bin] {
        if targets.iter().any(|t| t.kind == kind) {
            cmd.arg(match kind {
                MirTargetKind::Lib => "--lib",
                MirTargetKind::Bin => "--bins",
            });
        }
    }
    cmd.current_dir(dir).stdin(Stdio::null());

    let selected: HashSet<_> = targets.iter().map(|t| t.package.as_str()).collect();
    for pkg in &workspace.packages {
        if !selected.contains(pkg.name.as_str())
            && pkg.targets.iter().any(|t| {
                t.kind
                    .iter()
                    .any(|k| k == "bin" || LIB_KINDS.contains(&k.as_str()))
            })
        {
            cmd.args(["--exclude", &pkg.name]);
        }
    }
    if has_cargo_lock(dir) {
        cmd.arg("--locked");
    }
    if features.all {
        cmd.arg("--all-features");
    }
    if features.no_default {
        cmd.arg("--no-default-features");
    }
    if !features.list.is_empty() {
        cmd.arg("--features").arg(features.list.join(","));
    }
    if let Some(td) = target_dir {
        cmd.env("CARGO_TARGET_DIR", td);
    }
}

#[derive(serde::Deserialize)]
struct CargoArtifact {
    package_id: String,
    profile: serde_json::Value,
    features: Vec<String>,
    target: ArtifactTarget,
    filenames: Vec<PathBuf>,
    executable: Option<PathBuf>,
}

#[derive(Clone, serde::Deserialize, serde::Serialize, PartialEq)]
struct ArtifactTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

impl CargoArtifact {
    fn rmeta(&self) -> Option<&PathBuf> {
        self.filenames
            .iter()
            .find(|file| file.extension().is_some_and(|ext| ext == "rmeta"))
    }

    fn promoted_rlib(&self, (target_dir, build_dir): &(PathBuf, PathBuf)) -> Option<PathBuf> {
        // Cargo leaves rmeta in build/<profile>/deps, including for explicit targets.
        let deps = self.rmeta()?.parent()?;
        let profile = deps.parent()?.strip_prefix(build_dir).ok()?;
        let name = self.target.name.replace('-', "_");
        (deps.ends_with("deps") && profile.ends_with("debug"))
            .then(|| target_dir.join(profile).join(format!("lib{name}.rlib")))
    }

    fn llvm_ir(&self, build_dirs: Option<&(PathBuf, PathBuf)>) -> Option<PathBuf> {
        if let Some(meta) = self.rmeta() {
            let stem = meta.file_stem()?.to_str()?;
            return Some(
                meta.with_file_name(format!("{}.ll", stem.strip_prefix("lib").unwrap_or(stem))),
            );
        }
        // Binaries and standalone cdylib/staticlib products can have no .rmeta artifact.
        let linked = self
            .executable
            .as_ref()
            .or_else(|| self.filenames.first())?;
        let name = self.target.name.replace('-', "_");
        let profile = linked.parent()?;
        let build_profile = build_dirs.and_then(|(target, build)| {
            profile.strip_prefix(target).ok().map(|rel| build.join(rel))
        });
        let build_profile = build_profile.as_deref().filter(|&p| p != profile);
        let prefix = format!("{name}-");
        let linked_meta = linked.metadata().ok()?;
        let mut legacy = None;
        let mut saw_hashed = false;
        for dir in build_profile.into_iter().chain([profile]) {
            let deps = dir.join("deps");
            let entries = match fs::read_dir(&deps) {
                Ok(entries) => entries,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            let mut same_size = Vec::new();
            for entry in entries {
                let entry = entry.ok()?;
                let filename = entry.file_name();
                let Some(hash) = filename
                    .to_str()
                    .and_then(|s| s.strip_prefix(&prefix))
                    .and_then(|s| s.strip_suffix(std::env::consts::EXE_SUFFIX))
                else {
                    continue;
                };
                if hash.is_empty()
                    || !hash
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    continue;
                }
                let meta = entry.metadata().ok()?;
                if !meta.is_file() {
                    continue;
                }
                saw_hashed = true;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if (meta.dev(), meta.ino()) == (linked_meta.dev(), linked_meta.ino()) {
                        let ir = entry.path().with_extension("ll");
                        return ir.is_file().then_some(ir);
                    }
                }
                if meta.len() == linked_meta.len() {
                    same_size.push(entry.path());
                }
            }
            if !same_size.is_empty() {
                let bytes = fs::read(linked).ok()?;
                let mut matched = None;
                for path in same_size {
                    if fs::read(&path).ok()? == bytes {
                        if matched.is_some() {
                            return None;
                        }
                        matched = Some(path);
                    }
                }
                if let Some(path) = matched {
                    let ir = path.with_extension("ll");
                    return ir.is_file().then_some(ir);
                }
            }
            let ir = deps.join(format!("{name}.ll"));
            if legacy.is_none() && ir.is_file() {
                legacy = Some(ir);
            }
        }
        legacy.filter(|_| !saw_hashed)
    }
}

fn dev_debuginfo_compatible(value: &serde_json::Value) -> bool {
    matches!(value.as_u64(), Some(1 | 2))
        || matches!(
            value.as_str(),
            Some("line-tables-only" | "limited" | "full")
        )
}

fn cargo_build_dirs(
    (cargo, prefix): &(String, Vec<String>),
    dir: &Path,
    target_dir: Option<&Path>,
) -> Option<(PathBuf, PathBuf)> {
    #[derive(serde::Deserialize)]
    struct Meta {
        target_directory: PathBuf,
        build_directory: Option<PathBuf>,
    }
    let mut cmd = Command::new(cargo);
    if let Some(td) = target_dir {
        cmd.env("CARGO_TARGET_DIR", td);
    }
    let out = cmd
        .args(prefix)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let meta: Meta = serde_json::from_slice(&out.stdout).ok()?;
    let build_dir = meta
        .build_directory
        .unwrap_or_else(|| meta.target_directory.clone());
    Some((meta.target_directory, build_dir))
}

pub struct Compiler<'a> {
    pub dir: &'a Path,
    pub workspace: &'a Workspace,
    pub config: &'a Config,
    pub features: &'a Features,
    pub target_dir: Option<&'a Path>,
}

pub struct Collected {
    pub mir: (Vec<MirUnit>, ImplicitDropMirReport),
    pub ir: Option<atlas_extract::mono_ir::Input>,
    pub times: Vec<(&'static str, f64)>,
}

impl Compiler<'_> {
    fn plan(
        &self,
        (cargo, prefix): &(String, Vec<String>),
        targets: &[MirTarget],
        env: &BuildEnv,
    ) -> Option<UnitPlan> {
        let triple = env.target_triple.clone()?;
        // Let Cargo resolve workspace, per-package, config and environment profile
        // overrides, including quoted/dotted TOML keys. This does not run rustc.
        let mut cmd = Command::new(cargo);
        cmd.args(prefix)
            .args(["build", "--unit-graph", "-Zunstable-options"]);
        product_args(
            &mut cmd,
            self.dir,
            self.target_dir,
            self.features,
            self.workspace,
            targets,
        );
        let out = cmd.env("RUSTC_BOOTSTRAP", "1").output().ok()?;
        if !out.status.success() {
            return None;
        }
        #[derive(serde::Deserialize)]
        struct Graph {
            units: Vec<PlannedUnit>,
            roots: Vec<usize>,
        }
        let graph: Graph = serde_json::from_slice(&out.stdout).ok()?;
        let roots = graph
            .roots
            .iter()
            .map(|&idx| graph.units.get(idx))
            .collect::<Option<Vec<_>>>()?;
        let root = std::path::absolute(self.dir).ok()?;
        let mut units = Vec::new();
        for target in targets {
            let source = root.join(&target.root_file);
            let mut candidates = roots
                .iter()
                .copied()
                .filter(|u| u.mode == "build" && u.target.matches(target, &source));
            let unit = candidates.next()?;
            if candidates.next().is_some()
                || unit.profile["name"] != "dev"
                || unit.profile["opt_level"] != "0"
                || !dev_debuginfo_compatible(&unit.profile["debuginfo"])
                || unit.profile["debug_assertions"] != true
                || unit.profile["overflow_checks"] != true
                || unit.profile["panic"] != "unwind"
                || unit.profile["lto"] != "false"
                || !unit.profile["codegen_units"].is_null()
            {
                return None;
            }
            units.push(unit.clone());
        }
        Some(UnitPlan { triple, units })
    }

    /// `no_ir`: MIR alone, no LLVM IR compile (`build --no-ir`).
    pub fn collect(
        &self,
        env: &BuildEnv,
        ra: Option<&str>,
        default_flags: bool,
        no_ir: bool,
    ) -> Collected {
        use std::time::Instant;
        let start = Instant::now();
        let empty_ir = || {
            Some(atlas_extract::mono_ir::Input {
                workspace: std::path::absolute(self.dir).ok()?,
                ..Default::default()
            })
        };
        let cargo = match collection_cargo(env, ra) {
            Ok(cargo) => cargo,
            Err(reason) => {
                return Collected {
                    mir: unavailable(reason),
                    ir: empty_ir(),
                    times: vec![],
                };
            }
        };
        let req = FeatureRequest::from_index_config(self.config.index.as_ref());
        let resolved = self.workspace.resolve_features(
            &req,
            env.target_cfg.as_ref(),
            env.target_triple.as_deref(),
        );
        let targets = select_product_targets(self.workspace, self.config, resolved.as_ref());
        let mut times = Vec::new();
        if no_ir {
            let mir = self.collect_mir(&targets, &cargo, vec![None; targets.len()]);
            times.push(("MIR", start.elapsed().as_secs_f64()));
            return Collected {
                mir,
                ir: empty_ir(),
                times,
            };
        }
        if default_flags
            && env.index_source == IndexSource::RustAnalyzer
            && !targets.is_empty()
            && let Some(plan) = self.plan(&cargo, &targets, env)
            && let Ok((ir, verified)) = self.collect_mono_ir(&targets, &cargo, Some(&plan))
        {
            let mir = self.collect_mir(&targets, &cargo, verified);
            times.push(("MIR + LLVM IR", start.elapsed().as_secs_f64()));
            return Collected {
                mir,
                ir: Some(ir),
                times,
            };
        }

        let mir = self.collect_mir(&targets, &cargo, vec![None; targets.len()]);
        times.push(("MIR", start.elapsed().as_secs_f64()));
        let start = Instant::now();
        let ir = if targets.is_empty() {
            empty_ir()
        } else {
            let ir = self
                .collect_mono_ir(&targets, &cargo, None)
                .inspect_err(|err| eprintln!("LLVM IR: {err}"))
                .ok()
                .map(|(ir, _)| ir);
            if ir.is_some() {
                times.push(("LLVM IR", start.elapsed().as_secs_f64()));
            }
            ir
        };
        Collected { mir, ir, times }
    }

    fn collect_mono_ir(
        &self,
        targets: &[MirTarget],
        cargo: &(String, Vec<String>),
        plan: Option<&UnitPlan>,
    ) -> anyhow::Result<(atlas_extract::mono_ir::Input, Vec<Option<String>>)> {
        let mut ir = atlas_extract::mono_ir::Input {
            workspace: std::path::absolute(self.dir)?,
            ..Default::default()
        };
        let mut cmd = Command::new(&cargo.0);
        cmd.args(&cargo.1)
            .args(["build", "--message-format=json-render-diagnostics"]);
        product_args(
            &mut cmd,
            self.dir,
            self.target_dir,
            self.features,
            self.workspace,
            targets,
        );
        let exe = cli_exe()?;
        let run;
        if let Some(plan) = plan {
            run = TempDirGuard::new("repo-atlas-unit-plan")?;
            let path = run.path().join("units.json");
            fs::write(&path, serde_json::to_vec(plan)?)?;
            cmd.env(COMBINED_WRAPPER, fixed_wrapper(&exe)?)
                .env(WRAPPER_DIR, path);
        }
        let out = cmd
            .env("RUSTC_WORKSPACE_WRAPPER", exe)
            .env(MONO_WRAPPER, "1")
            .output()?;
        let records: Vec<_> = out
            .stdout
            .split(|&b| b == b'\n')
            .filter_map(|line| serde_json::from_slice::<CargoArtifact>(line).ok())
            .collect();
        let build_dirs = cargo_build_dirs(cargo, self.dir, self.target_dir);
        let mut verified = Vec::with_capacity(targets.len());
        for target in targets {
            let source = ir.workspace.join(&target.root_file);
            let mut text = None;
            if let Some(record) = root_record(&records, target, &source, build_dirs.as_ref())
                && let Some(file) = record.llvm_ir(build_dirs.as_ref()).filter(|p| p.is_file())
            {
                text = plan.and_then(|plan| record.verified_mir(plan, &file));
                ir.files.push(file);
            }
            verified.push(text);
        }
        ir.files.sort();
        ir.files.dedup();
        ir.complete = out.status.success() && ir.files.len() == targets.len();
        if !ir.complete {
            let error = concise_error(&String::from_utf8_lossy(&out.stderr));
            eprintln!("LLVM IR {}/{}: {error}", ir.files.len(), targets.len());
        }
        ir.expected_targets = targets.len();
        Ok((ir, verified))
    }
}

impl ArtifactTarget {
    fn matches(&self, target: &MirTarget, source: &Path) -> bool {
        self.name == target.target_name
            && self.src_path == source
            && self.kind.iter().any(|k| match target.kind {
                MirTargetKind::Bin => k == "bin",
                MirTargetKind::Lib => LIB_KINDS.contains(&k.as_str()),
            })
    }
}

fn root_record<'a>(
    records: &'a [CargoArtifact],
    target: &MirTarget,
    source: &Path,
    build_dirs: Option<&(PathBuf, PathBuf)>,
) -> Option<&'a CargoArtifact> {
    let mut matches = records
        .iter()
        .filter(|r| r.target.matches(target, source))
        .filter(|r| {
            if !r.target.kind.iter().any(|k| k == "lib" || k == "rlib") {
                return true;
            }
            build_dirs
                .and_then(|dirs| r.promoted_rlib(dirs))
                .is_some_and(|p| r.filenames.contains(&p))
        });
    let record = matches.next()?;
    matches.next().is_none().then_some(record)
}

impl CargoArtifact {
    fn verified_mir(&self, plan: &UnitPlan, ir: &Path) -> Option<String> {
        let (emission, digest): (Emission, [u8; 32]) =
            serde_json::from_slice(&fs::read(ir.with_extension(MIR_FORMAT)).ok()?).ok()?;
        let unit = &emission.unit;
        if unit.target != self.target
            || unit.pkg_id != self.package_id
            || unit.features != self.features
            || !plan.units.contains(unit)
            || plan.triple != emission.triple
            || !self.profile.as_object()?.iter().all(|(k, v)| {
                if k == "test" {
                    v.as_bool() == Some(false)
                } else {
                    unit.profile.get(k) == Some(v)
                }
            })
            || emission.mir != ir.with_extension("mir")
            || arg_value(&emission.rustc_args, "--crate-name")?
                != self.target.name.replace('-', "_")
            || invocation_mir(&emission.rustc_args)? != emission.mir
            || emission.ir_modified != ir.metadata().ok()?.modified().ok()?
        {
            return None;
        }
        let text = fs::read_to_string(&emission.mir).ok()?;
        (text.len() as u64 == emission.size
            && emission_digest(&emission, text.as_bytes()).ok()? == digest)
            .then_some(text)
    }
}

fn unavailable(reason: impl Into<String>) -> (Vec<MirUnit>, ImplicitDropMirReport) {
    (
        Vec::new(),
        ImplicitDropMirReport {
            status: MirCollectionStatus::Unavailable,
            reason: Some(reason.into()),
            targets_expected: 0,
            targets_collected: 0,
            collected_targets: Vec::new(),
            targets_failed: Vec::new(),
            total_bytes: 0,
        },
    )
}

fn collection_cargo(env: &BuildEnv, ra: Option<&str>) -> Result<(String, Vec<String>), String> {
    if env.index_source == IndexSource::ExternalScip {
        return Err("external-scip: 외부 --scip 입력은 컴파일러 MIR을 수집하지 않음".into());
    }
    if let Some(multi) = &env.target_multi {
        return Err(format!(
            "multi-target: .cargo/config.toml에 복수 target이 설정되어 단일 target으로 MIR을 수집할 수 없음 ({})",
            multi.join(", ")
        ));
    }
    let ra = ra.ok_or("rust-analyzer 명령 정보가 없어 대응하는 cargo 툴체인을 확인할 수 없음")?;
    cargo_for_ra(ra).ok_or_else(|| format!("custom-rust-analyzer: 사용자 지정 --rust-analyzer 명령({ra})에 대응하는 cargo/rustc 툴체인을 확인할 수 없음"))
}

impl Compiler<'_> {
    fn collect_mir(
        &self,
        targets: &[MirTarget],
        (cargo, prefix): &(String, Vec<String>),
        mut verified: Vec<Option<String>>,
    ) -> (Vec<MirUnit>, ImplicitDropMirReport) {
        let mut run_dir = None;
        let mut batch_error = None;
        if verified.iter().any(Option::is_none) {
            match TempDirGuard::new("repo-atlas-mir") {
                Ok(dir) => {
                    let mut cmd = Command::new(cargo);
                    cmd.args(prefix);
                    batch_error = match emit_workspace_mir(
                        self.dir,
                        cmd,
                        self.target_dir,
                        self.features,
                        self.workspace,
                        targets,
                        dir.path(),
                        &verified,
                    ) {
                        Ok(out) if out.status.success() => None,
                        Ok(out) => Some(concise_error(&String::from_utf8_lossy(&out.stderr))),
                        Err(err) => Some(format!("cargo check 실행 실패: {err}")),
                    };
                    run_dir = Some(dir);
                }
                Err(_) => batch_error = Some("MIR 임시 폴더를 만들지 못함".into()),
            }
        }
        let mut units = Vec::with_capacity(targets.len());
        let mut collected_targets = Vec::with_capacity(targets.len());
        let mut targets_failed = Vec::new();
        let mut total_bytes: u64 = 0;

        for (idx, target) in targets.iter().enumerate() {
            let text = verified[idx].take().map_or_else(
                || {
                    let path = run_dir.as_ref().ok_or(std::io::ErrorKind::NotFound)?.path();
                    fs::read_to_string(path.join(format!("{idx}.mir")))
                },
                Ok,
            );
            match text {
                Ok(text) => {
                    total_bytes += text.len() as u64;
                    collected_targets.push(target.label());
                    units.push(MirUnit {
                        package: target.package.clone(),
                        target_name: target.target_name.clone(),
                        root_file: target.root_file.clone(),
                        text,
                    });
                }
                Err(err) => {
                    let error = batch_error
                        .clone()
                        .unwrap_or_else(|| format!("MIR 파일 읽기 실패: {err}"));
                    targets_failed.push(MirTargetFailure {
                        package: target.package.clone(),
                        target_name: target.target_name.clone(),
                        kind: target.kind.as_str().into(),
                        root_file: target.root_file.clone(),
                        error,
                    });
                }
            }
        }

        let expected = targets.len();
        let collected = units.len();
        let (status, reason) = if targets_failed.is_empty() {
            (MirCollectionStatus::Complete, None)
        } else if collected > 0 {
            (
                MirCollectionStatus::Partial,
                Some(format!(
                    "일부 타깃({}/{expected})의 MIR 생성에 실패함",
                    targets_failed.len()
                )),
            )
        } else {
            let first_err = targets_failed
                .first()
                .map(|f| f.error.clone())
                .unwrap_or_else(|| format!("모든 타깃({expected}개)의 MIR 생성에 실패함"));
            (MirCollectionStatus::Failed, Some(first_err))
        };

        (
            units,
            ImplicitDropMirReport {
                status,
                reason,
                targets_expected: expected,
                targets_collected: collected,
                collected_targets,
                targets_failed,
                total_bytes,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atlas_extract::workspace::{DepEdge, DepKind, Package, Target};
    use std::collections::BTreeMap;

    fn pkg(
        name: &str,
        dir: &str,
        targets: Vec<Target>,
        deps: Vec<&str>,
        dev_deps: Vec<&str>,
        features: BTreeMap<String, Vec<String>>,
    ) -> Package {
        let mut dep_edges = Vec::new();
        for d in &deps {
            dep_edges.push(DepEdge {
                package: (*d).into(),
                rename: None,
                kind: DepKind::Normal,
                optional: false,
                uses_default_features: true,
                features: Vec::new(),
                target: None,
            });
        }
        for d in &dev_deps {
            dep_edges.push(DepEdge {
                package: (*d).into(),
                rename: None,
                kind: DepKind::Dev,
                optional: false,
                uses_default_features: true,
                features: Vec::new(),
                target: None,
            });
        }
        Package {
            name: name.into(),
            dir: dir.into(),
            description: None,
            targets,
            deps: Some(deps.into_iter().map(String::from).collect()),
            dev_deps: Some(dev_deps.into_iter().map(String::from).collect()),
            features: Some(features),
            dep_edges: Some(dep_edges),
        }
    }

    fn target(name: &str, kind: &str, src: &str, req: &[&str]) -> Target {
        Target {
            name: name.into(),
            kind: vec![kind.into()],
            src_path: src.into(),
            optional_feature: !req.is_empty(),
            required_features: req.iter().map(|s| (*s).into()).collect(),
        }
    }

    #[test]
    fn bin_ir_follows_the_promoted_binary_across_build_dirs() {
        let temp = TempDirGuard::new("atlas-bin-ir").unwrap();
        let dirs = (temp.path().join("target"), temp.path().join("build"));
        let target = dirs.0.join("triple/debug");
        let deps = dirs.1.join("triple/debug/deps");
        fs::create_dir_all(target.join("deps")).unwrap();
        fs::create_dir_all(&deps).unwrap();
        let suffix = std::env::consts::EXE_SUFFIX;
        let linked = target.join(format!("dash-probe{suffix}"));
        fs::write(&linked, b"current").unwrap();
        let record = CargoArtifact {
            package_id: "dash-probe".into(),
            profile: serde_json::Value::Null,
            features: vec![],
            target: ArtifactTarget {
                name: "dash-probe".into(),
                kind: vec!["bin".into()],
                src_path: "src/main.rs".into(),
            },
            filenames: vec![linked.clone()],
            executable: Some(linked.clone()),
        };
        let resolve = || record.llvm_ir(Some(&dirs));
        let legacy = deps.join("dash_probe.ll");
        fs::write(&legacy, b"legacy").unwrap();
        fs::write(target.join("deps/dash_probe.ll"), b"stale").unwrap();
        for hash in ["", "g", "ABC"] {
            fs::copy(&linked, deps.join(format!("dash_probe-{hash}{suffix}"))).unwrap();
        }
        assert_eq!(resolve(), Some(legacy));

        let old = deps.join(format!("dash_probe-bad{suffix}"));
        fs::write(&old, b"earlier").unwrap();
        fs::write(old.with_extension("ll"), b"old IR").unwrap();
        assert_eq!(resolve(), None);
        let current = deps.join(format!("dash_probe-abc1{suffix}"));
        fs::copy(&linked, &current).unwrap();
        assert_eq!(resolve(), None, "missing IR beside the matching copy");
        let ir = current.with_extension("ll");
        fs::write(&ir, b"current IR").unwrap();
        assert_eq!(resolve().as_ref(), Some(&ir));
        fs::copy(&linked, &old).unwrap();
        assert_eq!(resolve(), None, "two identical copies");

        #[cfg(unix)]
        {
            fs::remove_file(&current).unwrap();
            fs::hard_link(&linked, &current).unwrap();
            assert_eq!(resolve().as_ref(), Some(&ir));
            fs::remove_file(ir).unwrap();
            assert_eq!(resolve(), None, "missing IR beside the hard link");
        }
    }

    #[test]
    fn promoted_rlib_selects_the_product_in_either_record_order() {
        let dirs = (PathBuf::from("target"), PathBuf::from("build"));
        let target = MirTarget {
            package: "sample".into(),
            target_name: "sample".into(),
            kind: MirTargetKind::Lib,
            root_file: "src/lib.rs".into(),
        };
        let source = Path::new(&target.root_file);
        let record = |linked: &str, stem: &str| CargoArtifact {
            package_id: "sample".into(),
            profile: serde_json::Value::Null,
            features: vec![],
            target: ArtifactTarget {
                name: "sample".into(),
                kind: vec!["rlib".into(), "cdylib".into()],
                src_path: source.into(),
            },
            filenames: vec![
                linked.into(),
                format!("build/triple/debug/deps/libsample-{stem}.rmeta").into(),
            ],
            executable: None,
        };
        let product = || record("target/triple/debug/libsample.rlib", "product");
        let host = || record("build/triple/debug/deps/libsample-host.rlib", "host");
        let select = |rows: &[CargoArtifact]| {
            root_record(rows, &target, source, Some(&dirs)).and_then(|r| r.llvm_ir(Some(&dirs)))
        };
        for rows in [[host(), product()], [product(), host()]] {
            assert_eq!(
                select(&rows).unwrap(),
                Path::new("build/triple/debug/deps/sample-product.ll")
            );
        }
        assert!(select(&[host()]).is_none());
        assert!(select(&[product(), product()]).is_none());
        assert!(select(&[record("target/debug/libsample.rlib", "wrong-triple")]).is_none());
        let mut others = [product(), host()];
        for other in &mut others {
            other.target.kind = vec!["dylib".into()];
        }
        assert!(select(&others).is_none());
    }

    #[test]
    fn single_pass_matches_separate_and_recovers_missing_mir() {
        let temp = TempDirGuard::new("atlas-compiler-test").unwrap();
        let root = temp.path();
        let manifest = "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n\
            [workspace]\nresolver='2'\nmembers=['consumer']\nexclude=['leaf']\n\
            [dependencies]\nleaf={path='leaf'}\n";
        fs::write(root.join("Cargo.toml"), manifest).unwrap();
        fs::create_dir_all(root.join("leaf/src")).unwrap();
        fs::write(
            root.join("leaf/Cargo.toml"),
            "[package]\nname='leaf'\nversion='0.1.0'\nedition='2024'\n[features]\nproduct=[]\n",
        )
        .unwrap();
        fs::write(
            root.join("leaf/src/lib.rs"),
            "pub const VALUE: u32 = if cfg!(feature=\"product\") { 71379 } else { 43557 };",
        )
        .unwrap();
        fs::create_dir_all(root.join("consumer/src")).unwrap();
        fs::write(
            root.join("consumer/Cargo.toml"),
            "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n\
             [[bin]]\nname='sample'\npath='src/main.rs'\n\
             [dependencies]\nsample={path='..'}\nleaf={path='../leaf',features=['product']}\n\
             [build-dependencies]\nsample={path='..'}\n",
        )
        .unwrap();
        fs::write(
            root.join("consumer/build.rs"),
            "fn main() { assert_eq!(sample::value(), 43557); }",
        )
        .unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(
            root.join("src/lib.rs"),
            r#"
pub struct Guard(pub String);
pub fn value() -> u32 { leaf::VALUE }
impl Drop for Guard { fn drop(&mut self) { self.0.clear(); } }
pub trait Run { fn run(&self) -> usize; }
impl Run for Guard { fn run(&self) -> usize { self.0.len() } }
pub fn dispatch(g: &dyn Run, f: fn(usize)->usize) -> usize { f(g.run()) }
"#,
        )
        .unwrap();
        let main = "fn main() { let g = sample::Guard(String::new()); println!(\"{}\", sample::dispatch(&g, |n| n + 1)); }";
        fs::write(root.join("consumer/src/main.rs"), main).unwrap();
        let workspace = Workspace::load(root).unwrap();
        let config = Config::default();
        let features = Features::default();
        let target = root.join("custom-target");
        let compiler = Compiler {
            dir: root,
            workspace: &workspace,
            config: &config,
            features: &features,
            target_dir: Some(&target),
        };
        let host = crate::scip_cache::rustc_for_ra(root, "rust-analyzer", &["-vV"])
            .unwrap()
            .lines()
            .find_map(|s| s.strip_prefix("host: "))
            .unwrap()
            .to_owned();
        let env = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            target_triple: Some(host),
            ..Default::default()
        };
        let collect = |combined| compiler.collect(&env, Some("rust-analyzer"), combined, false);
        let separate = collect(false);
        let mir = |col: &Collected| col.mir.0.iter().map(|u| u.text.clone()).collect::<Vec<_>>();
        let llvm = |col: &Collected| {
            col.ir
                .as_ref()
                .unwrap()
                .files
                .iter()
                .map(|p| fs::read(p).unwrap())
                .collect::<Vec<_>>()
        };
        let expected = mir(&separate);
        let expected_ir = llvm(&separate);
        assert!(separate.ir.as_ref().unwrap().complete);
        let warm_separate = collect(false);
        assert_eq!(mir(&warm_separate), expected);
        assert!(llvm(&warm_separate) == expected_ir);
        assert_eq!(expected.len(), 2);
        assert_eq!(expected_ir.len(), 2);
        fs::remove_dir_all(&target).unwrap();
        let cargo = cargo_for_ra("rust-analyzer").unwrap();
        let targets = select_product_targets(&workspace, &config, None);
        let plan = compiler.plan(&cargo, &targets, &env).unwrap();
        assert_eq!(
            plan.units
                .iter()
                .filter(|u| u.target.kind == ["lib"])
                .count(),
            1
        );
        let graph = Command::new(&cargo.0)
            .args(&cargo.1)
            .args([
                "build",
                "--workspace",
                "--lib",
                "--bins",
                "--unit-graph",
                "-Zunstable-options",
            ])
            .env("RUSTC_BOOTSTRAP", "1")
            .current_dir(root)
            .output()
            .unwrap();
        let graph: serde_json::Value = serde_json::from_slice(&graph.stdout).unwrap();
        let units: Vec<_> = graph["units"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .filter(|(_, u)| u["target"]["name"] == "sample" && u["target"]["kind"][0] == "lib")
            .collect();
        assert_eq!(units.len(), 2);
        assert_eq!(
            units
                .iter()
                .filter(|(idx, _)| graph["roots"].as_array().unwrap().contains(&(*idx).into()))
                .count(),
            1
        );
        assert_eq!(units[0].1["profile"], units[1].1["profile"]);
        assert_eq!(units[0].1["features"], units[1].1["features"]);
        assert_ne!(units[0].1["dependencies"], units[1].1["dependencies"]);
        let cold_start = std::time::Instant::now();
        let (cold_ir, cold_mir) = compiler
            .collect_mono_ir(&targets, &cargo, Some(&plan))
            .unwrap();
        assert!(cold_ir.complete);
        let cold_time = cold_start.elapsed();
        assert_eq!(
            cold_mir,
            expected.iter().cloned().map(Some).collect::<Vec<_>>()
        );
        let warm_combined = collect(true);
        assert_eq!(warm_combined.times[0].0, "MIR + LLVM IR");
        eprintln!(
            "compiler fixture cold separate {:?}, combined build {cold_time:?}; warm separate {:?}, combined {:?}",
            separate.times, warm_separate.times, warm_combined.times
        );
        assert_eq!(mir(&warm_combined), expected);
        assert!(warm_combined.ir.as_ref().unwrap().complete);
        let files = &warm_combined.ir.as_ref().unwrap().files;
        assert_eq!(files, &cold_ir.files);
        assert_eq!(files.len(), 2);
        let normalize_srcloc = |raw: &[u8]| -> Vec<u8> {
            let text = String::from_utf8_lossy(raw);
            let mut srcloc_ids = std::collections::HashSet::new();
            for part in text.split("!srcloc !").skip(1) {
                let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    srcloc_ids.insert(digits);
                }
            }
            let mut out = String::with_capacity(text.len());
            for line in text.split_inclusive('\n') {
                if let Some((lhs, rhs)) = line.split_once(" = !{i64 ")
                    && let Some(id) = lhs.strip_prefix('!')
                    && srcloc_ids.contains(id)
                    && rhs.trim_end().ends_with('}')
                {
                    let eol = if line.ends_with("\r\n") {
                        "\r\n"
                    } else if line.ends_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    out.push_str(lhs);
                    out.push_str(" = !{i64 <srcloc>}");
                    out.push_str(eol);
                } else {
                    out.push_str(line);
                }
            }
            out.into_bytes()
        };
        for (path, expected) in files.iter().zip(expected_ir) {
            let actual = fs::read(path).unwrap();
            let actual_unit = atlas_extract::mono_ir::parse_unit_ir(
                std::io::BufReader::new(actual.as_slice()),
                root,
                atlas_extract::mono_ir::Lang::Rust,
            )
            .unwrap();
            let expected_unit = atlas_extract::mono_ir::parse_unit_ir(
                std::io::BufReader::new(expected.as_slice()),
                root,
                atlas_extract::mono_ir::Lang::Rust,
            )
            .unwrap();
            assert_eq!(actual_unit, expected_unit, "UnitIr differs: {path:?}");
            assert!(
                normalize_srcloc(&actual) == normalize_srcloc(&expected),
                "LLVM bytes differ beyond !srcloc cookies: {path:?}"
            );
        }
        let warm = || {
            compiler
                .collect_mono_ir(&targets, &cargo, Some(&plan))
                .unwrap()
                .1
        };
        assert_eq!(
            warm(),
            expected.iter().cloned().map(Some).collect::<Vec<_>>()
        );
        let root_ir = files
            .iter()
            .find(|p| fs::read_to_string(p).unwrap().contains("ret i32 71379"))
            .unwrap();
        let host_ir = fs::read_dir(root_ir.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|p| {
                p.extension() == Some(OsStr::new("ll"))
                    && fs::read_to_string(p).unwrap().contains("ret i32 43557")
            })
            .unwrap();
        assert_ne!(root_ir, &host_ir);
        let sidecar = |ir: &Path| -> (Emission, [u8; 32]) {
            serde_json::from_slice(&fs::read(ir.with_extension(MIR_FORMAT)).unwrap()).unwrap()
        };
        let (product, _) = sidecar(root_ir);
        let (sibling, _) = sidecar(&host_ir);
        assert!(product.unit == sibling.unit);
        let saved = fs::read(root_ir.with_extension(MIR_FORMAT)).unwrap();
        fs::copy(
            host_ir.with_extension(MIR_FORMAT),
            root_ir.with_extension(MIR_FORMAT),
        )
        .unwrap();
        assert_eq!(warm().iter().filter(|u| u.is_none()).count(), 1);
        // Even a correctly checksummed sidecar must agree with the invocation's output stem.
        let mixed = Emission {
            rustc_args: sibling.rustc_args,
            ..product
        };
        let digest = emission_digest(&mixed, &fs::read(&mixed.mir).unwrap()).unwrap();
        fs::write(
            root_ir.with_extension(MIR_FORMAT),
            serde_json::to_vec(&(mixed, digest)).unwrap(),
        )
        .unwrap();
        assert_eq!(warm().iter().filter(|u| u.is_none()).count(), 1);
        fs::write(root_ir.with_extension(MIR_FORMAT), saved).unwrap();
        fs::rename(root_ir, root_ir.with_extension("saved")).unwrap();
        assert!(host_ir.is_file());
        for mode in [Some(&plan), None] {
            let (ir, _) = compiler.collect_mono_ir(&targets, &cargo, mode).unwrap();
            assert!(!ir.complete);
            assert_eq!(ir.files.len(), 1);
            assert!(!ir.files.contains(&host_ir));
        }
        fs::rename(root_ir.with_extension("saved"), root_ir).unwrap();
        // A complete, checksummed sidecar from a different unit is still a miss.
        fs::copy(
            files[1].with_extension(MIR_FORMAT),
            files[0].with_extension(MIR_FORMAT),
        )
        .unwrap();
        let mismatched = warm();
        assert!(mismatched.iter().any(Option::is_none));
        assert!(mismatched.iter().any(Option::is_some));
        assert_eq!(mir(&collect(true)), expected);
        fs::remove_file(files[0].with_extension(MIR_FORMAT)).unwrap();
        fs::write(files[1].with_extension("mir"), "corrupt").unwrap();
        assert_eq!(warm(), [None, None]);
        assert_eq!(mir(&collect(true)), expected);
        fs::write(files[1].with_extension(MIR_FORMAT), "{").unwrap();
        assert_eq!(mir(&collect(true)), expected);

        fs::write(
            root.join("Cargo.toml"),
            format!("{manifest}\n[profile.dev.package.sample]\nopt-level=3\n"),
        )
        .unwrap();
        let optimized = collect(true);
        assert_eq!(optimized.times[0].0, "MIR");
        assert_eq!(mir(&optimized), mir(&collect(false)));

        fs::write(root.join("Cargo.toml"), manifest).unwrap();
        fs::write(root.join("consumer/build.rs"),
            r#"fn main() { println!("cargo:rustc-link-arg-bin=sample=atlas_missing_native_library.a"); }"#).unwrap();
        let partial = collect(true);
        assert_eq!(partial.times[0].0, "MIR + LLVM IR");
        assert_eq!(partial.mir.1.targets_collected, 2);
        assert!(!partial.ir.as_ref().unwrap().complete);
        assert_eq!(partial.ir.as_ref().unwrap().files.len(), 1);
        assert_eq!(mir(&partial), mir(&collect(false)));
    }

    #[test]
    fn cargo_for_ra_maps_standard_and_rejects_custom() {
        assert_eq!(
            cargo_for_ra("rust-analyzer"),
            Some(("cargo".into(), vec![]))
        );
        assert_eq!(
            cargo_for_ra("rustup run 1.99.1 rust-analyzer"),
            Some((
                "rustup".into(),
                vec!["run".into(), "1.99.1".into(), "cargo".into()]
            ))
        );
        assert_eq!(cargo_for_ra("cmd /C fake-ra.cmd"), None);
        assert_eq!(cargo_for_ra("/custom/bin/rust-analyzer"), None);
    }

    #[test]
    fn select_product_targets_filters_dev_only_excluded_and_optional_bins() {
        let ws = Workspace {
            packages: vec![
                pkg(
                    "app",
                    "crates/app",
                    vec![
                        target("app", "bin", "crates/app/src/main.rs", &[]),
                        target("opt-bin", "bin", "crates/app/src/bin/opt.rs", &["extra"]),
                        target("app_test", "test", "crates/app/tests/t.rs", &[]),
                    ],
                    vec!["core-lib"],
                    vec!["testkit"],
                    BTreeMap::from([("extra".into(), vec![])]),
                ),
                pkg(
                    "core-lib",
                    "crates/core-lib",
                    vec![target("core_lib", "lib", "crates/core-lib/src/lib.rs", &[])],
                    vec![],
                    vec![],
                    BTreeMap::new(),
                ),
                pkg(
                    "testkit",
                    "crates/testkit",
                    vec![target("testkit", "lib", "crates/testkit/src/lib.rs", &[])],
                    vec!["core-lib"],
                    vec![],
                    BTreeMap::new(),
                ),
                pkg(
                    "xtask",
                    "crates/xtask",
                    vec![target("xtask", "bin", "crates/xtask/src/main.rs", &[])],
                    vec![],
                    vec![],
                    BTreeMap::new(),
                ),
            ],
        };
        let mut cfg = Config::default();
        cfg.exclude.push("crates/xtask/".into());
        let env = BuildEnv::default();

        let res_def = ws.resolve_features(&FeatureRequest::default(), None, None);
        let def = select_product_targets(&ws, &cfg, res_def.as_ref());
        let labels: Vec<String> = def.iter().map(MirTarget::label).collect();
        assert_eq!(labels, ["app:bin:app", "core-lib:lib:core_lib"]);

        cfg.index = Some(atlas_extract::config::IndexConfig {
            features: vec!["extra".into()],
            all_features: false,
            no_default_features: false,
        });
        let req_extra = FeatureRequest::from_index_config(cfg.index.as_ref());
        let res_extra = ws.resolve_features(&req_extra, None, None);
        let with_extra = select_product_targets(&ws, &cfg, res_extra.as_ref());
        let labels_extra: Vec<String> = with_extra.iter().map(MirTarget::label).collect();
        assert_eq!(
            labels_extra,
            ["app:bin:app", "app:bin:opt-bin", "core-lib:lib:core_lib"]
        );
        let _ = env;
    }

    #[test]
    fn unavailable_status_for_external_scip_custom_ra_and_multi_target() {
        let ws = Workspace { packages: vec![] };
        let cfg = Config::default();
        let feats = Features::default();

        let compiler = Compiler {
            dir: Path::new("."),
            workspace: &ws,
            config: &cfg,
            features: &feats,
            target_dir: None,
        };
        let scip_env = BuildEnv {
            index_source: IndexSource::ExternalScip,
            ..BuildEnv::default()
        };
        let (units, rep) = compiler.collect(&scip_env, None, true, false).mir;
        assert!(units.is_empty());
        assert_eq!(rep.status, MirCollectionStatus::Unavailable);
        assert!(
            rep.reason
                .as_deref()
                .is_some_and(|r| r.contains("external-scip"))
        );

        let custom_env = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            ..BuildEnv::default()
        };
        let (_, rep_custom) = compiler
            .collect(&custom_env, Some("cmd /C fake-ra.cmd"), true, false)
            .mir;
        assert_eq!(rep_custom.status, MirCollectionStatus::Unavailable);
        assert!(
            rep_custom
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("custom-rust-analyzer"))
        );

        let multi_env = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            target_multi: Some(vec!["a".into(), "b".into()]),
            ..BuildEnv::default()
        };
        let (_, rep_multi) = compiler
            .collect(&multi_env, Some("rust-analyzer"), true, false)
            .mir;
        assert_eq!(rep_multi.status, MirCollectionStatus::Unavailable);
        assert!(
            rep_multi
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("multi-target"))
        );
    }

    #[test]
    fn direct_rustc_unwraps_outer_cache_wrapper() {
        let args: Vec<OsString> = ["rustc.exe", "--crate-name", "foo"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let (prog, rest) = direct_rustc(OsStr::new("sccache.exe"), &args);
        assert_eq!(prog, OsStr::new("rustc.exe"));
        assert_eq!(rest, &args[1..]);

        let plain: Vec<OsString> = ["--crate-name", "foo"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let (prog, rest) = direct_rustc(OsStr::new("rustc.exe"), &plain);
        assert_eq!(prog, OsStr::new("rustc.exe"));
        assert_eq!(rest, plain.as_slice());
    }

    #[test]
    fn line_tables_and_dep_opt_level_keep_single_pass_and_build_dir_finds_bin_ir() {
        let temp = TempDirGuard::new("atlas-build-env-compat").unwrap();
        let root = temp.path();
        fs::write(
            root.join("Cargo.toml"),
            concat!(
                "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n",
                "[workspace]\n",
                "[profile.dev]\ndebug='line-tables-only'\n",
                "[profile.dev.package.'*']\nopt-level=2\ndebug=false\n",
            ),
        )
        .unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn leaf() -> usize { 1 }\n").unwrap();
        fs::write(
            root.join("src/main.rs"),
            "fn main() { let _ = sample::leaf(); }\n",
        )
        .unwrap();
        let build_dir = root.join("custom-build-dir");
        fs::create_dir(root.join(".cargo")).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            format!(
                "[build]\nbuild-dir = \"{}\"\n",
                build_dir.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        let workspace = Workspace::load(root).unwrap();
        let config = Config::default();
        let features = Features::default();
        let compiler = Compiler {
            dir: root,
            workspace: &workspace,
            config: &config,
            features: &features,
            target_dir: None,
        };
        let host = crate::scip_cache::rustc_for_ra(root, "rust-analyzer", &["-vV"])
            .unwrap()
            .lines()
            .find_map(|s| s.strip_prefix("host: "))
            .unwrap()
            .to_owned();
        let env = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            target_triple: Some(host),
            ..Default::default()
        };
        let collected = compiler.collect(&env, Some("rust-analyzer"), true, false);
        assert_eq!(collected.times[0].0, "MIR + LLVM IR");
        assert_eq!(collected.mir.0.len(), 2);
        let ir = collected.ir.expect("LLVM IR collected under build-dir");
        assert!(
            ir.complete,
            "expected complete IR for lib+bin under build-dir"
        );
        assert_eq!(ir.files.len(), 2);
        assert!(
            ir.files.iter().all(|p| p.starts_with(&build_dir)),
            "expected IR files inside custom build-dir: {:?}",
            ir.files
        );
    }
}
