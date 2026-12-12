//! Implicit `Drop::drop` call edges extracted from stable `rustc --emit=mir` output.
//!
//! Ownership transfer and drop elaboration are determined by the Rust compiler in MIR; caller and
//! callee identities are conservatively mapped back to active workspace `Role::Graph` definitions
//! in SCIP without short-name guessing.
//!
//! Scope:
//! - Active product library/binary functions (`Role::Graph`)
//! - Concrete owned locals and parameters with a reachable `drop(_N)` terminator (normal control
//!   flow or reachable unwind cleanup blocks)
//! - Direct `Drop` implementations, recursively owned workspace `struct` fields (retaining the
//!   outer type's own `Drop` impl), and `Vec<T>` locals/struct fields with MIR-proven live contents
//! - Dead/unreachable blocks, drops guarded by a provably-`false` boolean drop flag (e.g.
//!   unconditionally moved values before an unwind edge), and empty/unproven `Vec<T>` values are
//!   filtered out
//! - References, raw pointers, `mem::forget`, `ManuallyDrop`, non-local projections (`drop((_1.0))`),
//!   closures/async state machines, ambiguous names/scopes, and unrecoverable short paths produce
//!   no guessed edges.

mod blocks;
mod containers;
mod edges;
mod flow;
pub(crate) mod generated;
mod headers;
mod lookup;
mod mir_base;
mod nounwind;
mod operands;
mod owned;
mod plan;
pub(crate) mod registered;
mod summary;
mod transfer;
mod types;

use crate::index::{Kind, Pos, Sym};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{ImplInfo, TyRaw, TypeItemKind};
use crate::{Ctx, Def, EdgeKind, LIB_KINDS, Role, Site, module_dir};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub(crate) use blocks::{
    MirCall, call_condition, parse_bb_id, parse_labeled_targets, parse_mir_functions,
    split_mir_call,
};
#[cfg(test)]
pub(crate) use flow::analyze_fn_drops;
pub(crate) use headers::{parse_fn_header, split_top_level_commas};
pub(crate) use lookup::innermost_impl;
pub(crate) use operands::{split_last_mir_segment, strip_mir_turbofish};
pub(crate) use types::{MirTypePath, parse_mir_type_base_and_args};

use blocks::{
    CachedCall, mir_call_rhs, named_call_in_span, parse_local_drop_terminator,
    parse_mir_functions_as, parse_typed_projection_drop_terminator,
};
use containers::*;
use edges::drop_sites;
use flow::{BoolVal, DropFlowState, LocalRefTarget, VecRefTarget, analyze_fn_drops_with};
use headers::{
    Nesting, find_param_parens, is_full_rustc_mir, norm_slash, parse_impl_span, parse_local_id,
};
use lookup::{
    doc_in_target, find_doc_for_mir_file, fn_arity_compatible, match_mir_unit_target,
    mir_pos_to_scip,
};
use nounwind::*;
use operands::{
    extract_aggregate_operand_locals, line_takes_addr_of_local, mir_turbofish,
    parse_copy_or_move_local, parse_mir_array_len, parse_mir_array_type, parse_mir_const_usize,
    parse_move_local, parse_mut_reborrow_local, parse_mut_ref_local,
    parse_struct_vec_field_mut_ref,
};
use owned::OwnedTy;
use plan::DropPlan;
#[cfg(test)]
use types::parse_concrete_mir_type;
use types::{
    first_mir_type_arg, is_always_owning_std_mir_path, is_always_owning_std_scip_symbol,
    is_primitive, is_std_drop_trait,
};

/// One compiled Cargo target's textual stable MIR (`rustc --emit=mir`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirUnit {
    pub package: String,
    pub target_name: String,
    /// Repository-relative Cargo target `src_path`, slash-normalized (e.g. `crates/app/src/main.rs`).
    pub root_file: String,
    pub text: String,
}

/// Control-flow classification of a reachable implicit drop of a local/parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPathKind {
    /// Reachable only on normal (non-cleanup) control flow.
    NormalOnly,
    /// Reachable only on unwind cleanup blocks (`bbN (cleanup):`).
    UnwindOnly,
    /// Reachable on both normal control flow and unwind cleanup blocks.
    NormalAndUnwind,
}

/// Diagnostic summary of stable MIR implicit-drop analysis (for tests and inspection).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisStats {
    pub units_received: usize,
    pub units_matched: usize,
    pub functions_parsed: usize,
    pub dead_drops_pruned: usize,
    pub resolved_edges: usize,
    pub normal_edges: usize,
    pub unwind_only_edges: usize,
    pub ambiguous_callers: usize,
    pub unresolved_short_callers: usize,
    pub ambiguous_types: usize,
    pub unrecoverable_short_types: usize,
    pub ambiguous_drop_impls: usize,
}

/// Parsed source span from rustc's `<impl at file:L1:C1: L2:C2>` header segment (1-based).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ImplSpan {
    pub file: String,
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum MirFnHeader {
    ImplMethod {
        module_prefix: Vec<String>,
        impl_span: ImplSpan,
        method: String,
    },
    PathFn {
        segments: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct MirBasicBlock<'mir> {
    pub id: u32,
    pub is_cleanup: bool,
    pub stmts: Vec<String>,
    pub terminator: Option<&'mir str>,
    calls: OnceLock<Box<CachedCall<'mir>>>,
    pub call_span: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum CallerError {
    Ambiguous,
    ShortArity,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedMirFn<'mir, H = MirFnHeader> {
    pub header: H,
    pub caller: Option<usize>,
    caller_error: Option<CallerError>,
    lexical_caller: Option<usize>,
    /// Parameter index (`1..=N`) and raw type string from the `fn` signature.
    pub params: Vec<(u32, String)>,
    /// Return type as printed in the signature, using the same paths as MIR call terminators.
    pub return_ty: Option<String>,
    /// Local declarations `let [mut] _N: <ty>;` (including inside `scope` blocks).
    pub locals: HashMap<u32, String>,
    pub blocks: HashMap<u32, MirBasicBlock<'mir>>,
}

/// One live local/parameter drop found by CFG + drop-flag analysis of a [`ParsedMirFn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveLocalDrop {
    pub local: u32,
    pub is_param: bool,
    pub ty: String,
    pub path_kind: DropPathKind,
    /// Element MIR types of `Vec<T>` proven to hold live elements at reachable `drop(_N)` sites
    /// (directly when `_N` is a `Vec<T>` or via a proven non-empty `Vec<T>` moved into struct `_N`).
    pub proven_vec_elems: Vec<(String, DropPathKind)>,
    /// Inner MIR types of `Option<T>` / `Result<T, E>` locals proven to hold a live variant
    /// (`Some` / `Ok` / `Err`) at reachable `drop(_N)` sites.
    pub proven_enum_inners: Vec<(String, DropPathKind)>,
}

/// One live typed projection drop (`drop((<place>: <ty>))`) found by CFG + drop-flag analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveProjectionDrop {
    pub ty: String,
    pub path_kind: DropPathKind,
}

/// Result of analyzing one [`ParsedMirFn`]'s control flow and boolean drop flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FnDropAnalysis {
    pub live: Vec<LiveLocalDrop>,
    pub live_projections: Vec<LiveProjectionDrop>,
    pub dead_drops: Vec<u32>,
}

/// Distinguishes a module-level workspace type from a function-local shadowing type that
/// `rust-analyzer scip` assigns the same SCIP symbol string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TypeId {
    sym: Sym,
    pub(crate) local_scope: Option<usize>,
}

pub(crate) type WorkspaceTypePaths = HashMap<(usize, String), Vec<(Option<usize>, TypeId)>>;
type TypePathsByName<'a> = HashMap<&'a str, Vec<(usize, &'a str, &'a [(Option<usize>, TypeId)])>>;
pub(crate) type ParsedUnit<'mir> = (Option<(usize, usize)>, bool, Vec<ParsedMirFn<'mir>>);

struct StructDefInfo {
    doc: usize,
    type_params: Vec<String>,
    fields: Vec<TyRaw>,
}

#[derive(Default)]
struct MirCallerDefs<'a> {
    methods: HashMap<(usize, usize, &'a str), Vec<usize>>,
    paths: HashMap<String, Vec<usize>>,
    names: HashMap<&'a str, Vec<usize>>,
}

pub(crate) struct DropIndex<'a> {
    ctx: &'a Ctx<'a>,
    defs: &'a [Def],
    caller_defs: HashMap<&'a str, MirCallerDefs<'a>>,
    docs_by_path: HashMap<&'a str, Vec<usize>>,
    members: HashSet<String>,
    /// `crate_ident` (`target.name.replace('-', "_")`) -> workspace `(pkg_idx, target_idx)` for lib targets.
    crate_ident_to_lib: HashMap<String, Vec<(usize, usize)>>,
    /// Per package: transitive reachable workspace package indices (`None` if deps metadata absent).
    reachable_pkgs: Vec<Option<HashSet<usize>>>,
    /// `(pkg_idx, crate_rel_path)` -> `(target_opt, TypeId)` for canonical type defs and `pub use` re-exports.
    pub(crate) type_by_path: WorkspaceTypePaths,
    /// How many distinct workspace type definitions share a `TypeId` (detects intra-function collisions).
    type_def_count: HashMap<TypeId, usize>,
    /// Workspace `struct` definitions with their owned field ASTs (for field drop descent).
    struct_defs: HashMap<TypeId, Vec<StructDefInfo>>,
    /// Workspace `type Alias = Target;` definitions: `TypeId` -> `(doc, rhs TyRaw)`.
    aliases: HashMap<TypeId, Vec<(usize, TyRaw)>>,
    /// `TypeId` -> active `Role::Graph` `Drop::drop` def indices.
    drop_impls: HashMap<TypeId, Vec<usize>>,
    /// Known workspace type names that have a `Drop::drop` impl (for accurate unresolved diagnostics).
    drop_type_names: HashSet<String>,
    /// Per `(pkg_idx, target_idx)` with a full rustc `MirUnit`: set of `(doc, impl_idx)` whose `::drop` was compiled.
    compiled_drop_impls: HashMap<(usize, usize), HashSet<(usize, usize)>>,
}

pub(crate) struct MirEdges {
    pub sites: Vec<(usize, Site)>,
    pub drop_stats: AnalysisStats,
    pub direct_sites: Vec<(usize, Site)>,
    pub generated: generated::Evidence,
    pub timings: Vec<crate::PhaseTiming>,
}

/// Extracts MIR call sites, direct call pairs and implicit Drop diagnostic counts.
pub(crate) fn analyze_edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    mir: &[MirUnit],
    exec: &crate::callable::ExecEvidence,
) -> MirEdges {
    let mut stats = AnalysisStats {
        units_received: mir.len(),
        ..AnalysisStats::default()
    };
    use crate::PhaseTiming;
    use std::time::Instant;

    let mut timings = Vec::new();
    if mir.is_empty() {
        return MirEdges {
            sites: Vec::new(),
            drop_stats: stats,
            direct_sites: Vec::new(),
            generated: Default::default(),
            timings: ["mir.parse", "mir.map_callers", "mir.drop_flow"]
                .map(PhaseTiming::empty)
                .into(),
        };
    }

    let start = Instant::now();
    let mut parsed_units = parse_units(ctx, mir);
    stats.units_matched = parsed_units.iter().filter(|(t, _, _)| t.is_some()).count();
    stats.functions_parsed = parsed_units.iter().map(|(_, _, fns)| fns.len()).sum();

    timings.push(PhaseTiming::new(
        "mir.parse",
        start,
        &[("mirBodies", stats.functions_parsed)],
    ));
    let start = Instant::now();
    let drop_index = DropIndex::build(ctx, defs, members, skip_doc, &parsed_units);
    let compared = map_callers(&drop_index, &mut parsed_units);
    timings.push(PhaseTiming::new(
        "mir.map_callers",
        start,
        &[
            ("callerLookups", stats.functions_parsed),
            ("defsCompared", compared),
        ],
    ));
    let start = Instant::now();
    let CallEdges {
        direct_sites,
        generated,
        conversions,
    } = call_edges(&drop_index, &parsed_units, mir, exec);
    timings.push(PhaseTiming::new(
        "mir.call_edges",
        start,
        &[(
            "directCallPairs",
            direct_sites
                .chunk_by(|(from, a), (other, b)| from == other && a.to == b.to)
                .count(),
        )],
    ));
    let start = Instant::now();
    let has_drops = !drop_index.drop_impls.is_empty();
    let mut out = drop_sites(&drop_index, mir, &parsed_units, &mut stats);
    out.extend(conversions);
    timings.push(PhaseTiming::new(
        "mir.drop_flow",
        start,
        &[(
            "mirBodies",
            if has_drops { stats.functions_parsed } else { 0 },
        )],
    ));
    MirEdges {
        sites: out,
        drop_stats: stats,
        direct_sites,
        generated,
        timings,
    }
}

struct CallEdges {
    direct_sites: Vec<(usize, Site)>,
    generated: generated::Evidence,
    conversions: Vec<(usize, Site)>,
}

fn call_edges<'mir>(
    drop_index: &DropIndex,
    parsed_units: &[ParsedUnit<'mir>],
    mir: &'mir [MirUnit],
    exec: &crate::callable::ExecEvidence,
) -> CallEdges {
    let ctx = drop_index.ctx;
    let mut type_paths = TypePathsByName::new();
    for ((pkg, path), entries) in &drop_index.type_by_path {
        let name = path.rsplit("::").next().unwrap_or(path);
        type_paths
            .entry(name)
            .or_default()
            .push((*pkg, path, entries));
    }
    let ((direct_sites, generated), mut conversions) = atlas_common::par::both(
        || mir_base::direct_calls(drop_index, parsed_units, mir, &type_paths, exec),
        || crate::convert::mir_edges(ctx, drop_index, parsed_units),
    );
    conversions.extend(crate::fnptr::mir_edges(ctx, parsed_units));
    conversions.extend(registered::mir_edges(ctx, drop_index, parsed_units));
    CallEdges {
        direct_sites,
        generated,
        conversions,
    }
}

fn parse_units<'a>(ctx: &Ctx, mir: &'a [MirUnit]) -> Vec<ParsedUnit<'a>> {
    let weight = |i: usize| mir[i].text.len();
    atlas_common::par::map(mir.len(), weight, |i| {
        let unit = &mir[i];
        let target = match_mir_unit_target(ctx, unit);
        let full = is_full_rustc_mir(&unit.text);
        let fns = if target.is_some() {
            parse_mir_functions(&unit.text)
        } else {
            Vec::new()
        };
        (target, full, fns)
    })
}

fn map_callers(drop_index: &DropIndex, parsed_units: &mut [ParsedUnit]) -> usize {
    let mut compared = 0;
    for (target, _, fns) in parsed_units {
        let Some((pkg, ti)) = *target else { continue };
        for f in fns {
            let mut error = None;
            f.caller = drop_index.resolve_caller(pkg, ti, f, &mut error, &mut compared);
            f.caller_error = error;
            f.lexical_caller = f
                .caller
                .or_else(|| mir_base::lexical_caller(drop_index, (pkg, ti), f, &mut compared));
        }
    }
    compared
}

#[cfg(test)]
mod tests;
