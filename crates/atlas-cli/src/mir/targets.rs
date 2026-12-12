use super::*;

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

pub(super) fn product_args(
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
