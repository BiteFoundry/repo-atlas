use super::{DepEdge, DepKind, Package, Target, Workspace};
use crate::BuildUnit;
use crate::cfg::{CfgContext, TargetCfg, Tri};
use atlas_common::config::IndexConfig;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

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

impl Workspace {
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

        let mut state = Resolver {
            by_name,
            roots: root_set,
            target_eval_ctx,
            target_triple,
            include_build,
            active_pkgs: roots.iter().copied().collect(),
            linked_normal: roots.iter().copied().collect(),
            enabled: self
                .packages
                .iter()
                .map(|p| (p.name.as_str(), BTreeSet::new()))
                .collect(),
            enabled_opt: HashMap::new(),
        };

        let mut initialized_req: HashSet<&str> = HashSet::new();
        loop {
            let mut changed = false;
            let current_active: Vec<&str> = state.active_pkgs.iter().copied().collect();
            for pkg_name in current_active {
                let Some(pkg) = state.by_name.get(pkg_name).copied() else {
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
                    changed |= state.request(pkg_name, pkg_feats, pkg_edges, req);
                }
                changed |= state.expand(pkg_name, pkg_feats, pkg_edges);
                changed |= state.propagate(pkg_name, pkg_edges);
            }
            if !changed {
                break;
            }
        }

        let out_feats = state
            .enabled
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        let out_linked = state.linked_normal.into_iter().map(String::from).collect();
        (out_feats, out_linked)
    }
}

struct Resolver<'a> {
    by_name: HashMap<&'a str, &'a Package>,
    roots: HashSet<&'a str>,
    target_eval_ctx: CfgContext<'a>,
    target_triple: Option<&'a str>,
    include_build: bool,
    active_pkgs: HashSet<&'a str>,
    linked_normal: HashSet<&'a str>,
    enabled: BTreeMap<&'a str, BTreeSet<String>>,
    enabled_opt: HashMap<&'a str, HashSet<usize>>,
}

impl<'a> Resolver<'a> {
    fn edge_eligible(&self, pkg: &str, edge: &DepEdge) -> bool {
        let kind_ok = match edge.kind {
            DepKind::Normal => true,
            DepKind::Build => self.include_build,
            DepKind::Dev => self.target_eval_ctx.test && self.roots.contains(pkg),
        };
        if !kind_ok {
            return false;
        }
        edge.target.as_deref().is_none_or(|spec| {
            self.target_eval_ctx
                .eval_target_spec(spec, self.target_triple)
                != Tri::False
        })
    }

    fn request(
        &mut self,
        name: &'a str,
        features: &BTreeMap<String, Vec<String>>,
        edges: &'a [DepEdge],
        req: &FeatureRequest,
    ) -> bool {
        let mut changed = false;
        if req.all_features {
            for key in features.keys() {
                changed |= self.enabled.entry(name).or_default().insert(key.clone());
            }
            return changed;
        }
        if !req.no_default_features && self.roots.contains(name) && features.contains_key("default")
        {
            changed |= self
                .enabled
                .entry(name)
                .or_default()
                .insert("default".to_string());
        }
        for spec in &req.features {
            let (pkg, feat) = spec.split_once('/').unwrap_or((name, spec));
            if pkg == name && features.contains_key(feat) {
                changed |= self
                    .enabled
                    .entry(name)
                    .or_default()
                    .insert(feat.to_string());
            } else if !self.by_name.contains_key(pkg)
                || (pkg != name && edges.iter().any(|e| e.optional && e.alias() == pkg))
            {
                // Dependency alias syntax `dep/feat` pointing to a workspace dep, which may also
                // be the name of a workspace package.
                changed |= self.dependency_feature(name, edges, pkg, Some(feat), false);
            }
        }
        changed
    }

    fn dependency_feature(
        &mut self,
        name: &'a str,
        edges: &'a [DepEdge],
        alias: &str,
        feature: Option<&str>,
        weak: bool,
    ) -> bool {
        let mut changed = false;
        for (idx, edge) in edges.iter().enumerate() {
            if edge.alias() != alias || !self.edge_eligible(name, edge) {
                continue;
            }
            if edge.optional {
                if weak && !self.enabled_opt.get(name).is_some_and(|s| s.contains(&idx)) {
                    continue;
                }
                if !weak {
                    changed |= self.enabled_opt.entry(name).or_default().insert(idx);
                    // As in Cargo, `dep/feat` also turns on the feature `dep`, unless `dep:dep`
                    // elsewhere kept Cargo from defining it.
                    let own = self.by_name.get(name).and_then(|p| p.features.as_ref());
                    if feature.is_some() && own.is_some_and(|fs| fs.contains_key(alias)) {
                        let enabled = self.enabled.entry(name).or_default();
                        changed |= enabled.insert(alias.to_string());
                    }
                }
            }
            if let Some(feat) = feature {
                let dep = edge.package.as_str();
                if self
                    .by_name
                    .get(dep)
                    .and_then(|p| p.features.as_ref())
                    .is_some_and(|fs| fs.contains_key(feat))
                {
                    changed |= self
                        .enabled
                        .entry(dep)
                        .or_default()
                        .insert(feat.to_string());
                }
            }
        }
        changed
    }

    fn expand(
        &mut self,
        name: &'a str,
        features: &BTreeMap<String, Vec<String>>,
        edges: &'a [DepEdge],
    ) -> bool {
        let mut changed = false;
        let active: Vec<String> = self
            .enabled
            .get(name)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        for feat in active {
            let Some(entries) = features.get(&feat) else {
                continue;
            };
            for entry in entries {
                let (alias, sub, weak) = if let Some(alias) = entry.strip_prefix("dep:") {
                    (alias, None, false)
                } else if let Some((alias, sub)) = entry.split_once("?/") {
                    (alias, Some(sub), true)
                } else if let Some((alias, sub)) = entry.split_once('/') {
                    (alias, Some(sub), false)
                } else {
                    if features.contains_key(entry) {
                        changed |= self.enabled.entry(name).or_default().insert(entry.clone());
                    }
                    (entry.as_str(), None, false)
                };
                changed |= self.dependency_feature(name, edges, alias, sub, weak);
            }
        }
        changed
    }

    fn propagate(&mut self, pkg_name: &'a str, pkg_edges: &'a [DepEdge]) -> bool {
        let mut changed = false;
        // Propagate along active dependency edges.
        for (idx, edge) in pkg_edges.iter().enumerate() {
            if !self.edge_eligible(pkg_name, edge) {
                continue;
            }
            if edge.optional
                && !self
                    .enabled_opt
                    .get(pkg_name)
                    .is_some_and(|s| s.contains(&idx))
            {
                continue;
            }
            let dep_name = edge.package.as_str();
            if self.active_pkgs.insert(dep_name) {
                changed = true;
            }
            if edge.kind == DepKind::Normal
                && self.linked_normal.contains(pkg_name)
                && self.linked_normal.insert(dep_name)
            {
                changed = true;
            }
            let Some(dep_pkg) = self.by_name.get(dep_name).copied() else {
                continue;
            };
            let Some(dep_feats) = dep_pkg.features.as_ref() else {
                continue;
            };
            if edge.uses_default_features && dep_feats.contains_key("default") {
                changed |= self
                    .enabled
                    .entry(dep_name)
                    .or_default()
                    .insert("default".to_string());
            }
            for f in &edge.features {
                if dep_feats.contains_key(f) {
                    changed |= self.enabled.entry(dep_name).or_default().insert(f.clone());
                }
            }
        }

        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref};
    use atlas_common::config::{Config, RepoConfig};
    use atlas_model::schema::{BaseCommit, Repo};

    /// `app` with an optional dependency on the workspace package `dep`.
    fn workspace(app_features: &str, rename: &str) -> Workspace {
        Workspace::from_metadata(&format!(
            r#"{{
                "workspace_root": "/w",
                "packages": [
                    {{
                        "name": "app", "manifest_path": "/w/app/Cargo.toml", "description": null,
                        "features": {app_features},
                        "targets": [{{"name": "app", "kind": ["lib"], "src_path": "/w/app/src/lib.rs"}}],
                        "dependencies": [{{"name": "dep", "rename": {rename}, "kind": null,
                            "optional": true, "features": [], "uses_default_features": true}}]
                    }},
                    {{
                        "name": "dep", "manifest_path": "/w/dep/Cargo.toml", "description": null,
                        "features": {{"feat": []}},
                        "targets": [{{"name": "dep", "kind": ["lib"], "src_path": "/w/dep/src/lib.rs"}}],
                        "dependencies": []
                    }}
                ]
            }}"#
        ))
        .expect("metadata")
    }

    /// The features of `app` and `dep` in the program of `app`, and whether it links `dep`.
    fn resolve(ws: &Workspace, request: &str) -> (Vec<String>, Vec<String>, bool) {
        let req = FeatureRequest {
            features: vec![request.into()],
            ..FeatureRequest::default()
        };
        let resolved = ws.resolve_features(&req, None, None).expect("resolved");
        let app = resolved.per_program.iter().find(|p| p.root == "app");
        let app = app.expect("app program");
        let of = |name: &str| app.features[name].iter().cloned().collect();
        (of("app"), of("dep"), app.linked.contains("dep"))
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_string()).collect()
    }

    #[test]
    fn requested_dep_feature_activates_an_optional_workspace_dependency() {
        let feat = names(&["feat"]);
        let implicit = workspace(r#"{"dep": ["dep:dep"]}"#, "null");
        assert_eq!(
            resolve(&implicit, "dep/feat"),
            (names(&["dep"]), feat.clone(), true)
        );
        // `dep:dep` in another feature hides the implicit one.
        let hidden = workspace(r#"{"extra": ["dep:dep"]}"#, "null");
        assert_eq!(
            resolve(&hidden, "dep/feat"),
            (Vec::new(), feat.clone(), true)
        );
        let renamed = workspace(r#"{"alias": ["dep:alias"]}"#, r#""alias""#);
        assert_eq!(
            resolve(&renamed, "alias/feat"),
            (names(&["alias"]), feat.clone(), true)
        );
        // Under its package name a renamed dependency is not a dependency of `app`.
        assert!(!resolve(&renamed, "dep/feat").2);
        // The same entry inside a feature, strong and weak.
        let strong = workspace(r#"{"dep": ["dep:dep"], "x": ["dep/feat"]}"#, "null");
        assert_eq!(resolve(&strong, "x"), (names(&["dep", "x"]), feat, true));
        let weak = workspace(r#"{"dep": ["dep:dep"], "x": ["dep?/feat"]}"#, "null");
        assert_eq!(resolve(&weak, "x"), (names(&["x"]), Vec::new(), false));
    }

    #[test]
    fn requested_dep_feature_keeps_gated_calls_and_config_sets_the_version() {
        const APP: &str = "#[cfg(feature = \"dep\")]\npub fn caller() { dep::work(); }\n";
        const DEP: &str = "#[cfg(feature = \"feat\")]\npub fn work() {}\n";
        let (caller, work) = (
            "rust-analyzer cargo app 0.1.0 caller().",
            "rust-analyzer cargo dep 0.1.0 work().",
        );
        let pos = |line, col| Pos { line, col };
        let doc = |path: &str, symbol: &str, end: u32, refs| Document {
            path: path.into(),
            defs: vec![Def {
                symbol: symbol.into(),
                at: pos(1, 7),
                range: Range {
                    start: pos(0, 0),
                    end: pos(1, end),
                },
            }],
            refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        };
        let call = Ref {
            symbol: work.into(),
            at: pos(1, 23),
        };
        let index = Index {
            documents: vec![
                doc("app/src/lib.rs", caller, 32, vec![call]),
                doc("dep/src/lib.rs", work, 16, Vec::new()),
            ],
            symbols: [caller, work]
                .map(|s| {
                    let info = Info {
                        kind: Kind::Function,
                        doc: None,
                        sig: None,
                    };
                    (s.into(), info)
                })
                .into(),
        };
        let ws = workspace(r#"{"dep": ["dep:dep"]}"#, "null");
        let build = |features: Vec<String>| {
            let config = Config {
                repo: RepoConfig {
                    version: Some("1.2.3".into()),
                    ..RepoConfig::default()
                },
                index: Some(IndexConfig {
                    features,
                    ..IndexConfig::default()
                }),
                ..Config::default()
            };
            let input = crate::Input {
                index: &index,
                workspace: &ws,
                read: &|path| match path {
                    "app/src/lib.rs" => Some(APP.into()),
                    "dep/src/lib.rs" => Some(DEP.into()),
                    _ => None,
                },
                repo: Repo {
                    name: "w".into(),
                    lang: None,
                    badge: None,
                    example: None,
                    version: Some("0.0.1".into()),
                    library: None,
                },
                commit: BaseCommit {
                    sha: "test".into(),
                    title: None,
                    pr: None,
                    merged_at: None,
                },
                config: &config,
            };
            crate::extract(&input).0
        };
        let edges = |atlas: &atlas_model::Atlas| atlas.base.edges.len();

        let without = build(Vec::new());
        assert_eq!((without.base.functions.len(), edges(&without)), (0, 0));
        let with = build(names(&["dep/feat"]));
        assert_eq!(with.base.functions.len(), 2);
        assert_eq!(edges(&with), 1);
        assert_eq!(with.repo.version.as_deref(), Some("1.2.3"));
    }
}
