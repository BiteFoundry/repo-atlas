use crate::{
    DerivedCalls, ExcludedCrate, Input, NowhereBreakdown, adapters, conditions, implicit_drop,
    reach,
};
use atlas_common::source_input::SourceInput;
use atlas_model::schema::Atlas;
use indexmap::IndexMap;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseTiming {
    pub phase: &'static str,
    pub wall_ms: f64,
    #[serde(flatten)]
    pub work: BTreeMap<&'static str, usize>,
}

impl PhaseTiming {
    pub(super) fn empty(phase: &'static str) -> Self {
        Self {
            phase,
            ..Self::default()
        }
    }

    pub(super) fn new(
        phase: &'static str,
        start: std::time::Instant,
        work: &[(&'static str, usize)],
    ) -> Self {
        Self {
            phase,
            wall_ms: start.elapsed().as_secs_f64() * 1000.0,
            work: work.iter().copied().collect(),
        }
    }
}

/// Numbers about the result, for judging its quality (BUILD-GUIDE 6장).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    pub timings: Vec<PhaseTiming>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_input: Option<SourceInput>,
    pub files: usize,
    pub functions: usize,
    pub edges: IndexMap<String, usize>,
    pub inferred_edges: usize,
    /// `inferred_edges` over all edges, to 4 decimals
    pub inferred_edge_ratio: f64,
    /// call expressions in the graph's functions, by what the index says they call
    pub call_sites: CallSites,
    /// field-level resolution of `call_sites.no_definition_derived` calls (D6)
    pub derived_calls: DerivedCalls,
    /// call expressions whose callee the index does not know (BUILD-GUIDE 6장): no symbol where
    /// the called name is written and no local there, or a workspace symbol nothing defines
    pub unresolved_calls: usize,
    /// `unresolved_calls` over `call_sites.total`, to 4 decimals
    pub unresolved_call_ratio: f64,
    /// raw SCIP unresolved calls separated from post-resolution derived calls and inactive cfg
    pub unresolved_call_breakdown: UnresolvedCallBreakdown,
    /// where the unresolved calls are: `file:line name`
    pub unresolved_call_sites: Vec<String>,
    /// Process execution locations with no statically resolved workspace target.
    pub unresolved_process_sites: Vec<String>,
    pub commands: usize,
    pub tests: usize,
    pub tests_without_entry: usize,
    pub summary_missing: usize,
    /// a function is a hub from this many call sites
    pub hub_threshold: u64,
    pub hubs: Vec<String>,
    /// trait methods declared without a body (calls to them become `dyn` edges)
    pub trait_declarations: usize,
    /// definitions skipped because their text could not be cut from the source
    pub unreadable: Vec<String>,
    /// files syn could not parse (their conditions and adapters are missing)
    pub unparsed: Vec<String>,
    /// `pub async fn` that nothing calls and no command starts from
    pub handler_candidates: Vec<String>,
    pub adapters: adapters::AdapterReport,
    /// commands in atlas.toml whose root function does not exist
    pub config_missing_roots: Vec<String>,
    /// functions marked `libTrait`: methods of a trait from outside the workspace
    pub lib_trait_functions: usize,
    /// functions no command reaches, split by whether library code calls them (BUILD-GUIDE 6장)
    pub unreached: Unreached,
    /// documents in the SCIP index
    pub index_documents: usize,
    /// SCIP documents whose path falls in a workspace package folder
    pub matched_documents: usize,
    /// share of `tests_without_entry` that reference a workspace `const`, `static` or type
    pub tests_const_only: usize,
    /// graph functions reached from at least one command
    pub reached: usize,
    /// `reached` over `functions`, to 4 decimals
    pub reached_ratio: f64,
    /// workspace member packages reported by `cargo metadata`
    pub workspace_crates: usize,
    /// workspace crates present in the public graph (`atlas.crates.len()`)
    pub graph_crates: usize,
    /// workspace member crates absent from the public graph, with the observed reason
    pub excluded_crates: Vec<ExcludedCrate>,
    /// requested feature options vs observed indexer/compiler build conditions and provenance (D5)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_conditions: Option<conditions::BuildConditions>,
    /// Cargo targets for which the CLI collected compiler evidence of implicit drops.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implicit_drop_mir: Option<ImplicitDropMirReport>,
    /// Resolution coverage for the MIR units actually supplied to the extractor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implicit_drop_resolution: Option<implicit_drop::AnalysisStats>,
}

/// Status of automatic stable `--emit=mir` collection for implicit `Drop` analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MirCollectionStatus {
    /// All eligible active product lib/bin targets produced MIR.
    Complete,
    /// At least one eligible target produced MIR and at least one failed.
    Partial,
    /// MIR collection was attempted for eligible targets, but none succeeded.
    Failed,
    /// MIR collection was not run (e.g., `--scip`, custom `--rust-analyzer`, multi-target config).
    Unavailable,
}

/// One active workspace product target whose MIR could not be collected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MirTargetFailure {
    pub package: String,
    pub target_name: String,
    pub kind: String,
    pub root_file: String,
    pub error: String,
}

/// Coverage report for automatic stable `--emit=mir` collection (attached to [`BuildReport`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImplicitDropMirReport {
    pub status: MirCollectionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub targets_expected: usize,
    pub targets_collected: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collected_targets: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets_failed: Vec<MirTargetFailure>,
    pub total_bytes: u64,
}

/// Functions no command reaches (`atlas_engine::Unreached`): `library` implement a trait from
/// outside the workspace (`libTrait`), `underLibrary` only such functions reach, `nowhere` the
/// rest, which `repo-atlas validate` reports as `fn_unreachable`. `outsideWorkspace` is the share
/// of `nowhere` in workspace library crates that nothing in the workspace depends on.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unreached {
    pub total: usize,
    pub library: usize,
    pub under_library: usize,
    pub nowhere: usize,
    /// the `library` functions by trait, most first
    pub library_traits: IndexMap<String, usize>,
    /// share of `nowhere` in workspace library crates that nothing in the workspace depends on
    /// (used outside the workspace)
    pub outside_workspace: usize,
    /// the workspace library crates counted in `outside_workspace`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_workspace_crates: Vec<String>,
    /// additional reachability of `nowhere` functions from tests (`tests[].entry`) and Cargo
    /// examples (`kind = "example"`)
    pub nowhere_breakdown: NowhereBreakdown,
}

/// Call expressions (`f(…)`, `x.m(…)`, outside macro arguments) in the graph's functions. A
/// tuple struct or enum variant built with call syntax (`Some(x)`) is not a call and is left out.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSites {
    pub total: usize,
    /// to a function defined in the index under a workspace package
    pub workspace: usize,
    /// to a symbol of another crate (std included)
    pub external: usize,
    /// to a local: a closure or function value in a variable or parameter
    pub local: usize,
    /// unresolved: no symbol where the called name is written and no local there (mostly code
    /// under a `cfg` that is off for this build, which rust-analyzer does not analyze)
    pub no_symbol: usize,
    /// unresolved: a workspace symbol nothing in the index defines (an impl a derive or another
    /// macro writes, code in a file the index leaves out)
    pub no_definition: usize,
    /// share of `no_definition` calling a `#[derive]`-generated impl of a standard derivable trait
    /// on a workspace type that carries that derive
    pub no_definition_derived: usize,
}

/// Separates raw SCIP unresolved call counts (`unresolved_calls`) from post-resolution derived
/// call analysis (`derived_calls`) and `#[cfg(...)]`-gated `no_symbol` sites.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnresolvedCallBreakdown {
    /// raw SCIP `no_definition` sites (matches `call_sites.no_definition`)
    pub raw_no_definition: usize,
    /// raw SCIP `no_definition` sites calling a `#[derive]`-generated std impl
    pub raw_no_definition_derived: usize,
    /// raw SCIP `no_definition` sites not matched as a derived std impl
    pub raw_no_definition_other: usize,
    /// derived sites fully explained by `derived_calls` (matches `derived_calls.resolved`)
    pub derived_resolved: usize,
    /// derived sites still partial or unresolved (`derived_calls.partial + derived_calls.unresolved`)
    pub derived_remaining: usize,
    /// raw SCIP `no_symbol` sites (matches `call_sites.no_symbol`)
    pub no_symbol: usize,
    /// share of `no_symbol` under a cfg known to be false for the indexed configuration
    pub no_symbol_inactive_cfg: usize,
    /// share of `no_symbol` whose enclosing cfg cannot be evaluated with the supplied metadata
    pub no_symbol_unknown_cfg: usize,
    /// all other `no_symbol` sites, including those under a cfg known to be true
    pub no_symbol_other: usize,
    /// calls still unresolved after subtracting `derived_resolved`
    /// (`no_symbol + raw_no_definition_other + derived_remaining`)
    pub remaining_after_derived: usize,
    /// `remaining_after_derived` over `call_sites.total`, to 4 decimals
    pub remaining_after_derived_ratio: f64,
}

/// `part / whole` to 4 decimals, 0 for an empty whole.
pub(super) fn ratio(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    ((part as f64) / (whole as f64) * 10_000.0).round() / 10_000.0
}

/// Fills the report's lib-trait, unreached and reached numbers from the finished atlas.
pub(super) fn measure_reach(
    input: &Input,
    atlas: &Atlas,
    skip_doc: &[bool],
    texts: &[Option<String>],
    test_dirs: &[String],
    example_roots: &reach::ExampleRoots,
    report: &mut BuildReport,
) {
    let ws = input.workspace;
    let outside_ws = ws.outside_workspace_crates();
    report.lib_trait_functions = atlas
        .base
        .functions
        .iter()
        .filter(|f| f.lib_trait.is_some())
        .count();
    let history = atlas_model::History::new(atlas);
    let view = atlas_engine::View::new(history.snapshot(0));
    let u = view.unreached();
    let fn_crate: HashMap<&str, &str> = atlas
        .base
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f.krate.as_str()))
        .collect();
    let mut outside_workspace = 0usize;
    let mut outside_seen: HashSet<&str> = HashSet::new();
    for &id in &u.nowhere {
        if let Some(&k) = fn_crate.get(id)
            && outside_ws.contains(k)
        {
            outside_workspace += 1;
            outside_seen.insert(k);
        }
    }
    let mut outside_workspace_crates: Vec<String> =
        outside_seen.into_iter().map(String::from).collect();
    outside_workspace_crates.sort();
    let nowhere_breakdown = reach::nowhere_breakdown(
        input,
        atlas,
        &view,
        skip_doc,
        texts,
        test_dirs,
        example_roots,
    );
    let unreached_total = u.library.len() + u.under_library.len() + u.nowhere.len();
    report.unreached = Unreached {
        total: unreached_total,
        library: u.library.len(),
        under_library: u.under_library.len(),
        nowhere: u.nowhere.len(),
        library_traits: u
            .traits
            .iter()
            .map(|(t, n)| ((*t).to_string(), *n))
            .collect(),
        outside_workspace,
        outside_workspace_crates,
        nowhere_breakdown,
    };
    report.reached = atlas.base.functions.len().saturating_sub(unreached_total);
    report.reached_ratio = ratio(report.reached, atlas.base.functions.len());
}
