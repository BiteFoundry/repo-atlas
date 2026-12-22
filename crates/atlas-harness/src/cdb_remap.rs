use crate::config::ConfigV2;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemapPaths {
    pub original_root: PathBuf,
    pub workspace: PathBuf,
    pub gen_dir: PathBuf,
    pub input: PathBuf,
    pub cdb_dir: PathBuf,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateIdentity {
    pub candidate_id: String,
    pub parent_snapshot_id: String,
    pub source_sha256: String,
    pub gen_sha256: String,
    pub cdb_sha256: String,
    pub binary_sha256: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitCoverage {
    pub unit: String,
    pub includes: Vec<String>,
    pub status: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub unit_coverage: Vec<UnitCoverage>,
    pub skipped_unit_files: Vec<String>,
    pub failed_units: Vec<String>,
}
/// Return the digest of the remapped database and response files.
pub fn remap(_config: &ConfigV2, _paths: &RemapPaths) -> Result<String> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
pub fn check_coverage(
    _parent: &Coverage,
    _candidate: &Coverage,
    _changed_files: &[String],
) -> Result<()> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
pub fn check_generated(_paths: &RemapPaths, _headers: &[PathBuf]) -> Result<()> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
