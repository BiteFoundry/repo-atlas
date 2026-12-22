use crate::baseline::Manifest;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportMarker {
    pub run_id: String,
    pub committed_bundle: Option<u64>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    pub baseline: Manifest,
    pub accepted_patch: Vec<u8>,
    pub changes: serde_json::Value,
    pub report_md: String,
    pub report_json: serde_json::Value,
}
pub fn publish(_directory: &Path, _run_id: &str, _bundle: &Bundle) -> Result<()> {
    anyhow::bail!("not yet implemented (Wave 2)")
}
pub fn recover(_directory: &Path, _run_id: &str) -> Result<()> {
    anyhow::bail!("not yet implemented (Wave 2)")
}
