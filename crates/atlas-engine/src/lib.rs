//! Repo Atlas engine: the computations behind the viewer, without I/O.
//!
//! Results follow the ordering rules of docs/DATA-SCHEMA.md 10장 and must equal the golden files
//! under fixtures/<name>/golden/ (see [`golden`]). The viewer runs this crate as WebAssembly
//! (crates/atlas-wasm), and scripts/golden.mjs checks it against the same files.
//!
//! - [`Graph`]: one snapshot as an indexed graph, with breadth-first shortest paths
//! - [`View`]: kinship, paths, callers and search over one snapshot
//! - [`Engine::diff`]: two snapshots compared: changed functions, impact, test selection, verdict
//! - [`graph_diff`]: two atlases compared as call graphs: added, removed and changed functions and edges
//! - [`Scene`]: what the graph map draws for a command or the whole repository
//! - [`chart_report`]: a state chart's actions against the call graph
#![forbid(unsafe_code)]

mod delta;
mod diff;
pub mod golden;
mod graph;
mod graph_diff;
mod hotspots;
mod impact;
mod refs;
mod scene;
mod search;
mod sidecar;
mod smells;
mod statechart;
mod tests_for;
mod view;

pub use delta::{
    AtlasDelta, DELTA_SCHEMA, DeltaApplyOutcome, DeltaBase, apply_delta, compute_delta,
};
pub use diff::{
    Change, Diff, Engine, Evidence, Impact, ImpactKind, Merged, Reason, Rule, RuleId, RuleLevel,
    SelectedTest, SkippedTest, Verdict, changes,
};
pub use graph::{Graph, Ids, Nearest, Node, Reach, Step, Toward};
pub use graph_diff::{GraphDiff, GraphDiffOptions, compare_graphs, extract_signature, graph_diff};
pub use hotspots::{
    HotspotFactor, HotspotOptions, HotspotRow, HotspotSort, HotspotWeights, HotspotsResult,
    StaticMetrics, StaticMetricsIndex, compute_static_metrics, hotspots,
};
pub use impact::{
    ChangeKind, ImpactCaller, ImpactCommand, ImpactOptions, ImpactResult, ImpactSurface,
    ImpactTest, RiskFactor, RiskScore, impact,
};
pub use refs::{
    RefAccessFilter, RefCallerRow, RefCounts, RefsIndex, RefsOptions, RefsResult, build_refs_index,
    refs,
};
pub use scene::{Item, LIMIT, Region, Scene, SceneEdge, SceneNode};
pub use search::{SearchHit, SearchIndex, search, tokens};
pub use sidecar::{
    COVERAGE_SCHEMA, CoverageIngestStats, CoverageSidecar, CoverageTestEntry, ExternalCallee,
    HistoryFileMetric, METRICS_SCHEMA, MemoryMetric, MetricsIngestStats, MetricsSidecar,
    ProfileMetric,
};
pub use smells::{SmellItem, SmellKind, SmellOptions, SmellSeverity, SmellsResult, smells};
pub use statechart::{ChartReport, OffPath, chart_report};
pub use tests_for::{
    StaticTestReach, TestMatch, TestsForResult, ZeroTestsReason, functions_reached_by_any_test,
    static_test_count_for, static_test_counts_batch, tests_for,
};
pub use view::{Kin, NowhereReach, Reached, Unreached, View};
