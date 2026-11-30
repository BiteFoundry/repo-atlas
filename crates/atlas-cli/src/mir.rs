//! Automatic stable `rustc --emit=mir` collection for workspace product library/binary targets.
//!
//! Runs one stable collection path per eligible active product target:
//! `cargo rustc -p <pkg> (--lib | --bin <name>) [--locked] <effective-product-features> -- --emit=mir=<fresh-abs-path>`
//! using the same working directory, Cargo target directory, `RUSTFLAGS`/target configuration, and
//! toolchain as `rust-analyzer`. Each invocation writes to a fresh unique temporary path so stale
//! `.mir` artifacts are never picked up, while Cargo's ordinary dependency cache avoids recompiling
//! dependencies across targets.
use crate::build::Features;
use atlas_extract::cfg::{CfgContext, Tri};
use atlas_extract::conditions::{BuildEnv, IndexSource};
use atlas_extract::config::Config;
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::workspace::{
    DepEdge, DepKind, FeatureRequest, Package, ResolvedFeatures, Workspace,
};
use atlas_extract::{ImplicitDropMirReport, MirCollectionStatus, MirTargetFailure};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const LIB_KINDS: &[&str] = &["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

/// Whether an optional direct normal dependency `edge` of `pkg` is turned on by `enabled_feats`.
fn optional_dep_active(pkg: &Package, edge: &DepEdge, enabled_feats: &BTreeSet<String>) -> bool {
    let alias = edge.alias();
    if enabled_feats.contains(alias) {
        return true;
    }
    let Some(table) = pkg.features.as_ref() else {
        return false;
    };
    let dep_prefix = format!("dep:{alias}");
    let slash_prefix = format!("{alias}/");
    enabled_feats.iter().any(|feat| {
        table
            .get(feat)
            .into_iter()
            .flatten()
            .any(|entry| entry == alias || entry == &dep_prefix || entry.starts_with(&slash_prefix))
    })
}

/// Builds per-package Cargo feature flags matching `resolved.product` (the effective reachable
/// product features of `pkg` and its active direct normal workspace dependencies) so
/// `cargo rustc -p <pkg>` compiles with the exact same `cfg(feature = ...)` as the workspace
/// product build without failing on features declared only on other workspace packages.
fn package_feature_args(
    pkg: &Package,
    features: &Features,
    resolved: Option<&ResolvedFeatures>,
    build_env: &BuildEnv,
) -> Vec<String> {
    let Some(res) = resolved else {
        let mut args = Vec::new();
        if features.all {
            args.push("--all-features".into());
        } else {
            if features.no_default {
                args.push("--no-default-features".into());
            }
            if !features.list.is_empty() {
                args.push("--features".into());
                args.push(features.list.join(","));
            }
        }
        return args;
    };

    let empty = BTreeSet::new();
    let pkg_feats = res.product.get(&pkg.name).unwrap_or(&empty);
    let has_default = pkg
        .features
        .as_ref()
        .is_some_and(|m| m.contains_key("default"));
    let default_on = pkg_feats.contains("default");

    let mut args = Vec::new();
    if has_default && !default_on {
        args.push("--no-default-features".into());
    }

    let mut pass = BTreeSet::new();
    for f in pkg_feats {
        if f != "default" {
            pass.insert(f.clone());
        }
    }

    // Forward effective product features to active direct normal workspace dependencies so
    // `cargo rustc -p <pkg>` compiles them with the same workspace-unified product cfg.
    let target_ctx = CfgContext {
        test: false,
        features: None,
        target: build_env.target_cfg.as_ref(),
    };
    for edge in pkg.dep_edges.iter().flatten() {
        if edge.kind != DepKind::Normal {
            continue;
        }
        if let Some(spec) = edge.target.as_deref()
            && target_ctx.eval_target_spec(spec, build_env.target_triple.as_deref()) == Tri::False
        {
            continue;
        }
        if edge.optional && !optional_dep_active(pkg, edge, pkg_feats) {
            continue;
        }
        let Some(dep_feats) = res.product.get(&edge.package) else {
            continue;
        };
        let alias = edge.alias();
        if !edge.uses_default_features && dep_feats.contains("default") {
            pass.insert(format!("{alias}/default"));
        }
        for f in dep_feats {
            if f != "default" && !edge.features.contains(f) {
                pass.insert(format!("{alias}/{f}"));
            }
        }
    }

    if !pass.is_empty() {
        args.push("--features".into());
        args.push(pass.into_iter().collect::<Vec<_>>().join(","));
    }
    args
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
    let tail: Vec<&str> = lines.into_iter().rev().take(8).collect();
    let mut joined = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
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

#[allow(clippy::too_many_arguments)]
fn emit_target_mir(
    dir: &Path,
    cargo_prog: &str,
    cargo_prefix: &[String],
    target_dir: Option<&Path>,
    feature_args: &[String],
    locked: bool,
    target: &MirTarget,
    dest_file: &Path,
) -> Result<String, String> {
    let dest_abs = std::path::absolute(dest_file).unwrap_or_else(|_| dest_file.to_path_buf());
    let mut cmd = Command::new(cargo_prog);
    cmd.args(cargo_prefix)
        .arg("rustc")
        .args(["-p", &target.package]);
    match target.kind {
        MirTargetKind::Lib => {
            cmd.arg("--lib");
        }
        MirTargetKind::Bin => {
            cmd.args(["--bin", &target.target_name]);
        }
    }
    cmd.args(feature_args);
    if locked {
        cmd.arg("--locked");
    }
    cmd.arg("--")
        .arg(format!("--emit=mir={}", dest_abs.display()))
        .current_dir(dir)
        .stdin(Stdio::null());
    if let Some(td) = target_dir {
        cmd.env("CARGO_TARGET_DIR", td);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("cargo rustc 실행 실패: {e}"))?;
    if !out.status.success() {
        let err = concise_error(&String::from_utf8_lossy(&out.stderr));
        return Err(if err.is_empty() {
            format!("cargo rustc 실패 ({})", out.status)
        } else {
            err
        });
    }
    if !dest_abs.is_file() {
        return Err(format!(
            "cargo rustc가 종료 코드 0으로 끝났지만 새 MIR 파일이 생성되지 않음 ({})",
            dest_abs.display()
        ));
    }
    std::fs::read_to_string(&dest_abs)
        .map_err(|e| format!("생성된 MIR 파일 읽기 실패 ({}): {e}", dest_abs.display()))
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

/// Collects stable `--emit=mir` units for active workspace product library/binary targets in `dir`.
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

    let locked = has_cargo_lock(dir);
    let mut units = Vec::with_capacity(targets.len());
    let mut collected_targets = Vec::with_capacity(targets.len());
    let mut targets_failed = Vec::new();
    let mut total_bytes: u64 = 0;

    for (idx, target) in targets.iter().enumerate() {
        let pkg = workspace
            .packages
            .iter()
            .find(|p| p.name == target.package)
            .expect("selected target package in workspace");
        let feature_args = package_feature_args(pkg, features, resolved.as_ref(), build_env);
        let dest = run_dir.path().join(format!(
            "{idx}-{}-{}.mir",
            target.package,
            target.kind.as_str()
        ));
        match emit_target_mir(
            dir,
            &cargo_prog,
            &cargo_prefix,
            target_dir,
            &feature_args,
            locked,
            target,
            &dest,
        ) {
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
            Err(error) => {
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
    use atlas_extract::workspace::Target;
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
    fn package_feature_args_forwards_effective_product_features_per_package() {
        let ws = Workspace {
            packages: vec![
                pkg(
                    "app",
                    "crates/app",
                    vec![target("app", "bin", "crates/app/src/main.rs", &[])],
                    vec!["guard-lib"],
                    vec![],
                    BTreeMap::new(),
                ),
                pkg(
                    "guard-lib",
                    "crates/guard-lib",
                    vec![target(
                        "guard_lib",
                        "lib",
                        "crates/guard-lib/src/lib.rs",
                        &[],
                    )],
                    vec![],
                    vec![],
                    BTreeMap::from([
                        ("default".into(), vec!["std_drop".into()]),
                        ("std_drop".into(), vec![]),
                        ("alt_drop".into(), vec![]),
                    ]),
                ),
            ],
        };
        let env = BuildEnv::default();

        // Requesting `--no-default-features --features guard-lib/alt_drop`:
        // Because `app` depends on `guard-lib` with `uses_default_features = true`, workspace
        // feature unification keeps `guard-lib/default` (`std_drop`) active!
        let req = FeatureRequest {
            features: vec!["guard-lib/alt_drop".into()],
            all_features: false,
            no_default_features: true,
        };
        let feats = Features::new(&req.features, false, true);
        let res = ws.resolve_features(&req, None, None).unwrap();

        let guard_pkg = ws.packages.iter().find(|p| p.name == "guard-lib").unwrap();
        let app_pkg = ws.packages.iter().find(|p| p.name == "app").unwrap();
        assert_eq!(
            package_feature_args(guard_pkg, &feats, Some(&res), &env),
            vec!["--features", "alt_drop,std_drop"]
        );
        assert_eq!(
            package_feature_args(app_pkg, &feats, Some(&res), &env),
            vec!["--features", "guard-lib/alt_drop,guard-lib/std_drop"]
        );

        // When `app` sets `default-features = false` on `guard-lib`, `--no-default-features`
        // keeps `guard-lib`'s default feature off.
        let mut ws_no_def = ws.clone();
        ws_no_def.packages[0].dep_edges.as_mut().unwrap()[0].uses_default_features = false;
        let res_no_def = ws_no_def.resolve_features(&req, None, None).unwrap();
        let guard_pkg2 = ws_no_def
            .packages
            .iter()
            .find(|p| p.name == "guard-lib")
            .unwrap();
        let app_pkg2 = ws_no_def.packages.iter().find(|p| p.name == "app").unwrap();
        assert_eq!(
            package_feature_args(guard_pkg2, &feats, Some(&res_no_def), &env),
            vec!["--no-default-features", "--features", "alt_drop"]
        );
        assert_eq!(
            package_feature_args(app_pkg2, &feats, Some(&res_no_def), &env),
            vec!["--features", "guard-lib/alt_drop"]
        );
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

    #[test]
    fn collect_mir_real_workspace_complete_partial_and_features() {
        let tmp = TempDirGuard::new("repo-atlas-mir-real-ws").unwrap();
        let ws_dir = tmp.path().join("ws");
        let target_dir = tmp.path().join("target");
        for (rel, body) in [
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"crates/good\", \"crates/app\", \"crates/broken\"]\n",
            ),
            (
                "crates/good/Cargo.toml",
                "[package]\nname = \"good\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nalt = []\n",
            ),
            (
                "crates/good/src/lib.rs",
                "pub struct Guard;\nimpl Drop for Guard { fn drop(&mut self) {} }\npub fn hold() { let _g = Guard; }\n#[cfg(feature = \"alt\")]\npub fn alt_hold() { let _g = Guard; }\n",
            ),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\ngood = { path = \"../good\" }\n",
            ),
            (
                "crates/app/src/main.rs",
                "fn main() { good::hold(); let _g = good::Guard; }\n",
            ),
            (
                "crates/broken/Cargo.toml",
                "[package]\nname = \"broken\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (
                "crates/broken/src/lib.rs",
                "pub fn oops() -> u32 { \"not_a_u32\" }\n",
            ),
        ] {
            let p = ws_dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
        }
        let ws = Workspace::load(&ws_dir).expect("workspace metadata");
        let cfg = Config::default();
        let feats = Features::default();
        let env = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            ..BuildEnv::default()
        };

        // Plant a stale `.mir` file in target/debug/deps for `broken` to prove we never pick up
        // stale MIR files by name or latest timestamp when `cargo rustc` fails.
        let deps_dir = target_dir.join("debug").join("deps");
        std::fs::create_dir_all(&deps_dir).unwrap();
        std::fs::write(deps_dir.join("broken.mir"), "fn oops() -> () {}").unwrap();

        // Partial failure: `good` + `app` succeed, `broken` fails cleanly without aborting.
        let (units, rep) = collect_mir(
            &ws_dir,
            &ws,
            &cfg,
            &feats,
            &env,
            Some("rustup run 1.99.1 rust-analyzer"),
            Some(&target_dir),
        );
        assert_eq!(rep.status, MirCollectionStatus::Partial, "{rep:?}");
        assert_eq!(rep.targets_expected, 3);
        assert_eq!(rep.targets_collected, 2);
        assert_eq!(rep.collected_targets, ["app:bin:app", "good:lib:good"]);
        assert_eq!(rep.targets_failed.len(), 1);
        assert_eq!(rep.targets_failed[0].package, "broken");
        assert!(rep.total_bytes > 0);
        assert_eq!(units.len(), 2);
        let good_mir = units.iter().find(|u| u.package == "good").unwrap();
        assert!(good_mir.text.contains("drop("));
        assert!(!good_mir.text.contains("alt_hold"));

        // Exclude `broken` + enable `--features good/alt`: Complete status (2/2), `alt_hold` appears!
        let mut cfg_alt = Config::default();
        cfg_alt.exclude.push("crates/broken/".into());
        cfg_alt.index = Some(atlas_extract::config::IndexConfig {
            features: vec!["good/alt".into()],
            all_features: false,
            no_default_features: false,
        });
        let feats_alt = Features::new(&["good/alt".into()], false, false);
        let (units_alt, rep_alt) = collect_mir(
            &ws_dir,
            &ws,
            &cfg_alt,
            &feats_alt,
            &env,
            Some("rustup run 1.99.1 rust-analyzer"),
            Some(&target_dir),
        );
        assert_eq!(rep_alt.status, MirCollectionStatus::Complete, "{rep_alt:?}");
        assert_eq!(rep_alt.targets_expected, 2);
        assert_eq!(rep_alt.targets_collected, 2);
        assert!(rep_alt.targets_failed.is_empty());
        let good_alt = units_alt.iter().find(|u| u.package == "good").unwrap();
        assert!(good_alt.text.contains("alt_hold"), "{}", good_alt.text);
    }
}
