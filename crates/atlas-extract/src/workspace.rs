//! The cargo workspace: member packages and their targets, from `cargo metadata`. Paths are kept
//! relative to the workspace root so that the result does not depend on where the checkout is.
use crate::BuildUnit;
use crate::cfg::{CfgContext, TargetCfg, Tri};
use atlas_common::config::IndexConfig;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub name: String,
    /// `lib`, `bin`, `test`, `example`, `bench`, `proc-macro`, …
    pub kind: Vec<String>,
    /// relative to the workspace root
    pub src_path: String,
    /// `true` when the target requires a cargo feature that the package's `default` feature set
    /// does not turn on (`cargo build` / `cargo install` with default features skips it).
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional_feature: bool,
    /// `required-features` from `cargo metadata` (empty when none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_features: Vec<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_true(b: &bool) -> bool {
    *b
}

fn default_true() -> bool {
    true
}

/// Kind of a Cargo dependency edge inside the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DepKind {
    Normal,
    Dev,
    Build,
}

/// One dependency edge from a workspace package to another workspace package.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DepEdge {
    /// Target workspace package name.
    pub package: String,
    /// Dependency alias when renamed in `Cargo.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename: Option<String>,
    pub kind: DepKind,
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub uses_default_features: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl DepEdge {
    /// The dependency name used in `Cargo.toml` feature syntax (`rename` if set, else `package`).
    pub fn alias(&self) -> &str {
        self.rename.as_deref().unwrap_or(self.package.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    /// directory relative to the workspace root ("" for the root package)
    pub dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub targets: Vec<Target>,
    /// the workspace packages it depends on (normal dependencies, not dev or build); `None` when
    /// not known (a workspace file written before this was recorded)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deps: Option<Vec<String>>,
    /// the workspace packages it depends on as dev-dependencies; `None` when not known
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_deps: Option<Vec<String>>,
    /// Feature table from `Cargo.toml` (`feature -> enabled entries`), sorted. `None` when not
    /// known (a workspace file written before this was recorded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<BTreeMap<String, Vec<String>>>,
    /// Detailed workspace dependency edges (normal, dev, build) with feature activation info.
    /// `None` when not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dep_edges: Option<Vec<DepEdge>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    /// sorted by name
    pub packages: Vec<Package>,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("cargo metadata 실행 실패: {0}")]
    Spawn(std::io::Error),
    #[error("cargo metadata 실패: {0}")]
    Failed(String),
    #[error("cargo metadata 출력 형식: {0}")]
    Json(#[from] serde_json::Error),
}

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

fn has_root_target(p: &Package) -> bool {
    p.targets.iter().any(|t| {
        t.kind
            .iter()
            .any(|k| matches!(k.as_str(), "bin" | "cdylib" | "staticlib"))
    })
}

pub(crate) struct BinaryClosures<'a> {
    pub linked: Vec<HashSet<&'a str>>,
    pub bin_src: HashMap<(&'a str, &'a str), u16>,
}

fn normal_closure<'a>(
    deps: &HashMap<&str, &'a [String]>,
    roots: impl IntoIterator<Item = &'a str>,
) -> HashSet<&'a str> {
    let mut seen: HashSet<_> = roots.into_iter().collect();
    let mut stack: Vec<_> = seen.iter().copied().collect();
    while let Some(n) = stack.pop() {
        for d in deps.get(n).into_iter().flat_map(|v| v.iter()) {
            if seen.insert(d.as_str()) {
                stack.push(d);
            }
        }
    }
    seen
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
        Self::from_metadata(&String::from_utf8_lossy(&out.stdout))
    }

    pub fn from_metadata(json: &str) -> Result<Self, WorkspaceError> {
        let m: RawMetadata = serde_json::from_str(json)?;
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
        Ok(Self { packages })
    }

    /// Packages with a `bin`, `cdylib` or `staticlib` target, and every workspace package they
    /// reach through normal dependencies. `None` when dependencies are not known.
    fn linked_from_roots(&self) -> Option<std::collections::HashSet<&str>> {
        let deps = self.normal_deps()?;
        let roots = self.packages.iter().filter(|p| has_root_target(p));
        Some(normal_closure(&deps, roots.map(|p| p.name.as_str())))
    }

    fn normal_deps(&self) -> Option<HashMap<&str, &[String]>> {
        self.packages
            .iter()
            .map(|p| Some((p.name.as_str(), p.deps.as_deref()?)))
            .collect()
    }

    /// Distinct sets of workspace packages linked by product roots. Only a binary main
    /// seeds propagation; a library root can also be called inside another binary.
    pub(crate) fn binary_closures(&self) -> Option<BinaryClosures<'_>> {
        let roots = self.packages.iter().filter(|p| has_root_target(p));
        roots.clone().nth(1)?;
        let deps = self.normal_deps()?;
        let mut linked = Vec::new();
        let mut bin_src = HashMap::new();
        for p in roots {
            let set = normal_closure(&deps, [p.name.as_str()]);
            let idx = linked.iter().position(|s| *s == set).unwrap_or_else(|| {
                linked.push(set);
                linked.len() - 1
            });
            let cid = u16::try_from(idx).ok()?;
            for t in p
                .targets
                .iter()
                .filter(|t| t.kind.iter().any(|k| k == "bin"))
            {
                bin_src.insert((p.name.as_str(), t.src_path.as_str()), cid);
            }
        }
        (linked.len() > 1).then_some(BinaryClosures { linked, bin_src })
    }

    /// Workspace library crates (no `bin`, `cdylib` or `staticlib` target) that are only used
    /// through dev-dependencies inside the workspace (including helper crates depended on only by
    /// other dev-only crates). Empty when `deps` or `dev_deps` are not known.
    pub fn dev_only_crates(&self) -> std::collections::HashSet<&str> {
        use std::collections::{HashMap, HashSet};
        let Some(linked) = self.linked_from_roots() else {
            return HashSet::new();
        };
        if self.packages.iter().any(|p| p.dev_deps.is_none()) {
            return HashSet::new();
        }
        let mut norm_rdeps: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut dev_rdeps: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut dev_of: HashMap<&str, HashSet<&str>> = HashMap::new();
        for p in &self.packages {
            let from = p.name.as_str();
            for d in p.deps.iter().flatten() {
                norm_rdeps.entry(d.as_str()).or_default().push(from);
            }
            for d in p.dev_deps.iter().flatten() {
                dev_rdeps.entry(d.as_str()).or_default().push(from);
                dev_of.entry(from).or_default().insert(d.as_str());
            }
        }
        let mut dev_only: HashSet<&str> = HashSet::new();
        loop {
            let mut added = false;
            for p in &self.packages {
                let name = p.name.as_str();
                if dev_only.contains(name) || has_root_target(p) || linked.contains(name) {
                    continue;
                }
                let nr = norm_rdeps.get(name).map_or(&[][..], Vec::as_slice);
                if !nr.iter().all(|q| dev_only.contains(q)) {
                    continue;
                }
                let has_dev = dev_rdeps.get(name).is_some_and(|v| !v.is_empty());
                let only_dev_helper = !nr.is_empty()
                    && !dev_of
                        .get(name)
                        .is_some_and(|ds| nr.iter().any(|q| ds.contains(q)));
                if has_dev || only_dev_helper {
                    dev_only.insert(name);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        dev_only
    }

    /// Workspace library crates (no `bin`, `cdylib` or `staticlib` target) that are neither linked
    /// into any root target nor dev-only: libraries meant to be used outside the workspace.
    /// Empty when `deps` or `dev_deps` are not known.
    pub fn outside_workspace_crates(&self) -> std::collections::HashSet<&str> {
        let Some(linked) = self.linked_from_roots() else {
            return std::collections::HashSet::new();
        };
        if self.packages.iter().any(|p| p.dev_deps.is_none()) {
            return std::collections::HashSet::new();
        }
        let dev_only = self.dev_only_crates();
        self.packages
            .iter()
            .map(|p| p.name.as_str())
            .filter(|n| !linked.contains(n) && !dev_only.contains(n))
            .collect()
    }

    /// For each package, the packages one program can hold together with it: some workspace
    /// package depends on both (directly or not), or one is the other. `None` when a package's
    /// dependencies are not known.
    pub fn linkable(
        &self,
    ) -> Option<std::collections::HashMap<&str, std::collections::HashSet<&str>>> {
        use std::collections::{HashMap, HashSet};
        let deps = self.normal_deps()?;
        let mut out: HashMap<&str, HashSet<&str>> = HashMap::new();
        for p in &self.packages {
            // everything this package's program holds
            let seen = normal_closure(&deps, [p.name.as_str()]);
            for &a in &seen {
                out.entry(a).or_default().extend(seen.iter().copied());
            }
        }
        Some(out)
    }

    /// The package whose directory holds `file` (the deepest one, for nested packages).
    pub fn package_of(&self, file: &str) -> Option<&Package> {
        self.packages
            .iter()
            .filter(|p| p.dir.is_empty() || file.starts_with(&format!("{}/", p.dir)))
            .max_by_key(|p| p.dir.len())
    }

    /// `file` relative to its package directory.
    pub fn in_package<'a>(&self, file: &'a str) -> &'a str {
        match self.package_of(file) {
            Some(p) if !p.dir.is_empty() => &file[p.dir.len() + 1..],
            _ => file,
        }
    }

    /// True when every package carries `features` and `dep_edges` from `cargo metadata`.
    pub fn has_feature_metadata(&self) -> bool {
        self.packages
            .iter()
            .all(|p| p.features.is_some() && p.dep_edges.is_some())
    }

    /// Resolves effective workspace features separately for product builds (normal + build
    /// dependencies of non-dev-only packages) and dev/test builds (including dev-dependencies),
    /// plus a product feature map for each enabled Cargo target.
    ///
    /// Returns `None` when the workspace lacks feature/dependency metadata (older `workspace.json`).
    pub fn resolve_features(
        &self,
        req: &FeatureRequest,
        target_cfg: Option<&TargetCfg>,
        target_triple: Option<&str>,
    ) -> Option<ResolvedFeatures> {
        if !self.has_feature_metadata() {
            return None;
        }
        let dev_only = self.dev_only_crates();
        let all_roots: Vec<&str> = self.packages.iter().map(|p| p.name.as_str()).collect();
        let prod_roots: Vec<&str> = self
            .packages
            .iter()
            .map(|p| p.name.as_str())
            .filter(|n| !dev_only.contains(n))
            .collect();

        let (product, _) =
            self.resolve_for_roots(&prod_roots, req, target_cfg, target_triple, false, true);
        let (dev, _) =
            self.resolve_for_roots(&all_roots, req, target_cfg, target_triple, true, true);

        let mut per_program = Vec::new();
        for (pi, pkg) in self.packages.iter().enumerate() {
            if dev_only.contains(pkg.name.as_str()) {
                continue;
            }
            let (features, linked) =
                self.resolve_for_roots(&[&pkg.name], req, target_cfg, target_triple, false, false);
            let enabled = |p: &Package, t: &Target| {
                t.required_features
                    .iter()
                    .all(|f| features[&p.name].contains(f))
            };
            let mut libs = Vec::new();
            for (pi, dep) in self
                .packages
                .iter()
                .enumerate()
                .filter(|(_, p)| linked.contains(&p.name))
            {
                for (ti, target) in dep.targets.iter().enumerate() {
                    if target
                        .kind
                        .iter()
                        .any(|k| matches!(k.as_str(), "lib" | "rlib" | "dylib"))
                        && enabled(dep, target)
                    {
                        libs.push((pi, ti));
                    }
                }
            }
            for (ti, target) in pkg.targets.iter().enumerate() {
                let kinds = ["bin", "lib", "rlib", "dylib", "cdylib", "staticlib"];
                if !target.kind.iter().any(|k| kinds.contains(&k.as_str())) || !enabled(pkg, target)
                {
                    continue;
                }
                let unit = (pi, ti);
                let units = libs
                    .iter()
                    .copied()
                    .filter(|&lib| lib != unit)
                    .chain([unit])
                    .collect();
                per_program.push(ProgramFeatures {
                    root: pkg.name.clone(),
                    unit,
                    units,
                    linked: linked.clone(),
                    features: features.clone(),
                });
            }
        }

        Some(ResolvedFeatures {
            product,
            dev,
            per_program,
        })
    }

    /// Fixed-point Cargo feature resolver over workspace packages starting from `roots`.
    /// Returns `(features_by_package, active_normal_packages)`.
    fn resolve_for_roots(
        &self,
        roots: &[&str],
        req: &FeatureRequest,
        target_cfg: Option<&TargetCfg>,
        target_triple: Option<&str>,
        include_dev: bool,
        include_build: bool,
    ) -> (BTreeMap<String, BTreeSet<String>>, HashSet<String>) {
        let by_name: HashMap<&str, &Package> =
            self.packages.iter().map(|p| (p.name.as_str(), p)).collect();
        let root_set: HashSet<&str> = roots.iter().copied().collect();
        let target_eval_ctx = CfgContext {
            test: include_dev,
            features: None,
            target: target_cfg,
        };

        let mut active_pkgs: HashSet<&str> = roots.iter().copied().collect();
        let mut linked_normal: HashSet<&str> = roots.iter().copied().collect();
        let mut enabled: BTreeMap<&str, BTreeSet<String>> = self
            .packages
            .iter()
            .map(|p| (p.name.as_str(), BTreeSet::new()))
            .collect();
        let mut enabled_opt: HashMap<&str, HashSet<usize>> = HashMap::new();
        let mut initialized_req: HashSet<&str> = HashSet::new();

        let edge_eligible = |pkg: &str, edge: &DepEdge| -> bool {
            let kind_ok = match edge.kind {
                DepKind::Normal => true,
                DepKind::Build => include_build,
                DepKind::Dev => include_dev && root_set.contains(pkg),
            };
            if !kind_ok {
                return false;
            }
            edge.target.as_deref().is_none_or(|spec| {
                target_eval_ctx.eval_target_spec(spec, target_triple) != Tri::False
            })
        };

        loop {
            let mut changed = false;
            let current_active: Vec<&str> = active_pkgs.iter().copied().collect();
            for pkg_name in current_active {
                let Some(pkg) = by_name.get(pkg_name).copied() else {
                    continue;
                };
                let Some(pkg_feats) = pkg.features.as_ref() else {
                    continue;
                };
                let Some(pkg_edges) = pkg.dep_edges.as_ref() else {
                    continue;
                };

                // Apply workspace-level requested features once per active package.
                if initialized_req.insert(pkg_name) {
                    if req.all_features {
                        for k in pkg_feats.keys() {
                            changed |= enabled.entry(pkg_name).or_default().insert(k.clone());
                        }
                    } else {
                        if !req.no_default_features
                            && root_set.contains(pkg_name)
                            && pkg_feats.contains_key("default")
                        {
                            changed |= enabled
                                .entry(pkg_name)
                                .or_default()
                                .insert("default".to_string());
                        }
                        for spec in &req.features {
                            match spec.split_once('/') {
                                None => {
                                    if pkg_feats.contains_key(spec) {
                                        changed |= enabled
                                            .entry(pkg_name)
                                            .or_default()
                                            .insert(spec.clone());
                                    }
                                }
                                Some((target_pkg, feat)) => {
                                    if target_pkg == pkg_name && pkg_feats.contains_key(feat) {
                                        changed |= enabled
                                            .entry(pkg_name)
                                            .or_default()
                                            .insert(feat.to_string());
                                    } else if !by_name.contains_key(target_pkg) {
                                        // Dependency alias syntax `dep/feat` pointing to a workspace dep
                                        for (idx, edge) in pkg_edges.iter().enumerate() {
                                            if edge.alias() == target_pkg
                                                && edge_eligible(pkg_name, edge)
                                            {
                                                if edge.optional {
                                                    changed |= enabled_opt
                                                        .entry(pkg_name)
                                                        .or_default()
                                                        .insert(idx);
                                                }
                                                if by_name
                                                    .get(edge.package.as_str())
                                                    .and_then(|p| p.features.as_ref())
                                                    .is_some_and(|fs| fs.contains_key(feat))
                                                {
                                                    changed |= enabled
                                                        .entry(edge.package.as_str())
                                                        .or_default()
                                                        .insert(feat.to_string());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Expand enabled features of `pkg_name`.
                let active_feats: Vec<String> = enabled
                    .get(pkg_name)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default();
                for feat in active_feats {
                    let Some(entries) = pkg_feats.get(&feat) else {
                        continue;
                    };
                    for entry in entries {
                        if let Some(alias) = entry.strip_prefix("dep:") {
                            for (idx, edge) in pkg_edges.iter().enumerate() {
                                if edge.alias() == alias
                                    && edge.optional
                                    && edge_eligible(pkg_name, edge)
                                {
                                    changed |= enabled_opt.entry(pkg_name).or_default().insert(idx);
                                }
                            }
                        } else if let Some((alias, sub)) = entry.split_once("?/") {
                            for (idx, edge) in pkg_edges.iter().enumerate() {
                                let is_on = !edge.optional
                                    || enabled_opt.get(pkg_name).is_some_and(|s| s.contains(&idx));
                                if edge.alias() == alias
                                    && is_on
                                    && edge_eligible(pkg_name, edge)
                                    && by_name
                                        .get(edge.package.as_str())
                                        .and_then(|p| p.features.as_ref())
                                        .is_some_and(|fs| fs.contains_key(sub))
                                {
                                    changed |= enabled
                                        .entry(edge.package.as_str())
                                        .or_default()
                                        .insert(sub.to_string());
                                }
                            }
                        } else if let Some((alias, sub)) = entry.split_once('/') {
                            for (idx, edge) in pkg_edges.iter().enumerate() {
                                if edge.alias() == alias && edge_eligible(pkg_name, edge) {
                                    if edge.optional {
                                        changed |=
                                            enabled_opt.entry(pkg_name).or_default().insert(idx);
                                    }
                                    if by_name
                                        .get(edge.package.as_str())
                                        .and_then(|p| p.features.as_ref())
                                        .is_some_and(|fs| fs.contains_key(sub))
                                    {
                                        changed |= enabled
                                            .entry(edge.package.as_str())
                                            .or_default()
                                            .insert(sub.to_string());
                                    }
                                }
                            }
                        } else {
                            if pkg_feats.contains_key(entry) {
                                changed |=
                                    enabled.entry(pkg_name).or_default().insert(entry.clone());
                            }
                            for (idx, edge) in pkg_edges.iter().enumerate() {
                                if edge.alias() == entry
                                    && edge.optional
                                    && edge_eligible(pkg_name, edge)
                                {
                                    changed |= enabled_opt.entry(pkg_name).or_default().insert(idx);
                                }
                            }
                        }
                    }
                }

                // Propagate along active dependency edges.
                for (idx, edge) in pkg_edges.iter().enumerate() {
                    if !edge_eligible(pkg_name, edge) {
                        continue;
                    }
                    if edge.optional && !enabled_opt.get(pkg_name).is_some_and(|s| s.contains(&idx))
                    {
                        continue;
                    }
                    let dep_name = edge.package.as_str();
                    if active_pkgs.insert(dep_name) {
                        changed = true;
                    }
                    if edge.kind == DepKind::Normal
                        && linked_normal.contains(pkg_name)
                        && linked_normal.insert(dep_name)
                    {
                        changed = true;
                    }
                    let Some(dep_pkg) = by_name.get(dep_name).copied() else {
                        continue;
                    };
                    let Some(dep_feats) = dep_pkg.features.as_ref() else {
                        continue;
                    };
                    if edge.uses_default_features && dep_feats.contains_key("default") {
                        changed |= enabled
                            .entry(dep_name)
                            .or_default()
                            .insert("default".to_string());
                    }
                    for f in &edge.features {
                        if dep_feats.contains_key(f) {
                            changed |= enabled.entry(dep_name).or_default().insert(f.clone());
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }

        let out_feats = enabled
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        let out_linked = linked_normal.into_iter().map(String::from).collect();
        (out_feats, out_linked)
    }
}

/// Requested Cargo feature options (`--features`, `--all-features`, `--no-default-features`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeatureRequest {
    pub features: Vec<String>,
    pub all_features: bool,
    pub no_default_features: bool,
}

impl FeatureRequest {
    pub fn from_index_config(cfg: Option<&IndexConfig>) -> Self {
        let Some(c) = cfg else {
            return Self::default();
        };
        let mut features: Vec<String> = c
            .features
            .iter()
            .flat_map(|s| s.split(|ch: char| ch == ',' || ch.is_whitespace()))
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        features.sort();
        features.dedup();
        Self {
            features,
            all_features: c.all_features,
            no_default_features: c.no_default_features,
        }
    }

    pub fn is_default(&self) -> bool {
        self.features.is_empty() && !self.all_features && !self.no_default_features
    }
}

/// One Cargo product target, the units linked into it, and the product features
/// active on each crate in that build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramFeatures {
    pub root: String,
    pub(crate) unit: BuildUnit,
    pub(crate) units: Vec<BuildUnit>,
    pub linked: HashSet<String>,
    pub features: BTreeMap<String, BTreeSet<String>>,
}

/// Workspace-wide product vs dev/test feature resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFeatures {
    /// Union of product features per package across all non-dev-only workspace packages.
    pub product: BTreeMap<String, BTreeSet<String>>,
    /// Features per package when dev-dependencies are unified (matching `cargo test` /
    /// `rust-analyzer`).
    pub dev: BTreeMap<String, BTreeSet<String>>,
    /// Per-program product feature maps for checking whether two crates can be linked together
    /// with specific `#[cfg(...)]` conditions active.
    pub per_program: Vec<ProgramFeatures>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_and_linkable_packages() {
        let pkg = |name: &str, deps: &str| {
            format!(
                r#"{{"name":"{name}","manifest_path":"/w/{name}/Cargo.toml","description":null,"targets":[],"dependencies":[{deps}]}}"#
            )
        };
        let dep = |name: &str, kind: &str| format!(r#"{{"name":"{name}","kind":{kind}}}"#);
        let json = format!(
            r#"{{"workspace_root":"/w","packages":[{},{},{},{}]}}"#,
            pkg("core", &dep("serde", "null")),
            pkg("driver", &dep("core", "null")),
            pkg(
                "app",
                &[dep("driver", "null"), dep("helper", "\"dev\"")].join(",")
            ),
            pkg("helper", &dep("core", "null")),
        );
        let ws = Workspace::from_metadata(&json).expect("metadata");
        let deps = |n: &str| {
            ws.packages
                .iter()
                .find(|p| p.name == n)
                .and_then(|p| p.deps.clone())
        };
        assert_eq!(deps("core"), Some(vec![]));
        assert_eq!(deps("app"), Some(vec!["driver".to_string()]));
        let l = ws.linkable().expect("known");
        // app holds driver and core; helper holds core; nothing holds driver and helper together
        assert!(l["driver"].contains("core") && l["core"].contains("helper"));
        assert!(!l["driver"].contains("helper") && !l["helper"].contains("app"));
        // a workspace file without dependencies: not known
        let mut old = ws.clone();
        old.packages[0].deps = None;
        assert!(old.linkable().is_none());
        assert!(old.dev_only_crates().is_empty());
        assert!(old.outside_workspace_crates().is_empty());
    }

    #[test]
    fn dev_only_and_outside_workspace_crates() {
        let pkg = |name: &str, kinds: &[&str], deps: &str| {
            let targets = kinds
                .iter()
                .map(|k| {
                    format!(
                        r#"{{"name":"{name}","kind":["{k}"],"src_path":"/w/{name}/src/lib.rs"}}"#
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!(
                r#"{{"name":"{name}","manifest_path":"/w/{name}/Cargo.toml","description":null,"targets":[{targets}],"dependencies":[{deps}]}}"#
            )
        };
        let dep = |name: &str, kind: &str| format!(r#"{{"name":"{name}","kind":{kind}}}"#);
        let json = format!(
            r#"{{"workspace_root":"/w","packages":[{},{},{},{},{},{}]}}"#,
            pkg("core", &["lib"], ""),
            pkg(
                "app",
                &["bin"],
                &[
                    dep("core", "null"),
                    dep("testkit", "\"dev\""),
                    dep("daemon", "\"dev\""),
                ]
                .join(",")
            ),
            // daemon has a bin target so being a dev-dep of app does not make it dev-only
            pkg("daemon", &["lib", "bin"], &dep("core", "null")),
            // testkit is only used as a dev-dep; test-base is a normal dep of testkit only
            pkg(
                "testkit",
                &["lib"],
                &[dep("core", "null"), dep("test-base", "null")].join(",")
            ),
            pkg("test-base", &["lib"], ""),
            // outside-lib is not depended on by any workspace package and has no bin/cdylib/staticlib
            pkg("outside-lib", &["lib"], &dep("core", "null")),
        );
        let ws = Workspace::from_metadata(&json).expect("metadata");
        let app = ws.packages.iter().find(|p| p.name == "app").expect("app");
        assert_eq!(app.deps.as_deref(), Some(&["core".to_string()][..]));
        assert_eq!(
            app.dev_deps.as_deref(),
            Some(&["daemon".to_string(), "testkit".to_string()][..])
        );
        let dev_only: std::collections::BTreeSet<&str> = ws.dev_only_crates().into_iter().collect();
        assert_eq!(dev_only, ["test-base", "testkit"].into());
        let outside: std::collections::BTreeSet<&str> =
            ws.outside_workspace_crates().into_iter().collect();
        assert_eq!(outside, ["outside-lib"].into());

        // a pure-library workspace whose testkit depends back on the library: only testkit is dev-only
        let lib_ws = Workspace::from_metadata(&format!(
            r#"{{"workspace_root":"/w","packages":[{},{}]}}"#,
            pkg("mylib", &["lib"], &dep("mylib-testkit", "\"dev\"")),
            pkg("mylib-testkit", &["lib"], &dep("mylib", "null")),
        ))
        .expect("lib ws");
        assert_eq!(
            lib_ws.dev_only_crates().into_iter().collect::<Vec<_>>(),
            ["mylib-testkit"]
        );
        assert_eq!(
            lib_ws
                .outside_workspace_crates()
                .into_iter()
                .collect::<Vec<_>>(),
            ["mylib"]
        );

        // old workspace.json without dev_deps still deserializes and yields empty sets
        let old_json = r#"{"packages":[{"name":"a","dir":"a","targets":[{"name":"a","kind":["lib"],"src_path":"a/src/lib.rs"}],"deps":[]}]}"#;
        let old: Workspace = serde_json::from_str(old_json).expect("old json");
        assert_eq!(old.packages[0].dev_deps, None);
        assert!(old.dev_only_crates().is_empty());
        assert!(old.outside_workspace_crates().is_empty());
    }

    #[test]
    fn optional_feature_targets() {
        let json = r#"{
            "workspace_root": "/w",
            "packages": [{
                "name": "app",
                "manifest_path": "/w/app/Cargo.toml",
                "description": null,
                "features": {
                    "default": ["a", "dep:serde", "other/x"],
                    "a": ["b"],
                    "b": ["a"],
                    "fixture": []
                },
                "targets": [
                    {"name": "plain", "kind": ["bin"], "src_path": "/w/app/src/main.rs"},
                    {"name": "on-by-default", "kind": ["bin"], "src_path": "/w/app/src/bin/on.rs", "required-features": ["b"]},
                    {"name": "test-fixture", "kind": ["bin"], "src_path": "/w/app/src/bin/fix.rs", "required-features": ["fixture"]},
                    {"name": "mixed", "kind": ["bin"], "src_path": "/w/app/src/bin/mix.rs", "required-features": ["b", "fixture"]}
                ],
                "dependencies": []
            }]
        }"#;
        let ws = Workspace::from_metadata(json).expect("metadata");
        let flags: Vec<(&str, bool)> = ws.packages[0]
            .targets
            .iter()
            .map(|t| (t.name.as_str(), t.optional_feature))
            .collect();
        assert_eq!(
            flags,
            [
                ("plain", false),
                ("on-by-default", false),
                ("test-fixture", true),
                ("mixed", true),
            ]
        );
        // default-false targets omit `optional_feature` when serialized, and old JSON still loads
        let plain_json = serde_json::to_string(&ws.packages[0].targets[0]).expect("ser");
        assert!(!plain_json.contains("optional_feature"));
        let old: Target =
            serde_json::from_str(r#"{"name":"x","kind":["bin"],"src_path":"src/main.rs"}"#)
                .expect("old target");
        assert!(!old.optional_feature);
        assert!(old.required_features.is_empty());
    }

    #[test]
    fn resolves_product_vs_dev_and_per_program_features() {
        let json = r#"{
            "workspace_root": "/w",
            "packages": [
                {
                    "name": "core",
                    "manifest_path": "/w/core/Cargo.toml",
                    "description": null,
                    "features": {
                        "default": ["base"],
                        "base": [],
                        "mock-support": [],
                        "admin-only": [],
                        "unix-extra": []
                    },
                    "targets": [{"name": "core", "kind": ["lib"], "src_path": "/w/core/src/lib.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": "dev", "features": ["mock-support"], "uses_default_features": true}
                    ]
                },
                {
                    "name": "app",
                    "manifest_path": "/w/app/Cargo.toml",
                    "description": null,
                    "features": {},
                    "targets": [{"name": "app", "kind": ["bin"], "src_path": "/w/app/src/main.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": null, "features": [], "uses_default_features": true},
                        {"name": "core", "kind": "dev", "features": ["mock-support"], "uses_default_features": true},
                        {"name": "testkit", "kind": "dev", "features": [], "uses_default_features": true},
                        {"name": "core", "kind": null, "features": ["unix-extra"], "uses_default_features": true, "target": "cfg(unix)"}
                    ]
                },
                {
                    "name": "admin",
                    "manifest_path": "/w/admin/Cargo.toml",
                    "description": null,
                    "features": {},
                    "targets": [{"name": "admin", "kind": ["bin"], "src_path": "/w/admin/src/main.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": null, "features": ["admin-only"], "uses_default_features": true}
                    ]
                },
                {
                    "name": "testkit",
                    "manifest_path": "/w/testkit/Cargo.toml",
                    "description": null,
                    "features": {},
                    "targets": [{"name": "testkit", "kind": ["lib"], "src_path": "/w/testkit/src/lib.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": null, "features": ["mock-support"], "uses_default_features": true}
                    ]
                }
            ]
        }"#;
        let ws = Workspace::from_metadata(json).expect("metadata");
        let win = TargetCfg::from_rustc_print_cfg("windows\ntarget_os=\"windows\"\n");

        let def = ws
            .resolve_features(
                &FeatureRequest::default(),
                Some(&win),
                Some("x86_64-pc-windows-msvc"),
            )
            .expect("resolved");
        // In product builds on Windows: `base`, `default`, and `admin-only` (from normal dep of
        // `admin`) are active on `core`; `mock-support` (dev dep and testkit's normal dep) and
        // `unix-extra` (cfg(unix) dep) are NOT active.
        assert_eq!(
            def.product["core"],
            ["admin-only", "base", "default"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        // In dev/test builds on Windows: `mock-support` IS active.
        assert!(def.dev["core"].contains("mock-support"));
        assert!(!def.dev["core"].contains("unix-extra"));

        // Per-program: `app` does NOT have `admin-only` on `core`, whereas `admin` does.
        let app_prog = def.per_program.iter().find(|p| p.root == "app").unwrap();
        let admin_prog = def.per_program.iter().find(|p| p.root == "admin").unwrap();
        assert!(!app_prog.features["core"].contains("admin-only"));
        assert!(!app_prog.features["core"].contains("mock-support"));
        assert!(admin_prog.features["core"].contains("admin-only"));

        // Explicit `--features mock-support`: now active in product builds too.
        let explicit = ws
            .resolve_features(
                &FeatureRequest {
                    features: vec!["mock-support".into()],
                    all_features: false,
                    no_default_features: false,
                },
                Some(&win),
                Some("x86_64-pc-windows-msvc"),
            )
            .expect("resolved");
        assert!(explicit.product["core"].contains("mock-support"));
        let app_explicit = explicit
            .per_program
            .iter()
            .find(|p| p.root == "app")
            .unwrap();
        assert!(app_explicit.features["core"].contains("mock-support"));

        // On Linux, `unix-extra` IS active in `app`'s product build.
        let linux = TargetCfg::from_rustc_print_cfg("unix\ntarget_os=\"linux\"\n");
        let on_linux = ws
            .resolve_features(
                &FeatureRequest::default(),
                Some(&linux),
                Some("x86_64-unknown-linux-gnu"),
            )
            .expect("resolved");
        assert!(on_linux.product["core"].contains("unix-extra"));

        // Old workspace.json without feature metadata yields None.
        let old_json = r#"{"packages":[{"name":"a","dir":"a","targets":[{"name":"a","kind":["lib"],"src_path":"a/src/lib.rs"}],"deps":[]}]}"#;
        let old: Workspace = serde_json::from_str(old_json).expect("old");
        assert!(
            old.resolve_features(&FeatureRequest::default(), None, None)
                .is_none()
        );
    }
}
