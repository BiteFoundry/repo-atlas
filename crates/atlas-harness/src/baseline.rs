use crate::{config::ConfigV2, p4::P4Client};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestEntry {
    pub workspace_rel: String,
    pub analysis_rel: Option<String>,
    pub sha256: String,
    pub depot_file: Option<String>,
    pub have_rev: Option<u32>,
    pub file_type: Option<String>,
    pub head_rev: Option<u32>,
    pub digest: Option<String>,
    pub action: Option<String>,
    pub other_open: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub kind: String,
    pub p4_verified: bool,
    pub snapshot_id: String,
    pub created_at: String,
    pub client: Option<P4Client>,
    pub view_hash: Option<String>,
    pub have_hash: Option<String>,
    pub opened_hash: Option<String>,
    pub reconcile_hash: Option<String>,
    pub files: Vec<ManifestEntry>,
    pub symlinks: std::collections::BTreeMap<String, String>,
    pub effective_readonly: Vec<String>,
    pub shelves_detected: Vec<String>,
    pub warnings: Vec<String>,
}
pub fn inspect(_cfg: &ConfigV2, _client: Option<&P4Client>, _full: bool) -> Result<Manifest> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
pub fn collect(_cfg: &ConfigV2, _client: Option<&P4Client>, _dest: &Path) -> Result<Manifest> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
pub fn s0_snapshot_id(_manifest: &Manifest) -> Result<String> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
