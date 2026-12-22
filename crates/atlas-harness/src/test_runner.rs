use crate::{
    config::{Execution, TestFormat},
    sandbox::Invocation,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestStatus {
    Pass,
    Fail,
    Timeout,
    Error,
    Skip,
    Disabled,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCase {
    pub suite: String,
    pub classname: String,
    pub name: String,
    pub status: TestStatus,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    pub tests: Vec<TestCase>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestOutcome {
    Completed(TestReport),
    RunnerError(String),
}
pub fn parse(_format: TestFormat, _bytes: &[u8]) -> Result<TestReport> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
pub fn run(
    _execution: &Execution,
    _invocation: &Invocation,
    _report: &Path,
) -> Result<TestOutcome> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
pub fn compare(_s0: &TestReport, _parent: &TestReport, _candidate: &TestReport) -> Result<()> {
    anyhow::bail!("not yet implemented (Wave 1)")
}
