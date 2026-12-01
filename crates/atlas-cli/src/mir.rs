//! Batch span-aware MIR collection for workspace product libraries and binaries.
use crate::build::Features;
use atlas_extract::conditions::{BuildEnv, IndexSource};
use atlas_extract::config::Config;
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::workspace::{FeatureRequest, ResolvedFeatures, Workspace};
use atlas_extract::{ImplicitDropMirReport, MirCollectionStatus, MirTargetFailure};
use std::collections::HashSet;
use std::ffi::OsStr;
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
    package: String,
    crate_name: String,
    kind: MirTargetKind,
    source: PathBuf,
}

pub fn wrapper_entry() -> Option<ExitCode> {
    let result = if std::env::var_os(MONO_WRAPPER).is_some() {
        run_mono_wrapper()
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
    if product
        && std::env::var_os("CARGO_PRIMARY_PACKAGE").is_some()
        && let Some(emit) = args.iter_mut().find(|arg| {
            arg.to_str()
                .and_then(|a| a.strip_prefix("--emit="))
                .is_some_and(|modes| modes.split(',').any(|mode| mode == "link"))
        })
    {
        emit.push(",llvm-ir");
        // A profile can explicitly request multiple CGUs, which produces separate,
        // differently named .ll files. Use the same single module layout as the oracle.
        args.extend(
            [
                "-Copt-level=0",
                "-Cdebuginfo=1",
                "-Csymbol-mangling-version=v0",
                "-Ccodegen-units=1",
            ]
            .map(std::ffi::OsString::from),
        );
    }
    Ok(Command::new(rustc)
        .args(args)
        .env_remove(MONO_WRAPPER)
        .status()?)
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
        if let Some((idx, _)) = targets.iter().enumerate().find(|(_, target)| {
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
            let dest = dir.join(format!("{idx}.mir"));
            let mir = cmd
                .env("RUSTC_BOOTSTRAP", "1")
                .args([
                    "-Zunpretty=mir",
                    "-Zmir-include-spans=yes",
                    "-Ztrim-diagnostic-paths=no",
                ])
                .stdout(std::fs::File::create(&dest)?)
                .status();
            if !mir.is_ok_and(|exit| exit.success()) {
                drop(cmd);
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
) -> anyhow::Result<std::process::Output> {
    let root = std::path::absolute(dir)?;
    let requested: Vec<_> = targets
        .iter()
        .map(|t| WrapperTarget {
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
    let exe = std::env::current_exe()?;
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
    target: ArtifactTarget,
    filenames: Vec<PathBuf>,
    executable: Option<PathBuf>,
}

#[derive(serde::Deserialize)]
struct ArtifactTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

impl CargoArtifact {
    fn llvm_ir(&self) -> Option<PathBuf> {
        if let Some(meta) = self
            .filenames
            .iter()
            .find(|file| file.extension().is_some_and(|ext| ext == "rmeta"))
        {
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
        Some(linked.parent()?.join("deps").join(format!("{name}.ll")))
    }
}

/// Link product targets in the regular Cargo target directory so warm builds can reuse codegen
/// as well as dependencies. Cargo reports fresh artifacts too, allowing their IR to be reused.
pub fn collect_mono_ir(
    dir: &Path,
    workspace: &Workspace,
    config: &Config,
    features: &Features,
    build_env: &BuildEnv,
    used_ra: Option<&str>,
    target_dir: Option<&Path>,
) -> anyhow::Result<atlas_extract::mono_ir::Input> {
    let mut ir = atlas_extract::mono_ir::Input {
        workspace: std::path::absolute(dir)?,
        ..Default::default()
    };
    if build_env.index_source == IndexSource::ExternalScip || build_env.target_multi.is_some() {
        return Ok(ir);
    }
    let Some((cargo, prefix)) = used_ra.and_then(cargo_for_ra) else {
        return Ok(ir);
    };
    let req = FeatureRequest::from_index_config(config.index.as_ref());
    let resolved = workspace.resolve_features(
        &req,
        build_env.target_cfg.as_ref(),
        build_env.target_triple.as_deref(),
    );
    let targets = select_product_targets(workspace, config, resolved.as_ref());
    if targets.is_empty() {
        return Ok(ir);
    }
    let mut cmd = Command::new(cargo);
    cmd.args(prefix)
        .args(["build", "--message-format=json-render-diagnostics"]);
    product_args(&mut cmd, dir, target_dir, features, workspace, &targets);
    let out = cmd
        .env("RUSTC_WORKSPACE_WRAPPER", std::env::current_exe()?)
        .env(MONO_WRAPPER, "1")
        .output()?;
    let records: Vec<_> = out
        .stdout
        .split(|&byte| byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<CargoArtifact>(line).ok())
        .collect();
    for target in &targets {
        let source = ir.workspace.join(&target.root_file);
        let mut found = records
            .iter()
            .filter(|record| {
                record.target.name == target.target_name
                    && record.target.src_path == source
                    && record.target.kind.iter().any(|k| match target.kind {
                        MirTargetKind::Bin => k == "bin",
                        MirTargetKind::Lib => LIB_KINDS.contains(&k.as_str()),
                    })
            })
            .filter_map(CargoArtifact::llvm_ir)
            .filter(|file| file.is_file());
        if let (Some(file), None) = (found.next(), found.next()) {
            ir.files.push(file);
        }
    }
    ir.files.sort();
    ir.files.dedup();
    ir.complete = out.status.success() && ir.files.len() == targets.len();
    if !ir.complete {
        let error = concise_error(&String::from_utf8_lossy(&out.stderr));
        eprintln!("LLVM IR {}/{}: {error}", ir.files.len(), targets.len());
    }
    ir.expected_targets = targets.len();
    Ok(ir)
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

/// Collects span-aware `--emit=mir` units for active workspace product library/binary targets in `dir`.
///
/// Never aborts the build: returns collected units plus an [`ImplicitDropMirReport`] describing
/// complete, partial, failed, or unavailable coverage.
pub fn collect_mir(
    dir: &Path,
    workspace: &Workspace,
    config: &Config,
    features: &Features,
    build_env: &BuildEnv,
    used_ra: Option<&str>,
    target_dir: Option<&Path>,
) -> (Vec<MirUnit>, ImplicitDropMirReport) {
    if build_env.index_source == IndexSource::ExternalScip {
        return unavailable("external-scip: 외부 --scip 입력은 컴파일러 MIR을 수집하지 않음");
    }
    if let Some(multi) = &build_env.target_multi {
        return unavailable(format!(
            "multi-target: .cargo/config.toml에 복수 target이 설정되어 단일 target으로 MIR을 수집할 수 없음 ({})",
            multi.join(", ")
        ));
    }
    let Some(ra) = used_ra else {
        return unavailable(
            "rust-analyzer 명령 정보가 없어 대응하는 cargo 툴체인을 확인할 수 없음",
        );
    };
    let Some((cargo_prog, cargo_prefix)) = cargo_for_ra(ra) else {
        return unavailable(format!(
            "custom-rust-analyzer: 사용자 지정 --rust-analyzer 명령({ra})에 대응하는 cargo/rustc 툴체인을 확인할 수 없음"
        ));
    };

    let req = FeatureRequest::from_index_config(config.index.as_ref());
    let resolved = workspace.resolve_features(
        &req,
        build_env.target_cfg.as_ref(),
        build_env.target_triple.as_deref(),
    );
    let targets = select_product_targets(workspace, config, resolved.as_ref());
    if targets.is_empty() {
        return (
            Vec::new(),
            ImplicitDropMirReport {
                status: MirCollectionStatus::Complete,
                reason: None,
                targets_expected: 0,
                targets_collected: 0,
                collected_targets: Vec::new(),
                targets_failed: Vec::new(),
                total_bytes: 0,
            },
        );
    }

    let Ok(run_dir) = TempDirGuard::new("repo-atlas-mir") else {
        let targets_failed = targets
            .iter()
            .map(|t| MirTargetFailure {
                package: t.package.clone(),
                target_name: t.target_name.clone(),
                kind: t.kind.as_str().into(),
                root_file: t.root_file.clone(),
                error: "MIR 임시 폴더를 만들지 못함".into(),
            })
            .collect();
        return (
            Vec::new(),
            ImplicitDropMirReport {
                status: MirCollectionStatus::Failed,
                reason: Some("MIR 임시 폴더를 만들지 못함".into()),
                targets_expected: targets.len(),
                targets_collected: 0,
                collected_targets: Vec::new(),
                targets_failed,
                total_bytes: 0,
            },
        );
    };

    let mut cmd = Command::new(cargo_prog);
    cmd.args(cargo_prefix);
    let batch_error = match emit_workspace_mir(
        dir,
        cmd,
        target_dir,
        features,
        workspace,
        &targets,
        run_dir.path(),
    ) {
        Ok(out) if out.status.success() => None,
        Ok(out) => Some(concise_error(&String::from_utf8_lossy(&out.stderr))),
        Err(err) => Some(format!("cargo check 실행 실패: {err}")),
    };
    let mut units = Vec::with_capacity(targets.len());
    let mut collected_targets = Vec::with_capacity(targets.len());
    let mut targets_failed = Vec::new();
    let mut total_bytes: u64 = 0;

    for (idx, target) in targets.iter().enumerate() {
        let dest = run_dir.path().join(format!("{idx}.mir"));
        match std::fs::read_to_string(&dest) {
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

        let scip_env = BuildEnv {
            index_source: IndexSource::ExternalScip,
            ..BuildEnv::default()
        };
        let (units, rep) = collect_mir(Path::new("."), &ws, &cfg, &feats, &scip_env, None, None);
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
        let (_, rep_custom) = collect_mir(
            Path::new("."),
            &ws,
            &cfg,
            &feats,
            &custom_env,
            Some("cmd /C fake-ra.cmd"),
            None,
        );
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
        let (_, rep_multi) = collect_mir(
            Path::new("."),
            &ws,
            &cfg,
            &feats,
            &multi_env,
            Some("rust-analyzer"),
            None,
        );
        assert_eq!(rep_multi.status, MirCollectionStatus::Unavailable);
        assert!(
            rep_multi
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("multi-target"))
        );
    }
}
