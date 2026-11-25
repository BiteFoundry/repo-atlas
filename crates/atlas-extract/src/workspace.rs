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
struct RawPackage {
    name: String,
    manifest_path: PathBuf,
    description: Option<String>,
    targets: Vec<RawTarget>,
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
            })
            .collect();
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { packages })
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
