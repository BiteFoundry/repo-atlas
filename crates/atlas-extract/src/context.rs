//! Call-context specialization for shared functions (channel origins and `dyn`/generic trait
//! receiver types).
//!
//! 1. **Channel origins (RCA 1)**: identifies channel creation sites (`mpsc::channel()`,
//!    `tokio::sync::mpsc::unbounded_channel()`, `watch::channel()`, …) and tracks handle origins
//!    through `let` bindings, `clone`/`subscribe`/smart-pointer wrappers, struct fields, function
//!    arguments, and return values. Same-type channels with provably disjoint origins are excluded
//!    in `adapters::channel_edges`; shared functions that receive different channel origins from
//!    different callers keep both edges in `base.edges` and guard them with optional `Edge.ctx`.
//! 2. **Trait/dyn receivers (RCA 2)**: reuses [`crate::generic::Solver`] to track concrete types
//!    through constructors, `Arc<dyn Trait>` casts, `.as_ref()`/`.clone()`, struct fields, and
//!    function arguments. Shared functions keep all valid `dyn` and default-method edges in
//!    `base.edges`, guarded by `Edge.ctx` so each caller context only follows its own
//!    implementations and genuinely inherited default methods.
//! 3. **Binary closures**: a binary main carries its linked packages to shared functions that
//!    can reach a call into an unlinked package or a binary-specific dynamic dispatch.
//! 4. **Bounded specialization & pruning**: channel/type contexts are capped per function
//!    and binary closure (`CTX_MAX`), including under direct or mutual recursion.
//!    Contexts that do not differentiate any reachable edge are pruned completely so graphs
//!    without context-dependent shared paths emit zero `ctx` annotations.

use crate::adapters;
use crate::generic::{self, ParamSlot, Solver, Ty};
use crate::index::{Kind, Pos};
use crate::process;
use crate::symbol::Symbol;
use crate::syntax::{BindPat, BindProjection, Call, FieldWrite, Shape};
use crate::workspace::BinaryClosures;
use crate::{Ctx, Def, EdgeKind, PhaseTiming, Role, Site};
use atlas_model::schema::{Edge, EdgeContext};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Instant;

mod discover;
mod emit;
mod entries;
mod eval;
mod index;
mod origins;
mod owners;
mod provenance;
mod prune;
mod shape;
#[cfg(test)]
mod tests;
mod unmade;

use discover::discover_contexts;
use emit::emit_edge_ctx_rules;
use entries::compute_test_entry_contexts;
use index::prepare_and_index_edges;
pub(crate) use origins::resolve_field_write;
use owners::OwnerEval;
use provenance::build_binary_provenance;
use prune::collect_and_prune_transitions;
use shape::OriginEval;
use unmade::unmade_impls;

/// Maximum distinct channel origins tracked for one value before widening to `Top`.
const ORIGIN_MAX: usize = 16;
/// Maximum channel/type specializations per function and binary closure.
const CTX_MAX: usize = 16;

/// Channel creation function names (matched alongside [`adapters::is_channel`]).
const CHAN_CTOR_NAMES: [&str; 6] = [
    "channel",
    "sync_channel",
    "unbounded_channel",
    "bounded",
    "unbounded",
    "broadcast",
];

/// Methods that preserve a channel handle's creation origin (cloning, subscribing, borrowing,
/// locking, unwrapping).
const ORIGIN_PRESERVING_METHODS: [&str; 15] = [
    "clone",
    "subscribe",
    "as_ref",
    "as_mut",
    "deref",
    "deref_mut",
    "lock",
    "read",
    "write",
    "unwrap",
    "expect",
    "borrow",
    "borrow_mut",
    "downgrade",
    "upgrade",
];

/// Origin set of a channel handle (sender or receiver).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OriginVal {
    /// No origin observed yet during fixed-point iteration.
    Empty,
    /// Known non-empty set of channel creation site IDs.
    Exact(BTreeSet<u32>),
    /// Origin cannot be narrowed (external input, untracked container, or > `ORIGIN_MAX`).
    Top,
}

impl OriginVal {
    fn join(&mut self, other: &OriginVal) -> bool {
        match (&mut *self, other) {
            (_, OriginVal::Empty) | (OriginVal::Top, _) => false,
            (_, OriginVal::Top) => {
                *self = OriginVal::Top;
                true
            }
            (OriginVal::Empty, OriginVal::Exact(s)) => {
                if s.is_empty() {
                    false
                } else {
                    *self = OriginVal::Exact(s.clone());
                    true
                }
            }
            (OriginVal::Exact(a), OriginVal::Exact(b)) => {
                let mut changed = false;
                for &x in b {
                    if a.len() >= ORIGIN_MAX && !a.contains(&x) {
                        *self = OriginVal::Top;
                        return true;
                    }
                    changed |= a.insert(x);
                }
                changed
            }
        }
    }

    /// Whether a send with origin `self` can reach a receive with origin `other`.
    /// When either side is unknown (`Top` or `Empty`), conservatively returns `true`.
    pub(crate) fn matches(&self, other: &OriginVal) -> bool {
        match (self, other) {
            (OriginVal::Exact(a), OriginVal::Exact(b)) if !a.is_empty() && !b.is_empty() => {
                !a.is_disjoint(b)
            }
            _ => true,
        }
    }
}

/// One channel send edge emitted by `adapters::channel_edges`, kept for per-context filtering.
#[derive(Debug, Clone)]
pub(crate) struct ChanEdgeSite {
    pub from: usize,
    pub to: usize,
    pub doc: usize,
    pub at: Pos,
    pub recv_origins: OriginVal,
    /// Whether every matching receive site in `to` reads a channel stored in a field of `self`.
    pub recv_on_self: bool,
}

type LocalWrites<'a> = HashMap<&'a str, Vec<(Shape, Option<usize>)>>;
/// Function and context indices.
type ContextKey = (usize, usize);

/// Workspace-wide channel creation origin analysis.
pub(crate) struct ChanOrigins<'a> {
    /// `(doc, call_pos)` of channel constructors → unique creation site ID.
    ctors: HashMap<(usize, Pos), u32>,
    /// Per document: local SCIP symbol → definition position.
    local_defs: Vec<HashMap<&'a str, Pos>>,
    /// Per document: local SCIP symbol → `(init_shape, tuple_element_index)` writes.
    local_inits: Vec<LocalWrites<'a>>,
    /// Per function `Def`: parameter definition positions in order (`self` included if present).
    fn_params: Vec<Vec<Option<Pos>>>,
    /// Per function `Def`: whether the first input is `self`.
    fn_has_self: Vec<bool>,
    /// Resolved struct field symbol → union of written channel origins (absent ⇒ `Top`).
    field_origins: HashMap<&'a str, OriginVal>,
    /// `(callee_def, param_index)` → union of channel origins passed across all workspace callers.
    param_origins: HashMap<(usize, usize), OriginVal>,
    /// Per function `Def`: channel origin returned by the function (absent/Empty ⇒ `Top`).
    ret_origins: Vec<OriginVal>,
}

fn is_wrapper_call(sym: &str) -> bool {
    if sym.ends_with("]clone().") {
        return true;
    }
    if sym.ends_with("]new().") {
        return ["Box", "Arc", "Rc", "Mutex", "RwLock", "Pin"]
            .iter()
            .any(|w| sym.contains(&format!("impl#[`{w}<T")));
    }
    sym.ends_with("Option#Some#") || sym.ends_with("Result#Ok#")
}

/// A graph function's binary closure, channel origins/owners and concrete parameter types.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
struct FnContext {
    closure: Option<u16>,
    chans: BTreeMap<usize, BTreeSet<u32>>,
    chan_owners: BTreeMap<usize, BTreeSet<Ty>>,
    types: BTreeMap<ParamSlot, BTreeSet<Ty>>,
}

impl FnContext {
    fn is_empty(&self) -> bool {
        self.closure.is_none()
            && self.chans.is_empty()
            && self.chan_owners.is_empty()
            && self.types.is_empty()
    }
}

/// What kinds of call sites connect `(from, to)` inside the graph.
#[derive(Default)]
struct EdgeSources<'a> {
    /// Direct non-trait call/spawn sites from `from` to `to`: `(doc, call_ref)`.
    direct_calls: Vec<(usize, &'a Call)>,
    /// Whether `from -> to` has an unconditional non-trait, non-channel edge (e.g. direct call,
    /// callback, try conversion, HTTP/gRPC, derive call, middleware).
    has_unconditional: bool,
    /// Trait call sites in `from` that target `to` (either as an override `dyn` or default `call`):
    /// `(dyn_site_idx, is_default_method)`.
    trait_sites: Vec<(usize, bool)>,
    /// Channel send sites in `from` that target `to` (indices into `chan_sites`).
    chan_sites: Vec<usize>,
}

/// Borrowed analysis inputs shared by the `attach_edge_contexts` phases.
pub(crate) struct ContextInput<'a> {
    pub ctx: &'a Ctx<'a>,
    pub graph: &'a [usize],
    pub skip_doc: &'a [bool],
    pub out: &'a [Vec<Site>],
    pub exec: &'a crate::callable::ExecEvidence,
    pub process_res: &'a process::ProcessResult,
    pub solver: &'a Solver<'a, 'a>,
    pub chan_origins: &'a ChanOrigins<'a>,
    pub found: &'a crate::adapters::Found,
    pub dyn_sites: &'a [generic::DynSite],
    pub test_targets: &'a [Vec<usize>],
}

/// Graph edges indexed by endpoint defs, the call/trait/channel sites behind each edge, and the
/// direct calls of test/test-only callers.
struct IndexedEdges<'a> {
    id_to_def: HashMap<&'a str, usize>,
    has_dyn: bool,
    main_cids: BTreeMap<usize, Option<u16>>,
    edge_by_kind: HashMap<(usize, usize, EdgeKind), usize>,
    sources: Vec<EdgeSources<'a>>,
    test_calls: HashMap<(usize, usize), Vec<(usize, &'a Call)>>,
    test_unconditional: HashSet<(usize, usize)>,
    out_edges: HashMap<usize, Vec<(usize, usize)>>,
}

/// Per program `(closure id, unmade dyn impls)`, the linked package sets, the functions that
/// reach a program-dependent edge, and each binary main's program id.
type BinaryProvenance<'a> = (
    Vec<(Option<u16>, BTreeSet<usize>)>,
    Vec<HashSet<&'a str>>,
    HashSet<usize>,
    HashMap<usize, u16>,
);

/// Evaluates the contexts calls carry along graph edges. `edges` is passed per call so phase 5
/// can write `Edge.ctx` while phase 6 still evaluates direct calls.
struct ContextEval<'a> {
    input: &'a ContextInput<'a>,
    ix: &'a IndexedEdges<'a>,
    binary: Option<BinaryProvenance<'a>>,
}

type Group = (usize, Option<u16>);

/// Phase 2 result: reachable contexts per graph function, plus the groups and test helpers whose
/// contexts overflowed `CTX_MAX`.
struct DiscoverResult {
    fn_contexts: HashMap<usize, Vec<FnContext>>,
    collapsed: HashSet<Group>,
    helper_collapsed: HashSet<usize>,
}

/// Phases 3–4 result: per-edge transitions and the labels of contexts that survived pruning.
struct PrunedTransitions {
    label_of: HashMap<(usize, usize), String>,
    useful_by_fn: HashMap<usize, Vec<(usize, String)>>,
    base_trans: Vec<Vec<Option<usize>>>,
    ctx_trans: HashMap<ContextKey, Vec<Option<Vec<Option<usize>>>>>,
}

/// Computes minimal call-context transition/guard annotations (`Edge.ctx`) for context-dependent
/// shared graph functions and attaches them to `edges` in place. Also returns per-test entry
/// context labels `(test_def, graph_entry_def) -> sorted labels` for tests that enter a graph
/// function exclusively in specialized context(s).
pub(crate) fn attach_edge_contexts(
    input: &ContextInput<'_>,
    edges: &mut Vec<Edge>,
    timings: &mut [PhaseTiming; 3],
) -> HashMap<(usize, usize), Vec<String>> {
    let start = Instant::now();
    let [transitions_timing, prune_timing, test_timing] = timings;
    if edges.is_empty() {
        return HashMap::new();
    }
    let (ix, closures) = prepare_and_index_edges(input, edges);
    let eval = ContextEval {
        input,
        ix: &ix,
        binary: build_binary_provenance(input, edges, &ix, closures),
    };
    let discovered = discover_contexts(&eval, edges);
    if discovered.fn_contexts.values().all(Vec::is_empty) {
        transitions_timing.wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        return HashMap::new();
    }
    let Some(pruned) = collect_and_prune_transitions(
        &eval,
        &discovered,
        edges,
        start,
        transitions_timing,
        prune_timing,
    ) else {
        return HashMap::new();
    };
    emit_edge_ctx_rules(input, &ix.out_edges, &pruned, edges);
    compute_test_entry_contexts(&eval, &discovered, &pruned, test_timing)
}

/// A net edge or a spawn of another binary leaves the current program.
fn is_process_boundary(edge: &Edge) -> bool {
    edge.kind == EdgeKind::Net
        || (edge.kind == EdgeKind::Spawn
            && edge.via.as_deref().is_some_and(|s| s.starts_with("bin:")))
}
