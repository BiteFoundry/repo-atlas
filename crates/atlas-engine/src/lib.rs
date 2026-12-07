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
mod scene;
mod search;
mod statechart;
mod view;

pub use delta::{
    AtlasDelta, DELTA_SCHEMA, DeltaApplyOutcome, DeltaBase, apply_delta, compute_delta,
};
pub use diff::{
    Change, Diff, Engine, Evidence, Impact, ImpactKind, Merged, Reason, Rule, RuleId, RuleLevel,
    SelectedTest, SkippedTest, Verdict, changes,
};
pub use graph::{Graph, Ids, Nearest, Node, Reach, Step, Toward};
pub use graph_diff::{GraphDiffOptions, extract_signature, graph_diff};
pub use scene::{Item, LIMIT, Region, Scene, SceneEdge, SceneNode};
pub use search::{SearchHit, SearchIndex, search, tokens};
pub use statechart::{ChartReport, OffPath, chart_report};
pub use view::{Kin, NowhereReach, Reached, Unreached, View};
