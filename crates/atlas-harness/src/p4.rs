use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum P4ReadCmd {
    Info,
    ClientOut,
    Where(Vec<String>),
    Have(Vec<String>),
    FilesAtRevs(Vec<String>),
    FstatAtRevs(Vec<String>),
    Opened(Vec<String>),
    ShelvedChanges(String),
    ReconcilePreview(Vec<String>),
    PrintBatchRaw(Vec<String>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P4Client {
    pub orig_analysis_root: PathBuf,
    pub server_address: String,
    pub user_name: String,
    pub client_name: String,
    pub active_root: PathBuf,
    pub line_end: String,
    pub options: String,
    pub view: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintedFile {
    pub depot_file: String,
    pub rev: u32,
    #[serde(rename = "type")]
    pub file_type: String,
    pub data: Vec<u8>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum P4Response {
    Records(Vec<serde_json::Value>),
    Raw(Vec<PrintedFile>),
}

impl P4Client {
    pub fn connect(_orig_analysis_root: &Path) -> Result<Self> {
        anyhow::bail!("not yet implemented (Wave 1)")
    }
    pub fn exec(&self, _cmd: P4ReadCmd) -> Result<P4Response> {
        anyhow::bail!("not yet implemented (Wave 1)")
    }
}
