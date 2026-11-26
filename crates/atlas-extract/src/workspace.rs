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
            .map(|p| Package {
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
                    })
                    .collect(),
                deps: Some({
                    let mut d: Vec<String> = p
                        .dependencies
                        .into_iter()
                        .filter(|d| d.kind.is_none() && members.contains(&d.name))
                        .map(|d| d.name)
                        .collect();
                    d.sort();
                    d.dedup();
                    d
                }),
            })
            .collect();
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { packages })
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
    }
}
