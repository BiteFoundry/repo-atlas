//! Sidecar data formats (`repo-atlas-coverage/1`) cached alongside an atlas snapshot.
//! Keeps external test-coverage telemetry out of `atlas-data.json` (C7).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const COVERAGE_SCHEMA: &str = "repo-atlas-coverage/1";

/// Compact test-to-function coverage sidecar (`repo-atlas-coverage/1`).
/// Uses a deduplicated `symbols` table plus per-test index arrays to stay small at scale.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoverageSidecar {
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Deduplicated table of atlas function IDs (or USR symbols).
    #[serde(default)]
    pub symbols: Vec<String>,
    /// Per-test lists of indices into `symbols`.
    #[serde(default)]
    pub tests: Vec<CoverageTestEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<CoverageIngestStats>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoverageTestEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default)]
    pub symbol_indices: Vec<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoverageIngestStats {
    pub total_records: usize,
    pub mapped_records: usize,
    pub unmapped_records: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmapped_sample: Vec<String>,
}

impl CoverageSidecar {
    /// Parses and validates a `repo-atlas-coverage/1` JSON document.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let sidecar: Self =
            serde_json::from_str(text).map_err(|e| format!("coverage JSON: {e}"))?;
        if sidecar.schema != COVERAGE_SCHEMA {
            return Err(format!(
                "unsupported coverage schema: expected {COVERAGE_SCHEMA}, got {}",
                sidecar.schema
            ));
        }
        let max = sidecar.symbols.len();
        for t in &sidecar.tests {
            if let Some(&bad) = t.symbol_indices.iter().find(|&&ix| (ix as usize) >= max) {
                return Err(format!(
                    "coverage test '{}' references out-of-range symbol index {bad} (symbols len {max})",
                    t.id
                ));
            }
        }
        Ok(sidecar)
    }

    /// Builds a lookup map from symbol/function-ID to covering test entries.
    pub fn index_by_symbol(&self) -> HashMap<&str, Vec<&CoverageTestEntry>> {
        let mut by_sym: HashMap<&str, Vec<&CoverageTestEntry>> = HashMap::new();
        for t in &self.tests {
            for &ix in &t.symbol_indices {
                if let Some(sym) = self.symbols.get(ix as usize) {
                    by_sym.entry(sym.as_str()).or_default().push(t);
                }
            }
        }
        by_sym
    }
}
