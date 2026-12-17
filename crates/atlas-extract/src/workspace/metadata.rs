use super::packages::default_true;
use super::{DepEdge, DepKind, Package, Target, Workspace, WorkspaceError};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct RawTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

#[derive(Deserialize)]
struct RawDep {
    name: String,
    #[serde(default)]
    rename: Option<String>,
    /// `null` for a normal dependency, `dev` or `build`
    kind: Option<String>,
    #[serde(default)]
    optional: bool,
    #[serde(default = "default_true")]
    uses_default_features: bool,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    target: Option<String>,
}

#[derive(Deserialize)]
struct RawPackage {
    name: String,
    manifest_path: PathBuf,
    description: Option<String>,
    targets: Vec<RawTarget>,
    #[serde(default)]
    dependencies: Vec<RawDep>,
    #[serde(default)]
    features: std::collections::HashMap<String, Vec<String>>,
}

/// Package features turned on by `default`, expanded transitively within the package.
fn default_features(
    features: &std::collections::HashMap<String, Vec<String>>,
) -> std::collections::HashSet<String> {
    let mut on = std::collections::HashSet::new();
    let mut stack = Vec::new();
    if features.contains_key("default") {
        on.insert("default".to_string());
        stack.push("default");
    }
    while let Some(name) = stack.pop() {
        for entry in features.get(name).into_iter().flatten() {
            if entry.contains('/') || entry.starts_with("dep:") {
                continue;
            }
            if on.insert(entry.clone()) {
                stack.push(entry.as_str());
            }
        }
    }
    on
}

#[derive(Deserialize)]
struct RawMetadata {
    packages: Vec<RawPackage>,
    workspace_root: PathBuf,
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

impl Workspace {
    /// Runs `cargo metadata --no-deps` in `root`.
    pub fn load(root: &Path) -> Result<Self, WorkspaceError> {
        Ok(Self::load_with_metadata(root)?.0)
    }

    /// [`Workspace::load`] and the whole `cargo metadata` output, for what else the build reads from
    /// it (the target folders, the feature names cargo takes) without running cargo again.
    pub fn load_with_metadata(root: &Path) -> Result<(Self, serde_json::Value), WorkspaceError> {
        let out = std::process::Command::new("cargo")
            .args([
                "metadata",
                "--format-version",
                "1",
                "--no-deps",
                "--offline",
            ])
            .current_dir(root)
            .output()
            .map_err(WorkspaceError::Spawn)?;
        if !out.status.success() {
            return Err(WorkspaceError::Failed(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        let value: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        Ok((Self::from_raw(RawMetadata::deserialize(&value)?), value))
    }

    pub fn from_metadata(json: &str) -> Result<Self, WorkspaceError> {
        Ok(Self::from_raw(serde_json::from_str(json)?))
    }

    fn from_raw(m: RawMetadata) -> Self {
        let root = &m.workspace_root;
        let members: std::collections::HashSet<String> =
            m.packages.iter().map(|p| p.name.clone()).collect();
        let mut packages: Vec<Package> = m
            .packages
            .into_iter()
            .map(|p| {
                let defaults = default_features(&p.features);
                let mut deps = Vec::new();
                let mut dev_deps = Vec::new();
                let mut dep_edges = Vec::new();
                for d in p.dependencies {
                    if !members.contains(&d.name) {
                        continue;
                    }
                    let kind = match d.kind.as_deref() {
                        None => {
                            deps.push(d.name.clone());
                            DepKind::Normal
                        }
                        Some("dev") => {
                            dev_deps.push(d.name.clone());
                            DepKind::Dev
                        }
                        Some("build") => DepKind::Build,
                        _ => continue,
                    };
                    let mut feats = d.features;
                    feats.sort();
                    feats.dedup();
                    dep_edges.push(DepEdge {
                        package: d.name,
                        rename: d.rename,
                        kind,
                        optional: d.optional,
                        uses_default_features: d.uses_default_features,
                        features: feats,
                        target: d.target,
                    });
                }
                deps.sort();
                deps.dedup();
                dev_deps.sort();
                dev_deps.dedup();
                dep_edges.sort();
                dep_edges.dedup();
                let features: BTreeMap<String, Vec<String>> = p
                    .features
                    .into_iter()
                    .map(|(k, mut v)| {
                        v.sort();
                        v.dedup();
                        (k, v)
                    })
                    .collect();
                Package {
                    name: p.name,
                    dir: rel(root, p.manifest_path.parent().unwrap_or(root)),
                    description: p
                        .description
                        .map(|d| d.trim().to_string())
                        .filter(|d| !d.is_empty()),
                    targets: p
                        .targets
                        .into_iter()
                        .map(|t| {
                            let optional_feature = !t.required_features.is_empty()
                                && t.required_features.iter().any(|f| !defaults.contains(f));
                            let mut required_features = t.required_features;
                            required_features.sort();
                            required_features.dedup();
                            Target {
                                name: t.name,
                                kind: t.kind,
                                src_path: rel(root, &t.src_path),
                                optional_feature,
                                required_features,
                            }
                        })
                        .collect(),
                    deps: Some(deps),
                    dev_deps: Some(dev_deps),
                    features: Some(features),
                    dep_edges: Some(dep_edges),
                }
            })
            .collect();
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        Self { packages }
    }
}
