//! Repo Atlas engine: the computations behind the viewer, without I/O.
//!
//! Results follow the ordering rules of docs/DATA-SCHEMA.md 10장 and must equal the golden files
//! under fixtures/<name>/golden/ (see [`golden`]). viewer/engine.js is checked against the same files.
//!
//! - [`Graph`]: one snapshot as an indexed graph, with breadth-first shortest paths
//! - [`View`]: kinship, paths, callers and search over one snapshot
//! - [`Engine::diff`]: two snapshots compared: changed functions, impact, test selection, verdict
#![forbid(unsafe_code)]

mod diff;
pub mod golden;
mod graph;
mod search;
mod view;

pub use diff::{
    Diff, Engine, Impact, ImpactKind, Reason, Rule, RuleId, RuleLevel, SelectedTest, Verdict,
};
pub use graph::{Graph, Node, Reach, Step};
pub use search::{SearchHit, search, tokens};
pub use view::{Kin, View};
