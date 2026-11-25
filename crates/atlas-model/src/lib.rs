//! Repo Atlas data model (schema `repo-atlas/1`, docs/DATA-SCHEMA.md).
//!
//! - [`hash`]: function body normalization and hash (hash v1)
//! - [`validate`]: checks raw JSON and reports issues with stable codes
//! - [`schema`]: typed records, read after validation passes
//! - [`history`]: replays commit deltas onto the base snapshot
//!
//! The JS reference implementation lives in scripts/ and viewer/engine.js; fixtures/ pins both to the
//! same results.
#![forbid(unsafe_code)]

pub mod hash;
pub mod history;
mod js;
pub mod schema;
pub mod validate;

pub use history::{History, Snapshot};
pub use schema::{Atlas, LoadError};
pub use validate::{Issue, Report, validate};

/// The only schema version this crate reads.
pub const SCHEMA: &str = "repo-atlas/1";
/// Edge kinds in the order the validator lists them.
pub const EDGE_KINDS: [&str; 6] = ["call", "mw", "dyn", "chan", "spawn", "net"];
