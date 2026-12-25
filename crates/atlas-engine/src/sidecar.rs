//! Sidecar data formats (`repo-atlas-coverage/1`) cached alongside an atlas snapshot.
//! Keeps external test-coverage telemetry out of `atlas-data.json` (C7).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const COVERAGE_SCHEMA: &str = "repo-atlas-coverage/1";
pub const METRICS_SCHEMA: &str = "repo-atlas-metrics/1";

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
    /// Repo-relative files observed/instrumented in the ingested coverage inputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed_files: Vec<String>,
    /// Repo-relative files that had unmapped or ambiguous records (subset of `observed_files`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmapped_files: Vec<String>,
    /// Atlas function IDs observed with count == 0 and never executed by any test.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measured_zero_symbols: Vec<String>,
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
    /// Repo-relative files associated with this test via coarse file mapping (`source: "file_map"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mapped_files: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoverageIngestStats {
    pub total_records: usize,
    pub mapped_records: usize,
    pub unmapped_records: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub ambiguous_records: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmapped_sample: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ambiguous_sample: Vec<String>,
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

/// CPU, heap and file-level change history + OWNERS sidecar (`repo-atlas-metrics/1`) (C9).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MetricsSidecar {
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_source: Option<String>,
    /// Granularity of `history` entries (`"file"` for `git log --numstat` / `p4 filelog`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_granularity: Option<String>,
    /// Function ID -> profile metrics (CPU %, sample count, self/total time).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profile: BTreeMap<String, ProfileMetric>,
    /// Function ID -> heap allocation and global peak live bytes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub memory: BTreeMap<String, MemoryMetric>,
    /// Repo-relative file path -> file-level churn, authors, and optional OWNERS.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub history: BTreeMap<String, HistoryFileMetric>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_stats: Option<MetricsIngestStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_stats: Option<MetricsIngestStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_stats: Option<MetricsIngestStats>,
}

/// One unmapped external leaf symbol attributed to an in-repo caller (`repo-atlas-metrics/1`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExternalCallee {
    pub symbol: String,
    pub pct: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProfileMetric {
    /// Self CPU / time percentage (0.0..=100.0).
    #[serde(default)]
    pub self_pct: f64,
    /// Unmapped external leaf CPU / time percentage attributed to this innermost in-repo caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_self_pct: Option<f64>,
    /// Top unmapped external leaf symbols attributed to this caller, sorted by descending `pct`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_callees: Vec<ExternalCallee>,
    /// Total (inclusive) CPU / time percentage (0.0..=100.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<u64>,
    /// True when matched by name without file/overload disambiguation (e.g. `perf report --stdio`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MemoryMetric {
    /// Bytes allocated directly by this function and their share of all allocations.
    #[serde(default)]
    pub alloc_bytes: u64,
    #[serde(default)]
    pub alloc_pct: f64,
    /// Share of allocated bytes including callees, counted once per stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_alloc_pct: Option<f64>,
    /// Bytes still live at the global heap peak (dhat `gb`), when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_live_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_live_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryFileMetric {
    pub commits: u32,
    #[serde(default)]
    pub lines_added: u64,
    #[serde(default)]
    pub lines_deleted: u64,
    #[serde(default)]
    pub authors: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_changed: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<String>,
}

pub(crate) fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MetricsIngestStats {
    pub total_records: usize,
    pub mapped_records: usize,
    pub unmapped_records: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub ambiguous_records: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmapped_sample: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ambiguous_sample: Vec<String>,
}

impl MetricsSidecar {
    /// Parses and validates a `repo-atlas-metrics/1` JSON document.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let sidecar: Self = serde_json::from_str(text).map_err(|e| format!("metrics JSON: {e}"))?;
        if sidecar.schema != METRICS_SCHEMA {
            return Err(format!(
                "unsupported metrics schema: expected {METRICS_SCHEMA}, got {}",
                sidecar.schema
            ));
        }
        Ok(sidecar)
    }
}
