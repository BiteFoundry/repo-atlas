use super::Workspace;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

pub(super) fn default_true() -> bool {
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

impl Workspace {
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
