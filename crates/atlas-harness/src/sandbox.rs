use crate::config::Execution;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    Preflight,
    Agent,
    Generate,
    Cdb,
    Build,
    Test,
    Measure,
    Profile,
    Compare,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mount {
    pub source: PathBuf,
    pub target: PathBuf,
    pub writable: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invocation {
    pub stage: Stage,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: std::collections::BTreeMap<String, String>,
    pub mounts: Vec<Mount>,
    pub stdin: Vec<u8>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}
pub fn preflight(_execution: &Execution, _original: &Path) -> Result<()> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
pub fn run(_execution: &Execution, _invocation: &Invocation) -> Result<RunOutput> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
