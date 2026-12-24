//! Repo Atlas data model (schema `repo-atlas/1`, docs/DATA-SCHEMA.md).
//!
//! - [`hash`]: function body normalization and hash (hash v1)
//! - [`validate`]: checks raw JSON and reports issues with stable codes
//! - [`schema`]: typed records, read after validation passes
//! - [`history`]: replays commit deltas onto the base snapshot
//! - [`callgraph`]: the last snapshot as small as comparing two of them allows
//! - [`fx`]: the fast hash the id maps use
//! - [`json`]: the files' JSON text, read and written faster than serde_json does for any data
//! - [`packed`]: the binary form `repo-atlas pack` puts into the page
//!
//! scripts/lib/hash.mjs is the JS body hash (for making check cases); fixtures/hash pins both to the
//! same results.
#![forbid(unsafe_code)]

#[cfg(feature = "binary")]
pub mod binary;
pub mod callgraph;
pub mod fx;
pub mod hash;
pub mod header;
pub mod history;
mod js;
pub mod json;
pub mod packed;
pub mod schema;
pub mod validate;

pub use callgraph::CallGraph;
pub use history::{History, Snapshot};
pub use schema::{Atlas, Lang, LoadError};
pub use validate::{Issue, Report, validate};

/// The only schema version this crate reads.
pub const SCHEMA: &str = "repo-atlas/1";
/// Edge kinds in the order the validator lists them.
pub const EDGE_KINDS: [&str; 6] = ["call", "mw", "dyn", "chan", "spawn", "net"];
/// Values of `repo.lang` in the order the validator lists them. Absent means `rust`.
pub const LANGS: [&str; 8] = [
    "rust",
    "c",
    "cpp",
    "python",
    "tcl",
    "typescript",
    "javascript",
    "go",
];
/// Non-graph test dependency kinds (`tests[].deps[].kind`).
pub const TEST_DEP_KINDS: [&str; 3] = ["const", "type", "helper"];
