//! Builds repo-atlas data (docs/DATA-SCHEMA.md) from a Rust workspace: the SCIP index that
//! `rust-analyzer scip` writes, `cargo metadata` and the source files.
//!
//! - functions: every function or method with a body in a workspace package, outside test code
//! - edges: a reference to a function inside another function's body is a `call`; a call through a
//!   workspace trait method becomes a `dyn` edge to each implementation (`conf: inferred`)
//! - tests: `#[test]` functions; their entry is what they call, through test-only helpers
//! - hub: functions called from many places
//! - commands and boundary edges: axum and actix-web routes (and their middleware), tonic service
//!   methods, clap subcommands (builder and derive), `#[wasm_bindgen]` and `#[no_mangle]` exports,
//!   periodic jobs (a spawned function looping on a timer), `spawn`, channels, HTTP and gRPC clients matched to routes and service methods (see
//!   [`adapters`]); each binary's `main` when nothing else covers it
//! - cond: the `if` condition or `match` arm a call sits in, as written; omitted when a
//!   caller–callee pair combines differing, mixed conditional/unconditional, or indistinguishable
//!   clipped conditions
//!
//! The same index and sources always give the same data.
#![forbid(unsafe_code)]

mod adapters;
mod callable;
mod callback;
pub mod cfg;
mod clap_builder;
mod commands;
mod compiler_ir;
pub mod conditions;
mod const_init;
mod context;
mod convert;
mod counts;
mod ctx;
mod defs;
mod derive_call;
mod fnptr;
mod generic;
mod ids;
pub mod implicit_drop;
pub mod index;
mod mcp;
mod modules;
mod pipeline;
mod process;
mod reach;
mod records;
mod report;
mod sites;
pub mod source;
mod source_input;
pub mod statechart;
pub mod symbol;
pub mod syntax;
mod test_deps;
mod test_rows;
mod traits;
pub mod workspace;

pub use reach::{ExcludedCrate, ExcludedCrateReason, NowhereBreakdown, ReachScope};

use atlas_common::{config, mono_ir};
use atlas_model::schema::{Atlas, BaseCommit, EdgeKind, Repo};
use commands::bin_main_def;
pub use compiler_ir::rust_debug_index;
#[cfg(test)]
use ctx::Guard;
use ctx::{
    Ctx, LIB_KINDS, Site, SiteCond, closest_function, module_dir, shared_dirs, target_of,
    through_crate,
};
use defs::{Def, Role, STD_DERIVE_TRAITS, indexed_function, is_const_or_static_sig, is_test_attr};
pub use derive_call::DerivedCalls;
use ids::index_by_symbol;
use index::{Index, Range};
#[cfg(test)]
use modules::parse_sources;
use modules::{BuildUnit, in_test_dir, normalize_rel_path};
use pipeline::extract_compiler;
pub use report::{
    BuildReport, CallSites, ImplicitDropMirReport, MirCollectionStatus, MirTargetFailure,
    PhaseTiming, Unreached, UnresolvedCallBreakdown,
};
use serde::Serialize;
#[cfg(test)]
use sites::add_mir_sites;
use sites::{SiteInputs, site_cfg_context};
use traits::{TraitImpls, trait_key, trait_name, workspace_trait_method};
use workspace::Workspace;

/// What to build from. `read` returns a source file by its path relative to the workspace root.
pub struct Input<'a> {
    pub index: &'a Index,
    pub workspace: &'a Workspace,
    pub read: &'a dyn Fn(&str) -> Option<String>,
    pub repo: Repo,
    pub commit: BaseCommit,
    pub config: &'a config::Config,
}

/// Why extraction stopped before reading any source files.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtractError {
    #[error(
        "색인 문서 {documents}개 가운데 workspace 패키지 폴더에 드는 것이 0개임 (예: {samples}). SCIP 색인이 이 workspace의 것이 맞는지, 경로 구분자를 확인할 것"
    )]
    NoWorkspaceDocuments { documents: usize, samples: String },
    #[error(
        "색인 문서가 0개임 (workspace 패키지 폴더에 드는 문서 0개). rust-analyzer scip 출력을 확인할 것"
    )]
    EmptyIndex,
}

/// Counts the SCIP documents (`N`) and how many fall in a workspace package folder (`M`).
/// Fails when `M == 0`, showing up to three unmatched document paths.
pub fn check_workspace_match(
    index: &Index,
    workspace: &Workspace,
) -> Result<(usize, usize), ExtractError> {
    let total = index.documents.len();
    if total == 0 {
        return Err(ExtractError::EmptyIndex);
    }
    let matched = index
        .documents
        .iter()
        .filter(|d| workspace.package_of(&d.path).is_some())
        .count();
    if matched == 0 {
        let samples = index
            .documents
            .iter()
            .take(3)
            .map(|d| d.path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ExtractError::NoWorkspaceDocuments {
            documents: total,
            samples,
        });
    }
    Ok((total, matched))
}

/// Like [`extract`], but stops before reading sources when no SCIP document falls in a
/// workspace package folder.
pub fn try_extract(input: &Input) -> Result<(Atlas, BuildReport), ExtractError> {
    try_extract_with_conditions(input, &conditions::BuildEnv::direct(input.config))
}

/// Like [`try_extract`], using observed build environment metadata for `#[cfg(...)]` evaluation
/// and D5 report provenance.
pub fn try_extract_with_conditions(
    input: &Input,
    env: &conditions::BuildEnv,
) -> Result<(Atlas, BuildReport), ExtractError> {
    try_extract_with_mir(input, env, &[])
}

/// Like [`try_extract_with_conditions`], additionally reading compiler-emitted stable MIR units
/// (`rustc --emit=mir`) to recover implicit drop and conversion call edges.
pub fn try_extract_with_mir(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
) -> Result<(Atlas, BuildReport), ExtractError> {
    try_extract_with_compiler(input, env, mir, None)
}

/// Extract with span-MIR and workspace product LLVM IR.
pub fn try_extract_with_compiler(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
    ir: Option<&mono_ir::Input>,
) -> Result<(Atlas, BuildReport), ExtractError> {
    check_workspace_match(input.index, input.workspace)?;
    Ok(extract_compiler(input, env, mir, ir))
}

pub fn extract(input: &Input) -> (Atlas, BuildReport) {
    extract_with_conditions(input, &conditions::BuildEnv::direct(input.config))
}

/// Like [`extract`], using observed build environment metadata (`target_triple`, `target_cfg`,
/// rust-analyzer provenance) for D2 `#[cfg(...)]` filtering and D5 report provenance.
pub fn extract_with_conditions(input: &Input, env: &conditions::BuildEnv) -> (Atlas, BuildReport) {
    extract_with_mir(input, env, &[])
}

/// Like [`extract_with_conditions`], additionally incorporating compiler-emitted stable MIR units
/// (`rustc --emit=mir`) for direct calls and implicit `Drop::drop` call edges.
pub fn extract_with_mir(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
) -> (Atlas, BuildReport) {
    extract_compiler(input, env, mir, None)
}

/// The data as the CLI writes it: one-space indentation and a final newline, the same text as
/// `atlas_engine::golden::to_text`.
pub fn to_text(atlas: &Atlas) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut buf,
        serde_json::ser::PrettyFormatter::with_indent(b" "),
    );
    atlas.serialize(&mut ser).expect("serializing to memory");
    let mut s = String::from_utf8(buf).expect("serde_json writes UTF-8");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests;

#[cfg(test)]
extern crate self as atlas_extract;
#[cfg(test)]
#[path = "../tests/parity/mod.rs"]
mod parity;
