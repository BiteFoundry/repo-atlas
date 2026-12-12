//! Diagnostics for excluded workspace crates (D4) and test/example reachability of `nowhere`
//! functions (D3).
mod docs;
mod examples;
mod excluded;
mod roots;
#[cfg(test)]
mod tests;

use crate::Input;
pub(crate) use docs::{ExampleDocs, find_example_docs};
pub(crate) use examples::{ExampleRoots, collect_example_roots};
pub(crate) use excluded::excluded_crates;
pub(crate) use roots::nowhere_breakdown;
use serde::Serialize;

/// Why a workspace member crate has no functions in the public call graph (`atlas.crates`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExcludedCrateReason {
    /// Used only as a dev-dependency inside the workspace (`Workspace::dev_only_crates`);
    /// its helpers become `Role::TestOnly` so tests calling through them keep their entries.
    DevOnly,
    /// Excluded by `atlas.toml` `exclude` path prefixes.
    ConfigExcluded,
    /// No SCIP document fell inside this package's directory.
    NoIndexDocuments,
    /// Indexed functions in this package were all `#[test]` or `Role::TestOnly`.
    TestOnly,
    /// Indexed documents existed, but none had a function body in graph sources (for example,
    /// only types/consts/trait declarations, or only non-graph targets such as examples/benches).
    NoGraphFunctions,
}

impl ExcludedCrateReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DevOnly => "devOnly",
            Self::ConfigExcluded => "configExcluded",
            Self::NoIndexDocuments => "noIndexDocuments",
            Self::TestOnly => "testOnly",
            Self::NoGraphFunctions => "noGraphFunctions",
        }
    }
}

/// One workspace member crate absent from the public graph (`atlas.crates`), with the observed
/// reason and how many test / test-only records remain associated with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedCrate {
    pub name: String,
    pub reason: ExcludedCrateReason,
    pub detail: String,
    /// `#[test]` functions recorded in `atlas.tests` for this crate
    pub tests: usize,
    /// share of `tests` that reach at least one public graph function (directly or via helpers)
    pub tests_with_entry: usize,
    /// `Role::TestOnly` helper functions collected in this crate
    pub test_only_functions: usize,
}

/// Whether both test and example roots were completely collected for the `nowhere` breakdown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReachScope {
    #[default]
    Complete,
    Unknown,
}

/// Additional reachability of `unreached.nowhere` functions from tests (`tests[].entry`) and
/// Cargo examples (`kind = "example"`), partitioned without overlap.
///
/// When `scope == ReachScope::Complete`, `test_only + example_only + test_and_example + unreached`
/// equals `unreached.nowhere`, and the four `*_functions` arrays list the sorted function IDs in
/// each category. When root information is missing from the input, `scope` is
/// `ReachScope::Unknown`, the four category counts and ID arrays stay `None` (omitted), and
/// `missing_roots` explains what was missing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NowhereBreakdown {
    pub scope: ReachScope,
    /// distinct graph function entry IDs collected from `tests[].entry` (`None` if incomplete)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_roots: Option<usize>,
    /// active Cargo `example` targets inspected (non-optional, or present in the SCIP index)
    pub example_targets: usize,
    /// distinct graph function entry IDs collected from Cargo examples (`None` if incomplete)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example_roots: Option<usize>,
    /// `nowhere` functions reached by tests only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_only: Option<usize>,
    /// `nowhere` functions reached by examples only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example_only: Option<usize>,
    /// `nowhere` functions reached by both tests and examples
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_and_example: Option<usize>,
    /// `nowhere` functions not reached from any analyzed command, external trait, test, or example
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreached: Option<usize>,
    /// sorted function IDs in `test_only` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_only_functions: Option<Vec<String>>,
    /// sorted function IDs in `example_only` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example_only_functions: Option<Vec<String>>,
    /// sorted function IDs in `test_and_example` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_and_example_functions: Option<Vec<String>>,
    /// sorted function IDs in `unreached` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreached_functions: Option<Vec<String>>,
    /// missing, unreadable, or excluded root targets that made `scope == ReachScope::Unknown`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_roots: Vec<String>,
}

fn document_paths<'a>(input: &Input<'a>) -> std::collections::HashMap<&'a str, usize> {
    input
        .index
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| (d.path.as_str(), di))
        .collect()
}
