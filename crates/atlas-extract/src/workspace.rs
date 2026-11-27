//! The cargo workspace: member packages and their targets, from `cargo metadata`. Paths are kept
//! relative to the workspace root so that the result does not depend on where the checkout is.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// `null` for a normal dependency, `dev` or `build`
    kind: Option<String>,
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
                for d in p.dependencies {
                    if !members.contains(&d.name) {
                        continue;
                    }
                    match d.kind.as_deref() {
                        None => deps.push(d.name),
                        Some("dev") => dev_deps.push(d.name),
                        _ => {}
                    }
                }
                deps.sort();
                deps.dedup();
                dev_deps.sort();
                dev_deps.dedup();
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
                        .map(|t| Target {
                            name: t.name,
                            kind: t.kind,
                            src_path: rel(root, &t.src_path),
                            optional_feature: !t.required_features.is_empty()
                                && t.required_features.iter().any(|f| !defaults.contains(f)),
                        })
                        .collect(),
                    deps: Some(deps),
                    dev_deps: Some(dev_deps),
                }
            })
            .collect();
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { packages })
    }

    /// Packages with a `bin`, `cdylib` or `staticlib` target, and every workspace package they
    /// reach through normal dependencies. `None` when dependencies are not known.
    fn linked_from_roots(&self) -> Option<std::collections::HashSet<&str>> {
        use std::collections::{HashMap, HashSet};
        let deps: HashMap<&str, &Vec<String>> = self
            .packages
            .iter()
            .map(|p| Some((p.name.as_str(), p.deps.as_ref()?)))
            .collect::<Option<_>>()?;
        let mut seen: HashSet<&str> = self
            .packages
            .iter()
            .filter(|p| has_root_target(p))
            .map(|p| p.name.as_str())
            .collect();
        let mut stack: Vec<&str> = seen.iter().copied().collect();
        while let Some(n) = stack.pop() {
            for d in deps.get(n).into_iter().flat_map(|v| v.iter()) {
                if seen.insert(d.as_str()) {
                    stack.push(d.as_str());
                }
            }
        }
        Some(seen)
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
        let deps: HashMap<&str, &Vec<String>> = self
            .packages
            .iter()
            .map(|p| Some((p.name.as_str(), p.deps.as_ref()?)))
            .collect::<Option<_>>()?;
        let mut out: HashMap<&str, HashSet<&str>> = HashMap::new();
        for p in &self.packages {
            // everything this package's program holds
            let mut seen: HashSet<&str> = HashSet::from([p.name.as_str()]);
            let mut stack = vec![p.name.as_str()];
            while let Some(n) = stack.pop() {
                for d in deps.get(n).into_iter().flat_map(|v| v.iter()) {
                    if seen.insert(d.as_str()) {
                        stack.push(d.as_str());
                    }
                }
            }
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
    }
}
