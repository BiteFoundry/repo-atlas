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
//! 3. **Bounded specialization & pruning**: context propagation runs to a fixed point with a per-
//!    function cap (`CTX_MAX`), guaranteeing termination even under direct or mutual recursion.
//!    Contexts that do not differentiate any reachable edge are pruned completely so graphs
//!    without context-dependent shared paths emit zero `ctx` annotations.

use crate::adapters;
use crate::cli_guard;
use crate::generic::{self, ParamSlot, Solver, Ty};
use crate::index::{Kind, Pos};
use crate::process;
use crate::symbol::Symbol;
use crate::syntax::{BindPat, Call, FieldWrite, Shape};
use crate::{Ctx, Def, EdgeKind, Role, Site};
use atlas_model::schema::{Edge, EdgeContext};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// Maximum distinct channel origins tracked for one value before widening to `Top`.
const ORIGIN_MAX: usize = 16;
/// Maximum distinct call contexts specialized per function before collapsing to unconstrained.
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

fn is_channel_ctor(raw: &str, sym: &Symbol, name: &str) -> bool {
    adapters::is_channel(raw, sym) && CHAN_CTOR_NAMES.contains(&name)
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

/// Resolves a field write's target SCIP field symbol (either directly from SCIP at `field_at`,
/// or via the struct type symbol + field name for shorthand initializers like `Self { tx, rx }`).
pub(crate) fn resolve_field_write<'a>(
    ctx: &Ctx<'a>,
    di: usize,
    fw: &FieldWrite,
) -> Option<&'a str> {
    if let Some(sym) = ctx.symbol_at(di, fw.field_at)
        && ctx.ix.kind(sym) == Kind::Field
    {
        return Some(sym);
    }
    let struct_sym = if fw.struct_name.as_deref() == Some("Self") {
        let g = ctx.enclosing(di, fw.field_at)?;
        let impl_ty = ctx.defs[g].sym.impl_of().map(|(ty, _)| ty)?;
        let short = crate::symbol::short_type(impl_ty);
        let name = short.split('<').next().unwrap_or(short);
        let name = name.rsplit("::").next().unwrap_or(name);
        let pkg = ctx.defs[g].sym.package.as_str();
        let suffix = format!("/{name}#");
        ctx.ix
            .symbols
            .keys()
            .find(|s| {
                s.ends_with(&suffix)
                    && ctx.ix.kind(s) == Kind::Type
                    && Symbol::parse(s).is_some_and(|p| p.package == pkg)
            })
            .map(|s| &**s)
    } else if let Some(sat) = fw.struct_at {
        ctx.symbol_at(di, sat)
            .filter(|sym| ctx.ix.kind(sym) == Kind::Type)
    } else {
        None
    }?;
    let candidate = format!("{struct_sym}{}.", fw.field_name);
    ctx.ix
        .symbols
        .get_key_value(candidate.as_str())
        .filter(|(_, info)| info.kind == Kind::Field)
        .map(|(k, _)| &**k)
}

/// Whether a SCIP field/parameter signature looks like a channel sender or receiver type.
fn sig_looks_like_channel(sig: &str) -> bool {
    sig.contains("Sender") || sig.contains("Receiver")
}

impl<'a> ChanOrigins<'a> {
    /// Analyzes channel creation sites and propagates their origins across locals, struct fields,
    /// function parameters, and return values.
    pub(crate) fn analyze(ctx: &Ctx<'a>, skip_doc: &[bool]) -> Self {
        let mut ctors: HashMap<(usize, Pos), u32> = HashMap::new();
        let mut local_defs: Vec<HashMap<&'a str, Pos>> = Vec::with_capacity(ctx.ix.documents.len());
        let mut local_inits: Vec<LocalWrites<'a>> = Vec::with_capacity(ctx.ix.documents.len());

        for (di, d) in ctx.ix.documents.iter().enumerate() {
            local_defs.push(
                d.local_occ
                    .iter()
                    .filter(|(_, _, is_def)| *is_def)
                    .map(|(p, s, _)| (&**s, *p))
                    .collect(),
            );
            let mut inits: HashMap<&'a str, Vec<(Shape, Option<usize>)>> = HashMap::new();
            if !skip_doc[di]
                && let Some(syn) = ctx.syntax[di].as_ref()
            {
                for c in &syn.calls {
                    if let Some(raw) = ctx.symbol_at(di, c.at)
                        && let Some(sym) = Symbol::parse(raw)
                        && is_channel_ctor(raw, &sym, &c.name)
                    {
                        let next_id = ctors.len() as u32;
                        ctors.entry((di, c.at)).or_insert(next_id);
                    }
                }
                for lb in &syn.locals {
                    match &lb.pat {
                        BindPat::Single(pos) => {
                            let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                            if let Some((_, sym, _)) =
                                d.local_occ.get(i).filter(|(q, _, _)| q == pos)
                            {
                                inits
                                    .entry(&**sym)
                                    .or_default()
                                    .push((lb.init.clone(), None));
                            }
                        }
                        BindPat::Tuple(elems) => {
                            for (idx, opt_pos) in elems.iter().enumerate() {
                                if let Some(pos) = opt_pos {
                                    let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                                    if let Some((_, sym, _)) =
                                        d.local_occ.get(i).filter(|(q, _, _)| q == pos)
                                    {
                                        inits
                                            .entry(&**sym)
                                            .or_default()
                                            .push((lb.init.clone(), Some(idx)));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            local_inits.push(inits);
        }

        let mut fn_params = vec![Vec::new(); ctx.defs.len()];
        let mut fn_has_self = vec![false; ctx.defs.len()];
        for (i, def) in ctx.defs.iter().enumerate() {
            if let Some(syn) = ctx.syntax[def.doc].as_ref()
                && let Some(sig) = syn.fn_sigs.iter().find(|s| s.at == def.at)
            {
                fn_has_self[i] = sig.inputs.first().is_some_and(|inp| inp.is_self);
                fn_params[i] = sig.inputs.iter().map(|inp| inp.at).collect();
            }
        }

        // Pre-collect channel-typed field writes, workspace calls passing channel args, and returns.
        let mut field_writes: Vec<(usize, Option<usize>, &'a str, Shape)> = Vec::new();
        let mut param_calls: Vec<(usize, Option<usize>, usize, usize, Shape)> = Vec::new();
        let mut fn_rets: Vec<(usize, usize, Shape)> = Vec::new();

        if !ctors.is_empty() {
            for (di, syn) in ctx.syntax.iter().enumerate() {
                if skip_doc[di] {
                    continue;
                }
                let Some(syn) = syn.as_ref() else { continue };
                for fw in &syn.field_writes {
                    if let Some(fsym) = resolve_field_write(ctx, di, fw)
                        && ctx
                            .ix
                            .symbols
                            .get(fsym)
                            .and_then(|info| info.sig.as_deref())
                            .is_some_and(sig_looks_like_channel)
                    {
                        let g = ctx.enclosing(di, fw.field_at);
                        field_writes.push((di, g, fsym, fw.value.clone()));
                    }
                }
                for c in &syn.calls {
                    let Some(raw) = ctx.symbol_at(di, c.at) else {
                        continue;
                    };
                    let Some(callee) = ctx.resolve(raw, di, c.at) else {
                        continue;
                    };
                    let caller = ctx.enclosing(di, c.at);
                    let has_self = fn_has_self[callee];
                    let params = &fn_params[callee];
                    let mut shapes: Vec<&Shape> = c.shapes.iter().collect();
                    let mut pairs: Vec<(usize, &Shape)> = Vec::new();
                    if c.method {
                        if has_self && let Some(recv) = &c.recv {
                            pairs.push((0, recv));
                        }
                    } else if has_self && !shapes.is_empty() {
                        let s0 = shapes.remove(0);
                        pairs.push((0, s0));
                    }
                    let start_idx = usize::from(has_self);
                    for (offset, sh) in shapes.into_iter().enumerate() {
                        let pidx = start_idx + offset;
                        if pidx < params.len() {
                            pairs.push((pidx, sh));
                        }
                    }
                    let callee_doc = ctx.defs[callee].doc;
                    let callee_d = &ctx.ix.documents[callee_doc];
                    for (pidx, sh) in pairs {
                        let is_chan_param = params.get(pidx).copied().flatten().is_some_and(|pp| {
                            let k = callee_d.local_occ.partition_point(|(q, _, _)| q < &pp);
                            callee_d
                                .local_occ
                                .get(k)
                                .filter(|(q, _, _)| *q == pp)
                                .and_then(|(_, sym, _)| callee_d.local_info.get(sym))
                                .and_then(|info| info.sig.as_deref())
                                .is_some_and(sig_looks_like_channel)
                        });
                        if is_chan_param {
                            param_calls.push((di, caller, callee, pidx, sh.clone()));
                        }
                    }
                }
                for (pos, sh) in &syn.returns {
                    if let Some(f) = ctx.enclosing(di, *pos) {
                        fn_rets.push((di, f, sh.clone()));
                    }
                }
            }
        }

        let mut origins = Self {
            ctors,
            local_defs,
            local_inits,
            fn_params,
            fn_has_self,
            field_origins: HashMap::new(),
            param_origins: HashMap::new(),
            ret_origins: vec![OriginVal::Empty; ctx.defs.len()],
        };

        if origins.ctors.is_empty() {
            return origins;
        }

        // First discover known origins, then widen missing inputs to unknown. Each join
        // grows a finite set or widens it to Top, including for recursive wrappers.
        let empty_ctx = HashMap::new();
        for empty_is_top in [false, true] {
            loop {
                let mut changed = false;
                for (di, g, fsym, sh) in &field_writes {
                    let v = origins.eval_shape_inner(
                        ctx,
                        *di,
                        *g,
                        sh,
                        None,
                        &empty_ctx,
                        empty_is_top,
                        0,
                    );
                    changed |= origins
                        .field_origins
                        .entry(*fsym)
                        .or_insert(OriginVal::Empty)
                        .join(&v);
                }
                for (di, caller, callee, pidx, sh) in &param_calls {
                    let v = origins.eval_shape_inner(
                        ctx,
                        *di,
                        *caller,
                        sh,
                        None,
                        &empty_ctx,
                        empty_is_top,
                        0,
                    );
                    changed |= origins
                        .param_origins
                        .entry((*callee, *pidx))
                        .or_insert(OriginVal::Empty)
                        .join(&v);
                }
                for (di, f, sh) in &fn_rets {
                    let v = origins.eval_shape_inner(
                        ctx,
                        *di,
                        Some(*f),
                        sh,
                        None,
                        &empty_ctx,
                        empty_is_top,
                        0,
                    );
                    changed |= origins.ret_origins[*f].join(&v);
                }
                if !changed {
                    break;
                }
            }
        }
        origins
    }

    /// Evaluates the channel origin of expression `sh` inside function `g` (context-insensitively).
    pub(crate) fn eval_expr(
        &self,
        ctx: &Ctx<'a>,
        doc: usize,
        g: Option<usize>,
        sh: &Shape,
    ) -> OriginVal {
        if self.ctors.is_empty() {
            return OriginVal::Top;
        }
        self.eval_shape_inner(ctx, doc, g, sh, None, &HashMap::new(), true, 0)
    }

    /// Evaluates the channel origin of expression `sh` inside function `g`, using `param_ctx` for
    /// `g`'s own parameters.
    pub(crate) fn eval_expr_with_ctx(
        &self,
        ctx: &Ctx<'a>,
        doc: usize,
        g: Option<usize>,
        sh: &Shape,
        param_ctx: &HashMap<usize, BTreeSet<u32>>,
    ) -> OriginVal {
        if self.ctors.is_empty() {
            return OriginVal::Top;
        }
        self.eval_shape_inner(ctx, doc, g, sh, None, param_ctx, true, 0)
    }

    /// Evaluates channel origin bindings passed into `callee`'s parameters at call site `(di, at)`.
    pub(crate) fn call_origin_bindings(
        &self,
        ctx: &Ctx<'a>,
        di: usize,
        caller: Option<usize>,
        call: &Call,
        callee: usize,
        caller_ctx: &HashMap<usize, BTreeSet<u32>>,
    ) -> HashMap<usize, BTreeSet<u32>> {
        let mut out = HashMap::new();
        if self.ctors.is_empty() {
            return out;
        }
        let has_self = self.fn_has_self[callee];
        let params = &self.fn_params[callee];
        let mut shapes: Vec<&Shape> = call.shapes.iter().collect();
        let mut pairs: Vec<(usize, &Shape)> = Vec::new();
        if call.method {
            if has_self && let Some(recv) = &call.recv {
                pairs.push((0, recv));
            }
        } else if has_self && !shapes.is_empty() {
            let s0 = shapes.remove(0);
            pairs.push((0, s0));
        }
        let start_idx = usize::from(has_self);
        for (offset, sh) in shapes.into_iter().enumerate() {
            let pidx = start_idx + offset;
            if pidx < params.len() {
                pairs.push((pidx, sh));
            }
        }
        let callee_doc = ctx.defs[callee].doc;
        let callee_d = &ctx.ix.documents[callee_doc];
        for (pidx, sh) in pairs {
            let is_chan_param = params.get(pidx).copied().flatten().is_some_and(|pp| {
                let k = callee_d.local_occ.partition_point(|(q, _, _)| q < &pp);
                callee_d
                    .local_occ
                    .get(k)
                    .filter(|(q, _, _)| *q == pp)
                    .and_then(|(_, sym, _)| callee_d.local_info.get(sym))
                    .and_then(|info| info.sig.as_deref())
                    .is_some_and(sig_looks_like_channel)
            });
            if !is_chan_param {
                continue;
            }
            if let OriginVal::Exact(set) =
                self.eval_shape_inner(ctx, di, caller, sh, None, caller_ctx, true, 0)
                && !set.is_empty()
            {
                out.insert(pidx, set);
            }
        }
        out
    }

    /// Evaluates concrete generic owner struct types of a channel handle expression `sh` inside
    /// `caller` (e.g. `&self.tx` on `Driver<Inline>` -> `{ Driver<Inline> }`), tracing local
    /// bindings, clones/wrappers, and `caller_chan_owners`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_chan_owners(
        &self,
        ctx: &Ctx<'a>,
        solver: &Solver<'_, '_>,
        doc: usize,
        caller: Option<usize>,
        at: Pos,
        sh: &Shape,
        caller_types: &HashMap<ParamSlot, BTreeSet<Ty>>,
        caller_chan_owners: &HashMap<usize, BTreeSet<Ty>>,
        depth: usize,
    ) -> Option<BTreeSet<Ty>> {
        if depth > 10 || self.ctors.is_empty() {
            return None;
        }
        match sh {
            Shape::Ref(inner) | Shape::Deref(inner) | Shape::Cast(inner, _) => self
                .eval_chan_owners(
                    ctx,
                    solver,
                    doc,
                    caller,
                    at,
                    inner,
                    caller_types,
                    caller_chan_owners,
                    depth + 1,
                ),
            Shape::MethodCall(recv, name, _)
                if ORIGIN_PRESERVING_METHODS.contains(&name.as_str()) =>
            {
                self.eval_chan_owners(
                    ctx,
                    solver,
                    doc,
                    caller,
                    at,
                    recv,
                    caller_types,
                    caller_chan_owners,
                    depth + 1,
                )
            }
            Shape::CallPath(p, Some(arg))
                if ctx.symbol_at(doc, *p).is_some_and(is_wrapper_call) =>
            {
                self.eval_chan_owners(
                    ctx,
                    solver,
                    doc,
                    caller,
                    at,
                    arg,
                    caller_types,
                    caller_chan_owners,
                    depth + 1,
                )
            }
            Shape::Field(base, _) => {
                let raw = solver.eval_expr_types(doc, at, caller, base, caller_types)?;
                let mut owners = BTreeSet::new();
                for t in raw {
                    let mut cur = t.strip_refs();
                    while let Some(next) = cur.peel() {
                        cur = next.strip_refs();
                    }
                    if let Ty::Named(_, args) = cur
                        && !args.is_empty()
                    {
                        owners.insert(cur.clone());
                    } else {
                        return None;
                    }
                }
                (!owners.is_empty() && owners.len() <= ORIGIN_MAX).then_some(owners)
            }
            Shape::Local(p) => {
                let d = &ctx.ix.documents[doc];
                let i = d.local_occ.partition_point(|(q, _, _)| q < p);
                let (_, sym, _) = d.local_occ.get(i).filter(|(q, _, _)| q == p)?;
                if let Some(&def) = self.local_defs[doc].get(&**sym)
                    && let Some(f) = caller
                    && let Some(pidx) = self.fn_params[f].iter().position(|op| *op == Some(def))
                {
                    return caller_chan_owners.get(&pidx).cloned();
                }
                let inits = self.local_inits[doc].get(&**sym)?;
                if inits.is_empty() {
                    return None;
                }
                let mut out = BTreeSet::new();
                for (init_sh, _) in inits {
                    let vals = self.eval_chan_owners(
                        ctx,
                        solver,
                        doc,
                        caller,
                        at,
                        init_sh,
                        caller_types,
                        caller_chan_owners,
                        depth + 1,
                    )?;
                    out.extend(vals);
                    if out.len() > ORIGIN_MAX {
                        return None;
                    }
                }
                (!out.is_empty()).then_some(out)
            }
            _ => None,
        }
    }

    /// Evaluates channel owner struct bindings passed into `callee`'s channel parameters at `call`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn call_chan_owner_bindings(
        &self,
        ctx: &Ctx<'a>,
        solver: &Solver<'_, '_>,
        di: usize,
        caller: Option<usize>,
        call: &Call,
        callee: usize,
        caller_types: &HashMap<ParamSlot, BTreeSet<Ty>>,
        caller_chan_owners: &HashMap<usize, BTreeSet<Ty>>,
    ) -> HashMap<usize, BTreeSet<Ty>> {
        let mut out = HashMap::new();
        if self.ctors.is_empty() {
            return out;
        }
        let has_self = self.fn_has_self[callee];
        let params = &self.fn_params[callee];
        let mut shapes: Vec<&Shape> = call.shapes.iter().collect();
        let mut pairs: Vec<(usize, &Shape)> = Vec::new();
        if call.method {
            if has_self && let Some(recv) = &call.recv {
                pairs.push((0, recv));
            }
        } else if has_self && !shapes.is_empty() {
            let s0 = shapes.remove(0);
            pairs.push((0, s0));
        }
        let start_idx = usize::from(has_self);
        for (offset, sh) in shapes.into_iter().enumerate() {
            let pidx = start_idx + offset;
            if pidx < params.len() {
                pairs.push((pidx, sh));
            }
        }
        let callee_doc = ctx.defs[callee].doc;
        let callee_d = &ctx.ix.documents[callee_doc];
        for (pidx, sh) in pairs {
            let is_chan_param = params.get(pidx).copied().flatten().is_some_and(|pp| {
                let k = callee_d.local_occ.partition_point(|(q, _, _)| q < &pp);
                callee_d
                    .local_occ
                    .get(k)
                    .filter(|(q, _, _)| *q == pp)
                    .and_then(|(_, sym, _)| callee_d.local_info.get(sym))
                    .and_then(|info| info.sig.as_deref())
                    .is_some_and(sig_looks_like_channel)
            });
            if !is_chan_param {
                continue;
            }
            if let Some(owners) = self.eval_chan_owners(
                ctx,
                solver,
                di,
                caller,
                call.at,
                sh,
                caller_types,
                caller_chan_owners,
                0,
            ) && !owners.is_empty()
            {
                out.insert(pidx, owners);
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_shape_inner(
        &self,
        ctx: &Ctx<'a>,
        doc: usize,
        g: Option<usize>,
        sh: &Shape,
        tuple_idx: Option<usize>,
        param_ctx: &HashMap<usize, BTreeSet<u32>>,
        empty_is_top: bool,
        depth: usize,
    ) -> OriginVal {
        if depth > 10 {
            return OriginVal::Top;
        }
        let unknown = || {
            if empty_is_top {
                OriginVal::Top
            } else {
                OriginVal::Empty
            }
        };
        let d = &ctx.ix.documents[doc];
        match sh {
            Shape::Local(p) => {
                let i = d.local_occ.partition_point(|(q, _, _)| q < p);
                let Some((_, sym, _)) = d.local_occ.get(i).filter(|(q, _, _)| q == p) else {
                    return unknown();
                };
                if let Some(&def) = self.local_defs[doc].get(&**sym)
                    && let Some(f) = g
                    && let Some(pidx) = self.fn_params[f].iter().position(|op| *op == Some(def))
                {
                    if let Some(bound) = param_ctx.get(&pidx) {
                        return OriginVal::Exact(bound.clone());
                    }
                    return match self.param_origins.get(&(f, pidx)) {
                        Some(OriginVal::Exact(s)) if !s.is_empty() => OriginVal::Exact(s.clone()),
                        Some(OriginVal::Top) => OriginVal::Top,
                        _ => unknown(),
                    };
                }
                let Some(inits) = self.local_inits[doc].get(&**sym) else {
                    return unknown();
                };
                if inits.is_empty() {
                    return unknown();
                }
                let mut acc = OriginVal::Empty;
                for (init_sh, init_tidx) in inits {
                    let v = self.eval_shape_inner(
                        ctx,
                        doc,
                        g,
                        init_sh,
                        *init_tidx,
                        param_ctx,
                        empty_is_top,
                        depth + 1,
                    );
                    acc.join(&v);
                }
                if matches!(acc, OriginVal::Empty) && empty_is_top {
                    OriginVal::Top
                } else {
                    acc
                }
            }
            Shape::Field(_, p) => {
                let Some(fsym) = ctx.symbol_at(doc, *p) else {
                    return unknown();
                };
                match self.field_origins.get(fsym) {
                    Some(OriginVal::Exact(s)) if !s.is_empty() => OriginVal::Exact(s.clone()),
                    Some(OriginVal::Top) => OriginVal::Top,
                    _ => unknown(),
                }
            }
            Shape::Ref(inner) | Shape::Deref(inner) | Shape::Cast(inner, _) => self
                .eval_shape_inner(
                    ctx,
                    doc,
                    g,
                    inner,
                    tuple_idx,
                    param_ctx,
                    empty_is_top,
                    depth + 1,
                ),
            Shape::Tuple(elems) => {
                if let Some(k) = tuple_idx
                    && let Some(el) = elems.get(k)
                {
                    return self.eval_shape_inner(
                        ctx,
                        doc,
                        g,
                        el,
                        None,
                        param_ctx,
                        empty_is_top,
                        depth + 1,
                    );
                }
                let mut acc = OriginVal::Empty;
                for el in elems {
                    let v = self.eval_shape_inner(
                        ctx,
                        doc,
                        g,
                        el,
                        None,
                        param_ctx,
                        empty_is_top,
                        depth + 1,
                    );
                    acc.join(&v);
                }
                if matches!(acc, OriginVal::Empty) && empty_is_top {
                    OriginVal::Top
                } else {
                    acc
                }
            }
            Shape::CallPath(p, arg) => {
                if let Some(&id) = self.ctors.get(&(doc, *p)) {
                    return OriginVal::Exact(BTreeSet::from([id]));
                }
                let Some(sym) = ctx.symbol_at(doc, *p) else {
                    return unknown();
                };
                if is_wrapper_call(sym)
                    && let Some(a) = arg.as_deref()
                {
                    return self.eval_shape_inner(
                        ctx,
                        doc,
                        g,
                        a,
                        tuple_idx,
                        param_ctx,
                        empty_is_top,
                        depth + 1,
                    );
                }
                if let Some(callee) = ctx.resolve(sym, doc, *p) {
                    return match &self.ret_origins[callee] {
                        OriginVal::Exact(s) if !s.is_empty() => OriginVal::Exact(s.clone()),
                        OriginVal::Top => OriginVal::Top,
                        _ => unknown(),
                    };
                }
                unknown()
            }
            Shape::MethodCall(recv, name, at) => {
                if ORIGIN_PRESERVING_METHODS.contains(&name.as_str()) {
                    return self.eval_shape_inner(
                        ctx,
                        doc,
                        g,
                        recv,
                        tuple_idx,
                        param_ctx,
                        empty_is_top,
                        depth + 1,
                    );
                }
                if let Some(sym) = ctx.symbol_at(doc, *at)
                    && let Some(callee) = ctx.resolve(sym, doc, *at)
                {
                    return match &self.ret_origins[callee] {
                        OriginVal::Exact(s) if !s.is_empty() => OriginVal::Exact(s.clone()),
                        OriginVal::Top => OriginVal::Top,
                        _ => unknown(),
                    };
                }
                unknown()
            }
            Shape::Named(_) | Shape::Closure(_) | Shape::Other => unknown(),
        }
    }
}

/// CLI argv early-return guard context for one binary `main` function: the subset of its outgoing
/// graph edge indices reachable under a resolved static argv.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct CliCtx {
    allowed_edges: BTreeSet<usize>,
}

/// Abstract call context for one graph function: known channel origins and owner struct types per
/// parameter, known concrete types per `dyn`/generic parameter, and optional CLI argv guard mode.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
struct FnContext {
    chans: BTreeMap<usize, BTreeSet<u32>>,
    chan_owners: BTreeMap<usize, BTreeSet<Ty>>,
    types: BTreeMap<ParamSlot, BTreeSet<Ty>>,
    cli: Option<CliCtx>,
}

impl FnContext {
    fn is_empty(&self) -> bool {
        self.chans.is_empty()
            && self.chan_owners.is_empty()
            && self.types.is_empty()
            && self.cli.is_none()
    }
}

/// What kinds of call sites connect `(from, to)` inside the graph.
#[derive(Default)]
struct EdgeSources<'a> {
    /// Direct non-trait call/spawn sites from `from` to `to`: `(doc, call_ref)`.
    direct_calls: Vec<(usize, &'a Call)>,
    /// Source positions inside `from` producing this edge (used by CLI guard reachability).
    ref_positions: Vec<Pos>,
    /// Whether `from -> to` has an unconditional non-trait, non-channel edge (e.g. direct call,
    /// callback, try conversion, HTTP/gRPC, derive call, middleware).
    has_unconditional: bool,
    /// Trait call sites in `from` that target `to` (either as an override `dyn` or default `call`):
    /// `(dyn_site_idx, is_default_method)`.
    trait_sites: Vec<(usize, bool)>,
    /// Channel send sites in `from` that target `to` (indices into `chan_sites`).
    chan_sites: Vec<usize>,
}

/// Computes minimal call-context transition/guard annotations (`Edge.ctx`) for context-dependent
/// shared graph functions and attaches them to `edges` in place. Also returns per-test entry
/// context labels `(test_def, graph_entry_def) -> sorted labels` for tests that enter a graph
/// function exclusively in specialized context(s).
#[allow(clippy::too_many_arguments)]
pub(crate) fn attach_edge_contexts(
    ctx: &Ctx<'_>,
    defs: &[Def],
    ids: &[String],
    graph: &[usize],
    skip_doc: &[bool],
    out: &[Vec<Site>],
    exec: &crate::callable::ExecEvidence,
    process_res: &process::ProcessResult,
    solver: &Solver<'_, '_>,
    chan_origins: &ChanOrigins<'_>,
    found: &crate::adapters::Found,
    dyn_sites: &[generic::DynSite],
    edges: &mut [Edge],
    test_targets: &[Vec<usize>],
    timings: &mut [crate::PhaseTiming; 3],
) -> HashMap<(usize, usize), Vec<String>> {
    use crate::PhaseTiming;
    use std::time::Instant;

    let start = Instant::now();
    let [transitions_timing, prune_timing, test_timing] = timings;
    if edges.is_empty() {
        return HashMap::new();
    }
    let id_to_def: HashMap<&str, usize> = graph.iter().map(|&i| (ids[i].as_str(), i)).collect();
    let chan_sites = &found.chan_sites;
    let edge_by_kind: HashMap<(usize, usize, EdgeKind), usize> = edges
        .iter()
        .enumerate()
        .filter_map(|(ei, e)| {
            Some((
                *id_to_def.get(e.from.as_str())?,
                *id_to_def.get(e.to.as_str())?,
                e.kind,
            ))
            .map(|pair| (pair, ei))
        })
        .collect();

    // 1. Index every graph edge's underlying call/trait/channel sites and source positions,
    //    and index test/test-only direct calls for test context seeding.
    let mut sources: Vec<EdgeSources<'_>> =
        (0..edges.len()).map(|_| EdgeSources::default()).collect();
    let dyn_by_pos: HashMap<(usize, Pos), usize> = dyn_sites
        .iter()
        .enumerate()
        .map(|(idx, s)| ((s.doc, s.at), idx))
        .collect();

    // Index channel send sites.
    for (ci, cs) in chan_sites.iter().enumerate() {
        if let Some(&ei) = edge_by_kind.get(&(cs.from, cs.to, EdgeKind::Chan)) {
            sources[ei].chan_sites.push(ci);
            sources[ei].ref_positions.push(cs.at);
        }
    }

    // Direct calls and non-call/unconditional markers for Role::Test / Role::TestOnly callers.
    let mut test_calls: HashMap<(usize, usize), Vec<(usize, &Call)>> = HashMap::new();
    let mut test_unconditional: HashSet<(usize, usize)> = HashSet::new();

    // Index trait sites (both overrides and default trait method calls) and direct calls.
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let syn = ctx.syntax[di].as_ref();
        for r in &d.refs {
            let Some(from) = ctx.enclosing(di, r.at) else {
                continue;
            };
            if ctx.in_local_const_init(di, r.at, from) {
                continue;
            }
            if !exec.is_executed(di, r.at) {
                continue;
            }
            if !ctx.is_graph(from) {
                if let Some(to) = ctx.resolve(&r.symbol, di, r.at)
                    && (to != from || exec.has_syntax(di))
                    && defs[to].role != Role::Test
                {
                    if let Some(call) = syn.and_then(|s| {
                        let k = s.calls.partition_point(|c| c.at < r.at);
                        s.calls.get(k).filter(|c| c.at == r.at)
                    }) {
                        test_calls.entry((from, to)).or_default().push((di, call));
                    } else {
                        test_unconditional.insert((from, to));
                    }
                }
                continue;
            }
            if found.skip.contains(&(di, r.at)) {
                continue;
            }
            let direct_kind = if exec.is_spawned(di, r.at)
                || found.spawn[di].iter().any(|range| range.contains(r.at))
            {
                EdgeKind::Spawn
            } else {
                EdgeKind::Call
            };
            if let Some(&ds_idx) = dyn_by_pos.get(&(di, r.at)) {
                if let Some(def_to) = ctx
                    .resolve(&r.symbol, di, r.at)
                    .filter(|&i| ctx.is_graph(i))
                    && let Some(&ei) = edge_by_kind.get(&(from, def_to, direct_kind))
                {
                    sources[ei].trait_sites.push((ds_idx, true));
                    sources[ei].ref_positions.push(r.at);
                }
                for &imp in &dyn_sites[ds_idx].impls {
                    if let Some(&ei) = edge_by_kind.get(&(from, imp, EdgeKind::Dyn)) {
                        sources[ei].trait_sites.push((ds_idx, false));
                        sources[ei].ref_positions.push(r.at);
                    }
                }
                continue;
            }
            if let Some(to) = ctx
                .resolve(&r.symbol, di, r.at)
                .filter(|&i| ctx.is_graph(i))
                && (to != from || exec.has_syntax(di))
                && let Some(&ei) = edge_by_kind.get(&(from, to, direct_kind))
            {
                sources[ei].has_unconditional = true;
                sources[ei].ref_positions.push(r.at);
                if let Some(call) = syn.and_then(|s| {
                    let k = s.calls.partition_point(|c| c.at < r.at);
                    s.calls.get(k).filter(|c| c.at == r.at)
                }) {
                    sources[ei].direct_calls.push((di, call));
                }
            }
        }
    }

    // Mark any test/test-only -> callee pair with an inferred non-process site or an uncovered
    // direct site as unconditional (conservative).
    let mut test_direct_edges: HashSet<(usize, usize)> = HashSet::new();
    for (from, sites) in out.iter().enumerate() {
        if defs[from].role == Role::Graph {
            continue;
        }
        let mut by_to: HashMap<usize, (bool, bool)> = HashMap::new();
        for s in sites {
            if defs[s.to].role == Role::Test {
                continue;
            }
            let is_proc = s.kind == EdgeKind::Spawn
                && s.inferred
                && s.via.as_deref().is_some_and(|v| v.starts_with("bin:"));
            let entry = by_to.entry(s.to).or_insert((false, false));
            if !s.inferred {
                entry.0 = true;
            } else if !is_proc {
                entry.1 = true;
            }
        }
        for (to, (has_direct, has_other_inferred)) in by_to {
            if has_direct {
                test_direct_edges.insert((from, to));
            }
            if has_other_inferred || (has_direct && !test_calls.contains_key(&(from, to))) {
                test_unconditional.insert((from, to));
            }
        }
    }

    // Any edge that has neither trait sites nor channel sites (e.g. `?` conversion, callback,
    // const-init, HTTP/gRPC) is unconditional.
    for src in &mut sources {
        if src.trait_sites.is_empty() && src.chan_sites.is_empty() {
            src.has_unconditional = true;
        }
    }

    // Outgoing edge indices per graph function def.
    let mut out_edges: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (ei, e) in edges.iter().enumerate() {
        if let (Some(&u), Some(&v)) = (id_to_def.get(e.from.as_str()), id_to_def.get(e.to.as_str()))
        {
            out_edges.entry(u).or_default().push((ei, v));
        }
    }

    // Helper: evaluate direct call-site bindings from `(u, u_ctx)` to `v` over `calls`.
    let eval_direct_calls = |u: usize,
                             v: usize,
                             calls: &[(usize, &Call)],
                             u_ctx: Option<&FnContext>|
     -> Vec<Option<FnContext>> {
        let needs_check = solver.has_type_params_or_dyn(v) || !chan_origins.ctors.is_empty();
        if !needs_check || calls.is_empty() {
            return vec![None];
        }
        let (u_chans, u_chan_owners, u_types) = match u_ctx {
            None => (HashMap::new(), HashMap::new(), HashMap::new()),
            Some(fc) => (
                fc.chans
                    .iter()
                    .map(|(&k, s)| (k, s.clone()))
                    .collect::<HashMap<usize, BTreeSet<u32>>>(),
                fc.chan_owners
                    .iter()
                    .map(|(&k, s)| (k, s.clone()))
                    .collect::<HashMap<usize, BTreeSet<Ty>>>(),
                fc.types
                    .iter()
                    .map(|(&k, s)| (k, s.clone()))
                    .collect::<HashMap<ParamSlot, BTreeSet<Ty>>>(),
            ),
        };
        let mut results: Vec<Option<FnContext>> = Vec::new();
        for &(di, call) in calls {
            let ch = chan_origins.call_origin_bindings(ctx, di, Some(u), call, v, &u_chans);
            let owners = chan_origins.call_chan_owner_bindings(
                ctx,
                solver,
                di,
                Some(u),
                call,
                v,
                &u_types,
                &u_chan_owners,
            );
            let ty = solver.call_type_bindings(di, call.at, Some(u), call, v, &u_types);
            let fc = FnContext {
                chans: ch.into_iter().collect(),
                chan_owners: owners.into_iter().collect(),
                types: ty.into_iter().collect(),
                cli: None,
            };
            let item = (!fc.is_empty()).then_some(fc);
            if !results.contains(&item) {
                results.push(item);
            }
        }
        if results.is_empty() {
            results.push(None);
        }
        results
    };

    // Helper: evaluate call-site context passed from `(u, u_ctx)` along graph edge `ei: u -> v`.
    let eval_call_targets =
        |u: usize, v: usize, ei: usize, u_ctx: Option<&FnContext>| -> Vec<Option<FnContext>> {
            let src = &sources[ei];
            if !src.direct_calls.is_empty() {
                return eval_direct_calls(u, v, &src.direct_calls, u_ctx);
            }
            // Channel send back into a generic struct's `self.rx`-receiving method: preserve the
            // concrete owner struct's type parameters when every allowed send carries concrete
            // owner types.
            if !src.chan_sites.is_empty()
                && !src.has_unconditional
                && let Some(fc) = u_ctx
                && !fc.chan_owners.is_empty()
                && solver.has_type_params_or_dyn(v)
            {
                let u_chans: HashMap<usize, BTreeSet<u32>> =
                    fc.chans.iter().map(|(&k, s)| (k, s.clone())).collect();
                let u_chan_owners: HashMap<usize, BTreeSet<Ty>> = fc
                    .chan_owners
                    .iter()
                    .map(|(&k, s)| (k, s.clone()))
                    .collect();
                let u_types: HashMap<ParamSlot, BTreeSet<Ty>> =
                    fc.types.iter().map(|(&k, s)| (k, s.clone())).collect();
                let mut results: Vec<Option<FnContext>> = Vec::new();
                for &ci in &src.chan_sites {
                    let cs = &chan_sites[ci];
                    let send_recv = ctx.syntax[cs.doc]
                        .as_ref()
                        .and_then(|syn| {
                            let k = syn.calls.partition_point(|c| c.at < cs.at);
                            syn.calls.get(k).filter(|c| c.at == cs.at)
                        })
                        .and_then(|c| c.recv.as_ref());
                    let send_orig = send_recv.map_or(OriginVal::Top, |recv| {
                        chan_origins.eval_expr_with_ctx(ctx, cs.doc, Some(u), recv, &u_chans)
                    });
                    if !send_orig.matches(&cs.recv_origins) {
                        continue;
                    }
                    if !cs.recv_on_self {
                        return vec![None];
                    }
                    let Some(recv) = send_recv else {
                        return vec![None];
                    };
                    let Some(owners) = chan_origins.eval_chan_owners(
                        ctx,
                        solver,
                        cs.doc,
                        Some(u),
                        cs.at,
                        recv,
                        &u_types,
                        &u_chan_owners,
                        0,
                    ) else {
                        return vec![None];
                    };
                    let ty = solver.bind_self_type(v, &owners);
                    if ty.is_empty() {
                        return vec![None];
                    }
                    let target = Some(FnContext {
                        chans: BTreeMap::new(),
                        chan_owners: BTreeMap::new(),
                        types: ty.into_iter().collect(),
                        cli: None,
                    });
                    if !results.contains(&target) {
                        results.push(target);
                    }
                }
                if !results.is_empty() {
                    return results;
                }
            }
            // Default trait method call: forward concrete `Self` receiver type(s) that inherit the
            // default method into `v`'s `self` slot (`DynParam(0)`).
            if !src.trait_sites.is_empty()
                && !src.has_unconditional
                && src.trait_sites.iter().all(|&(_, is_default)| is_default)
            {
                let u_types: HashMap<ParamSlot, BTreeSet<Ty>> = match u_ctx {
                    None => HashMap::new(),
                    Some(fc) => fc.types.iter().map(|(&k, s)| (k, s.clone())).collect(),
                };
                let mut results: Vec<Option<FnContext>> = Vec::new();
                for &(ds_idx, _) in &src.trait_sites {
                    let Some(tys) =
                        solver.default_receiver_types_for_site(&dyn_sites[ds_idx], &u_types)
                    else {
                        return vec![None];
                    };
                    let mut types = BTreeMap::new();
                    types.insert(ParamSlot::DynParam(0), tys);
                    let target = Some(FnContext {
                        chans: BTreeMap::new(),
                        chan_owners: BTreeMap::new(),
                        types,
                        cli: None,
                    });
                    if !results.contains(&target) {
                        results.push(target);
                    }
                }
                if !results.is_empty() {
                    return results;
                }
            }
            vec![None]
        };

    // 2. Discover reachable `(fn_def, FnContext)` pairs via bounded worklist fixed-point.
    let mut fn_contexts: HashMap<usize, Vec<FnContext>> = HashMap::new();
    let mut collapsed: HashSet<usize> = HashSet::new();
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

    let register_ctx = |v: usize,
                        fc: FnContext,
                        fn_contexts: &mut HashMap<usize, Vec<FnContext>>,
                        collapsed: &mut HashSet<usize>,
                        queue: &mut VecDeque<(usize, usize)>|
     -> Option<usize> {
        if collapsed.contains(&v) {
            return None;
        }
        let list = fn_contexts.entry(v).or_default();
        if let Some(pos) = list.iter().position(|x| *x == fc) {
            return Some(pos);
        }
        if list.len() >= CTX_MAX {
            list.clear();
            collapsed.insert(v);
            return None;
        }
        let idx = list.len();
        list.push(fc);
        queue.push_back((v, idx));
        Some(idx)
    };

    // 2a. Seed from unconstrained `(u, None)` across all graph functions.
    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            for fc in eval_call_targets(u, v, ei, None).into_iter().flatten() {
                register_ctx(v, fc, &mut fn_contexts, &mut collapsed, &mut queue);
            }
        }
    }

    // 2b. Seed generic/dyn/channel contexts from Role::Test and Role::TestOnly callers,
    //     propagating through Role::TestOnly helpers so generic test helpers preserve concrete types.
    let mut helper_contexts: HashMap<usize, Vec<FnContext>> = HashMap::new();
    let mut helper_collapsed: HashSet<usize> = HashSet::new();
    let mut helper_queue: VecDeque<(usize, Option<usize>)> = VecDeque::new();
    let mut helper_seeded: HashSet<usize> = HashSet::new();

    let mut test_out_targets: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(from, to) in test_calls.keys() {
        test_out_targets.entry(from).or_default().push(to);
    }
    for targets in test_out_targets.values_mut() {
        targets.sort_unstable();
        targets.dedup();
    }

    for (f, d) in defs.iter().enumerate() {
        if d.role != Role::Graph && test_out_targets.contains_key(&f) && helper_seeded.insert(f) {
            helper_queue.push_back((f, None));
        }
    }

    while let Some((f, hc_idx)) = helper_queue.pop_front() {
        let fc_opt = hc_idx.and_then(|i| helper_contexts.get(&f)?.get(i).cloned());
        if hc_idx.is_some() && fc_opt.is_none() {
            continue;
        }
        let Some(targets) = test_out_targets.get(&f) else {
            continue;
        };
        for &to in targets {
            let Some(calls) = test_calls.get(&(f, to)) else {
                continue;
            };
            let nexts = eval_direct_calls(f, to, calls, fc_opt.as_ref());
            match defs[to].role {
                Role::Graph => {
                    for fc in nexts.into_iter().flatten() {
                        register_ctx(to, fc, &mut fn_contexts, &mut collapsed, &mut queue);
                    }
                }
                Role::TestOnly => {
                    if helper_collapsed.contains(&to) {
                        continue;
                    }
                    for fc in nexts.into_iter().flatten() {
                        let list = helper_contexts.entry(to).or_default();
                        if list.contains(&fc) {
                            continue;
                        }
                        if list.len() >= CTX_MAX {
                            list.clear();
                            helper_collapsed.insert(to);
                            break;
                        }
                        let idx = list.len();
                        list.push(fc);
                        helper_queue.push_back((to, Some(idx)));
                    }
                }
                Role::Test => {}
            }
        }
    }

    // 2c. Seed CLI argv early-return guard contexts on binary `main` functions executed by tests.
    let mut test_cli_ctxs: HashMap<(usize, usize), Option<Vec<CliCtx>>> = HashMap::new();
    let mut cli_fallthrough: HashMap<usize, CliCtx> = HashMap::new();
    if !process_res.test_argvs.is_empty() {
        let mut main_defs: Vec<usize> = process_res
            .test_argvs
            .iter()
            .filter_map(|(&(_, main_def), argvs)| argvs.as_ref().map(|_| main_def))
            .collect();
        main_defs.sort_unstable();
        main_defs.dedup();

        let allowed_for_ranges =
            |main_def: usize, ranges: &[crate::index::Range]| -> Option<CliCtx> {
                let outs = out_edges.get(&main_def)?;
                let mut allowed = BTreeSet::new();
                for &(ei, _) in outs {
                    let positions = &sources[ei].ref_positions;
                    if positions.is_empty()
                        || positions
                            .iter()
                            .any(|pos| ranges.iter().any(|r| r.contains(*pos)))
                    {
                        allowed.insert(ei);
                    }
                }
                (allowed.len() < outs.len()).then_some(CliCtx {
                    allowed_edges: allowed,
                })
            };

        let mut models: HashMap<usize, cli_guard::MainCliModel> = HashMap::new();
        for main_def in main_defs {
            if let Some(model) = cli_guard::MainCliModel::analyze(ctx, main_def) {
                models.insert(main_def, model);
            }
        }

        let mut cli_seeded_mains: HashSet<usize> = HashSet::new();
        let mut sorted_pairs: Vec<(usize, usize)> =
            process_res.test_argvs.keys().copied().collect();
        sorted_pairs.sort_unstable();
        for (test_def, main_def) in sorted_pairs {
            let Some(model) = models.get(&main_def) else {
                continue;
            };
            let Some(Some(argvs)) = process_res.test_argvs.get(&(test_def, main_def)) else {
                test_cli_ctxs.insert((test_def, main_def), None);
                continue;
            };
            let mut per_test: Vec<CliCtx> = Vec::new();
            let mut any_unknown = false;
            for argv in argvs {
                if let Some(ranges) = model.reachable_ranges_for(argv)
                    && let Some(cli_ctx) = allowed_for_ranges(main_def, &ranges)
                {
                    if !per_test.contains(&cli_ctx) {
                        per_test.push(cli_ctx);
                    }
                } else {
                    any_unknown = true;
                    break;
                }
            }
            if any_unknown || per_test.is_empty() {
                test_cli_ctxs.insert((test_def, main_def), None);
            } else {
                for cc in &per_test {
                    let fc = FnContext {
                        cli: Some(cc.clone()),
                        ..FnContext::default()
                    };
                    register_ctx(main_def, fc, &mut fn_contexts, &mut collapsed, &mut queue);
                }
                cli_seeded_mains.insert(main_def);
                test_cli_ctxs.insert((test_def, main_def), Some(per_test));
            }
        }

        // Register a fallthrough context for each CLI-guarded `main` so edges with downstream
        // contexts (`base_targets != [None]`) still emit at least one `from: Some(_)` rule and
        // therefore block early-exit contexts rather than degrading into a wildcard rule.
        for main_def in cli_seeded_mains {
            if let Some(model) = models.get(&main_def)
                && let Some(ranges) = model.fallthrough_ranges()
                && let Some(ft_ctx) = allowed_for_ranges(main_def, &ranges)
            {
                let fc = FnContext {
                    cli: Some(ft_ctx.clone()),
                    ..FnContext::default()
                };
                register_ctx(main_def, fc, &mut fn_contexts, &mut collapsed, &mut queue);
                cli_fallthrough.insert(main_def, ft_ctx);
            }
        }
    }

    // Propagate contexts transitively (terminates because each function has <= CTX_MAX contexts).
    while let Some((u, cidx)) = queue.pop_front() {
        if collapsed.contains(&u) {
            continue;
        }
        let Some(fc) = fn_contexts.get(&u).and_then(|l| l.get(cidx)).cloned() else {
            continue;
        };
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            if let Some(cli) = &fc.cli
                && !cli.allowed_edges.contains(&ei)
            {
                continue;
            }
            for next_fc in eval_call_targets(u, v, ei, Some(&fc)).into_iter().flatten() {
                register_ctx(v, next_fc, &mut fn_contexts, &mut collapsed, &mut queue);
            }
        }
    }

    if fn_contexts.values().all(Vec::is_empty) {
        transitions_timing.wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        return HashMap::new();
    }

    // 3. Evaluate per-context edge permissions and transitions.
    let edge_allowed_in = |u: usize, ei: usize, fc: &FnContext| -> bool {
        if let Some(cli) = &fc.cli
            && !cli.allowed_edges.contains(&ei)
        {
            return false;
        }
        let src = &sources[ei];
        if src.has_unconditional {
            return true;
        }
        let u_chans: HashMap<usize, BTreeSet<u32>> =
            fc.chans.iter().map(|(&k, s)| (k, s.clone())).collect();
        let u_types: HashMap<ParamSlot, BTreeSet<Ty>> =
            fc.types.iter().map(|(&k, s)| (k, s.clone())).collect();

        // Check channel send sites.
        for &ci in &src.chan_sites {
            let cs = &chan_sites[ci];
            let send_orig = ctx.syntax[cs.doc]
                .as_ref()
                .and_then(|syn| {
                    let k = syn.calls.partition_point(|c| c.at < cs.at);
                    syn.calls.get(k).filter(|c| c.at == cs.at)
                })
                .and_then(|c| c.recv.as_ref())
                .map_or(OriginVal::Top, |recv| {
                    chan_origins.eval_expr_with_ctx(ctx, cs.doc, Some(u), recv, &u_chans)
                });
            if send_orig.matches(&cs.recv_origins) {
                return true;
            }
        }

        // Check trait call sites (overrides and default methods).
        let target_def = id_to_def.get(edges[ei].to.as_str()).copied();
        for &(ds_idx, is_default) in &src.trait_sites {
            let ds = &dyn_sites[ds_idx];
            match solver.select_for_site(ds, &u_types) {
                None => return true,
                Some((allowed_impls, needs_default)) => {
                    if is_default {
                        if needs_default {
                            return true;
                        }
                    } else if target_def.is_some_and(|t| allowed_impls.contains(&t)) {
                        return true;
                    }
                }
            }
        }
        false
    };

    // Index transitions by edge and collect incoming links for liveness.
    let mut useful = HashSet::<ContextKey>::new();
    let mut reverse = HashMap::<ContextKey, Vec<ContextKey>>::new();
    let mut ctx_trans = HashMap::new();
    let mut base_trans = vec![Vec::new(); edges.len()];
    let mut transitions = 0;

    let lookup_ctx_idx = |v: usize, target: Option<FnContext>| -> Option<usize> {
        let fc = target?;
        if collapsed.contains(&v) {
            return None;
        }
        fn_contexts
            .get(&v)
            .and_then(|l| l.iter().position(|x| *x == fc))
    };

    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            base_trans[ei] = eval_call_targets(u, v, ei, None)
                .into_iter()
                .map(|t| lookup_ctx_idx(v, t))
                .collect();
        }

        let Some(list) = fn_contexts.get(&u) else {
            continue;
        };
        for (cidx, fc) in list.iter().enumerate() {
            let key = (u, cidx);
            let mut entries = Vec::with_capacity(outs.len());
            for &(ei, v) in outs {
                transitions += 1;
                if !edge_allowed_in(u, ei, fc) {
                    useful.insert(key);
                    entries.push(None);
                    continue;
                }
                let targets: Vec<_> = eval_call_targets(u, v, ei, Some(fc))
                    .into_iter()
                    .map(|t| lookup_ctx_idx(v, t))
                    .collect();
                for &target in targets.iter().flatten() {
                    reverse.entry((v, target)).or_default().push(key);
                }
                entries.push(Some(targets));
            }
            ctx_trans.insert(key, entries);
        }
    }
    *transitions_timing = PhaseTiming::new(
        "context.transitions",
        start,
        &[("transitions", transitions + edges.len())],
    );

    // 4. Backward liveness: propagate from direct edge guards to their predecessors.
    let start = Instant::now();
    let mut queue: VecDeque<_> = useful.iter().copied().collect();
    let mut queue_pops = 0;
    while let Some(key) = queue.pop_front() {
        queue_pops += 1;
        for &pred in reverse.get(&key).into_iter().flatten() {
            if useful.insert(pred) {
                queue.push_back(pred);
            }
        }
    }

    // Keep CLI fallthrough context alive when a CLI-guarded `main` has another useful context and
    // an outgoing edge with a useful downstream target (`base_targets != [None]`) so the emitted
    // `Edge.ctx` retains `from: Some(_)` and blocks early-exit contexts.
    for (&main_def, ft_ctx) in &cli_fallthrough {
        let Some(ft_cidx) = lookup_ctx_idx(
            main_def,
            Some(FnContext {
                cli: Some(ft_ctx.clone()),
                ..FnContext::default()
            }),
        ) else {
            continue;
        };
        if useful.contains(&(main_def, ft_cidx)) {
            continue;
        }
        let has_other_useful = fn_contexts
            .get(&main_def)
            .is_some_and(|l| (0..l.len()).any(|c| c != ft_cidx && useful.contains(&(main_def, c))));
        if !has_other_useful {
            continue;
        }
        let needs_ft = out_edges.get(&main_def).is_some_and(|outs| {
            outs.iter().any(|&(ei, v)| {
                ft_ctx.allowed_edges.contains(&ei)
                    && base_trans[ei]
                        .iter()
                        .flatten()
                        .any(|&tv| useful.contains(&(v, tv)))
            })
        });
        if needs_ft {
            useful.insert((main_def, ft_cidx));
        }
    }

    *prune_timing = PhaseTiming::new(
        "context.prune",
        start,
        &[("contextSweeps", 0), ("queuePops", queue_pops)],
    );
    if useful.is_empty() {
        return HashMap::new();
    }

    // Assign compact deterministic context labels `"c0"`, `"c1"`, … per function for surviving
    // useful contexts.
    let mut label_of: HashMap<(usize, usize), String> = HashMap::new();
    let mut useful_by_fn: HashMap<usize, Vec<(usize, String)>> = HashMap::new();
    for &u in graph {
        let Some(list) = fn_contexts.get(&u) else {
            continue;
        };
        let mut next_no = 0usize;
        let mut kept = Vec::new();
        for cidx in 0..list.len() {
            if useful.contains(&(u, cidx)) {
                let lbl = format!("c{next_no}");
                next_no += 1;
                label_of.insert((u, cidx), lbl.clone());
                kept.push((cidx, lbl));
            }
        }
        if !kept.is_empty() {
            useful_by_fn.insert(u, kept);
        }
    }

    // Helper: deduplicated target labels for a transition list, mapping pruned contexts to `None`.
    let resolve_targets = |v: usize, raw: &[Option<usize>]| -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        for t in raw {
            let lbl = t.and_then(|tv| label_of.get(&(v, tv)).cloned());
            if !out.contains(&lbl) {
                out.push(lbl);
            }
        }
        // If unconstrained `None` is reachable alongside specialized contexts on the same edge,
        // `None` subsumes specialized contexts.
        if out.iter().any(Option::is_none) {
            return vec![None];
        }
        out.sort();
        out
    };

    // 5. Emit minimal `Edge.ctx` rules on each edge that introduces, forwards, or guards a useful
    //    context.
    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        let u_useful = useful_by_fn.get(&u);
        for (slot, &(ei, v)) in outs.iter().enumerate() {
            let v_useful = useful_by_fn.contains_key(&v);
            if u_useful.is_none() && !v_useful {
                continue;
            }
            let base_targets = resolve_targets(v, &base_trans[ei]);

            let Some(u_ctxs) = u_useful else {
                // `u` has no useful contexts of its own; only emit if `u -> v` enters a useful
                // context of `v`.
                if base_targets == [None] {
                    continue;
                }
                edges[ei].ctx = Some(
                    base_targets
                        .into_iter()
                        .map(|to| EdgeContext { from: None, to })
                        .collect(),
                );
                continue;
            };

            // `u` has useful contexts: compute targets per context of `u`.
            let mut per_ctx: Vec<(&str, Vec<Option<String>>)> = Vec::new();
            for (cidx, lbl) in u_ctxs {
                let targets = ctx_trans
                    .get(&(u, *cidx))
                    .and_then(|l| l[slot].as_ref())
                    .map(|raw| resolve_targets(v, raw))
                    .unwrap_or_default(); // empty = blocked in this context
                per_ctx.push((lbl.as_str(), targets));
            }

            let all_unconstrained =
                base_targets == [None] && per_ctx.iter().all(|(_, ts)| ts.as_slice() == [None]);
            if all_unconstrained {
                continue;
            }

            // If every context of `u` (and base `None`) enters the exact same non-empty target
            // set on `v`, emit compact wildcard rules `{ from: None, to }`.
            if !base_targets.is_empty() && per_ctx.iter().all(|(_, ts)| *ts == base_targets) {
                edges[ei].ctx = Some(
                    base_targets
                        .into_iter()
                        .map(|to| EdgeContext { from: None, to })
                        .collect(),
                );
                continue;
            }

            let mut rules: Vec<EdgeContext> = Vec::new();
            // Emit base (`from: None`) rules only when `base_targets` introduces specialized
            // target contexts on `v` (when `base_targets == [None]`, `step_ctx(None)` already
            // defaults to `[None]` whenever all rules have `from: Some(_)`).
            if base_targets != [None] {
                for to in base_targets {
                    rules.push(EdgeContext { from: None, to });
                }
            }
            for (lbl, targets) in per_ctx {
                for to in targets {
                    rules.push(EdgeContext {
                        from: Some(lbl.to_string()),
                        to,
                    });
                }
            }
            edges[ei].ctx = Some(rules);
        }
    }

    // 6. Compute per-test entry contexts for every Role::Test reaching a graph function with
    //    surviving useful contexts. Any unconstrained path to an entry falls back to base `None`.
    let start = Instant::now();
    let mut entry_states = 0;
    let mut test_entry_ctxs: HashMap<(usize, usize), Vec<String>> = HashMap::new();
    for (t, d) in defs.iter().enumerate() {
        if d.role != Role::Test {
            continue;
        }
        // `(entry_def) -> Option<BTreeSet<String>>` where `None` means unconstrained base state.
        let mut entry_map: HashMap<usize, Option<BTreeSet<String>>> = HashMap::new();
        let mut add_entry = |entry: usize, lbl: Option<String>| {
            let slot = entry_map
                .entry(entry)
                .or_insert_with(|| Some(BTreeSet::new()));
            match (slot, lbl) {
                (s, None) => *s = None,
                (Some(set), Some(l)) => {
                    set.insert(l);
                }
                (None, _) => {}
            }
        };

        let mut visited: HashSet<(usize, Option<FnContext>)> = HashSet::new();
        let mut stack: Vec<(usize, Option<FnContext>)> = vec![(t, None)];
        visited.insert((t, None));

        while let Some((f, fc_opt)) = stack.pop() {
            entry_states += 1;
            for &to in &test_targets[f] {
                match defs[to].role {
                    Role::Test => {}
                    Role::TestOnly => {
                        if test_unconditional.contains(&(f, to)) {
                            if visited.insert((to, None)) {
                                stack.push((to, None));
                            }
                        } else if let Some(calls) = test_calls.get(&(f, to)) {
                            for next_fc in eval_direct_calls(f, to, calls, fc_opt.as_ref()) {
                                let bounded = next_fc.filter(|_| !helper_collapsed.contains(&to));
                                if visited.insert((to, bounded.clone())) {
                                    stack.push((to, bounded));
                                }
                            }
                        } else if visited.insert((to, None)) {
                            stack.push((to, None));
                        }
                    }
                    Role::Graph => {
                        if !useful_by_fn.contains_key(&to) {
                            continue;
                        }
                        let is_proc = process_res.exec_sites.contains(&(f, to));
                        if is_proc {
                            match test_cli_ctxs.get(&(t, to)) {
                                Some(Some(cli_list)) if !cli_list.is_empty() => {
                                    for cc in cli_list {
                                        let lbl = lookup_ctx_idx(
                                            to,
                                            Some(FnContext {
                                                cli: Some(cc.clone()),
                                                ..FnContext::default()
                                            }),
                                        )
                                        .and_then(|cidx| label_of.get(&(to, cidx)).cloned());
                                        add_entry(to, lbl);
                                    }
                                }
                                _ => add_entry(to, None),
                            }
                            if !test_direct_edges.contains(&(f, to))
                                && !test_unconditional.contains(&(f, to))
                            {
                                continue;
                            }
                        }
                        if test_unconditional.contains(&(f, to)) {
                            add_entry(to, None);
                        } else if let Some(calls) = test_calls.get(&(f, to)) {
                            for target_fc in eval_direct_calls(f, to, calls, fc_opt.as_ref()) {
                                let lbl = lookup_ctx_idx(to, target_fc)
                                    .and_then(|cidx| label_of.get(&(to, cidx)).cloned());
                                add_entry(to, lbl);
                            }
                        } else {
                            add_entry(to, None);
                        }
                    }
                }
            }
        }

        for (entry, maybe_set) in entry_map {
            if let Some(set) = maybe_set
                && !set.is_empty()
            {
                test_entry_ctxs.insert((t, entry), set.into_iter().collect());
            }
        }
    }

    *test_timing = PhaseTiming::new(
        "context.test_entries",
        start,
        &[("entryStates", entry_states)],
    );
    test_entry_ctxs
}
