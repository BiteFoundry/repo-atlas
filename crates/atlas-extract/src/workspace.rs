//! The cargo workspace: member packages and their targets, from `cargo metadata`. Paths are kept
//! relative to the workspace root so that the result does not depend on where the checkout is.
mod features;
mod metadata;
mod packages;
mod roots;
#[cfg(test)]
mod tests;

pub use features::{FeatureRequest, ProgramFeatures, ResolvedFeatures};
pub use packages::{DepEdge, DepKind, Package, Target};
pub(crate) use roots::BinaryClosures;
use serde::{Deserialize, Serialize};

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
