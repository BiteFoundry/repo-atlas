use indexmap::IndexMap;
use serde::Serialize;

/// Resolution outcome of `callSites.noDefinitionDerived` calls in graph functions (D6).
/// `resolved + partial + unresolved == total == callSites.noDefinitionDerived`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DerivedCalls {
    /// total derived calls analyzed (matches `callSites.noDefinitionDerived`)
    pub total: usize,
    /// calls whose generated MIR body was found
    pub resolved: usize,
    /// calls that linked at least one manual field impl, while another field stayed unresolved
    pub partial: usize,
    /// calls whose generated MIR body could not be matched
    pub unresolved: usize,
    /// derived calls (resolved or partial) that linked at least one manual field impl
    pub linked: usize,
    /// unresolved/partial call sites grouped by reason, most first
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub unresolved_reasons: IndexMap<String, usize>,
    /// unresolved/partial call sites: `file:line name (reason)`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unresolved_sites: Vec<String>,
}
