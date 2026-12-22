use crate::{
    baseline::Manifest, cdb_remap::CandidateIdentity, config::ConfigV2, patch::PatchStats,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFingerprint {
    pub s0_snapshot_id: String,
    pub baseline_json_sha256: String,
    pub config_sha256: String,
    pub cdb_and_rsp_sha256: String,
    pub generated_inputs_sha256: String,
    pub corpus_sha256: String,
    pub workload_roles: BTreeMap<String, String>,
    pub validator_digests: BTreeMap<String, String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Current {
    pub snapshot_id: String,
    pub parent_id: Option<String>,
    pub chain: Vec<String>,
    pub meta_sha256: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    pub elapsed_seconds: u64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsWorkspace {
    pub run_dir: PathBuf,
    pub original_root: PathBuf,
    pub config: ConfigV2,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    pub work: PathBuf,
    pub host: PathBuf,
    pub attempt: u32,
    pub tainted: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenSource {
    pub source_sha256: String,
    pub changed_files: Vec<String>,
    pub unified_diff: Vec<u8>,
    pub stats: PatchStats,
}
impl FsWorkspace {
    pub fn prepare_candidate(
        &self,
        _parent: &Current,
        _slot_id: &str,
        _attempt: u32,
    ) -> Result<Slot> {
        anyhow::bail!("not yet implemented (Wave 2)")
    }
    pub fn collect_and_freeze(
        &self,
        _parent: &Current,
        _slot: &Slot,
        _baseline: &Manifest,
    ) -> Result<FrozenSource> {
        anyhow::bail!("not yet implemented (Wave 2)")
    }
    pub fn promote(
        &self,
        _parent: &Current,
        _slot: &Slot,
        _identity: &CandidateIdentity,
    ) -> Result<Current> {
        anyhow::bail!("not yet implemented (Wave 2)")
    }
    pub fn discard(&self, _slot: &Slot) -> Result<()> {
        anyhow::bail!("not yet implemented (Wave 2)")
    }
}
