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
                        BindPat::Destructure(parts) => {
                            for (part, pat) in parts {
                                if let (BindProjection::Tuple(idx), BindPat::Single(pos)) =
                                    (part, pat)
                                {
                                    let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                                    if let Some((_, sym, _)) =
                                        d.local_occ.get(i).filter(|(q, _, _)| q == pos)
                                    {
                                        inits
                                            .entry(&**sym)
                                            .or_default()
                                            .push((lb.init.clone(), Some(*idx)));
                                    }
                                }
                            }
                        }
                        BindPat::Tuple(_) => {}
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
        match sh.without_try() {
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
        match sh.without_try() {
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
            Shape::Named(_)
            | Shape::Closure(_)
            | Shape::Try(_)
            | Shape::Alternatives(_)
            | Shape::Other => unknown(),
        }
    }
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

/// Drops edges from a binary main into packages it does not link, then (phase 1) indexes every
/// graph edge's underlying call/trait/channel sites and the direct calls of test/test-only
/// callers for test context seeding.
fn prepare_and_index_edges<'a>(
    input: &ContextInput<'a>,
    edges: &mut Vec<Edge>,
) -> (IndexedEdges<'a>, Option<BinaryClosures<'a>>) {
    let ContextInput {
        ctx,
        graph,
        skip_doc,
        out,
        exec,
        found,
        dyn_sites,
        ..
    } = *input;
    let (defs, ids) = (ctx.defs, ctx.ids);
    let id_to_def: HashMap<&str, usize> = graph.iter().map(|&i| (ids[i].as_str(), i)).collect();
    let has_dyn = edges.iter().any(|e| e.kind == EdgeKind::Dyn);
    let closures = ctx.ws.binary_closures();
    let main_cids: BTreeMap<usize, Option<u16>> = graph
        .iter()
        .copied()
        .filter_map(|u| {
            let d = &defs[u];
            if !d.symbol.ends_with(" main().") {
                return None;
            }
            let key = (
                d.sym.package.as_str(),
                ctx.ix.documents[d.doc].path.as_str(),
            );
            if let Some(c) = &closures {
                return Some((u, Some(*c.bin_src.get(&key)?)));
            }
            if !has_dyn {
                return None;
            }
            let pkg = ctx.ws.packages.iter().find(|p| p.name == key.0)?;
            pkg.targets
                .iter()
                .any(|t| t.src_path == key.1 && t.kind.iter().any(|k| k == "bin"))
                .then_some((u, None))
        })
        .collect();
    if let Some(c) = &closures {
        edges.retain(|edge| {
            let cid = id_to_def
                .get(edge.from.as_str())
                .and_then(|u| main_cids.get(u));
            match (cid, id_to_def.get(edge.to.as_str())) {
                (Some(Some(cid)), Some(&v)) => {
                    is_process_boundary(edge)
                        || c.linked[usize::from(*cid)].contains(defs[v].sym.package.as_str())
                }
                _ => true,
            }
        });
    }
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

    // 1. Index every graph edge's underlying call/trait/channel sites,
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
                }
                for &imp in &dyn_sites[ds_idx].impls {
                    if let Some(&ei) = edge_by_kind.get(&(from, imp, EdgeKind::Dyn)) {
                        sources[ei].trait_sites.push((ds_idx, false));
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
    let ix = IndexedEdges {
        id_to_def,
        has_dyn,
        main_cids,
        edge_by_kind,
        sources,
        test_calls,
        test_unconditional,
        out_edges,
    };
    (ix, closures)
}

/// Discovers the part of the graph that needs binary provenance before creating contexts.
/// A program is a binary main's linked package set (when Cargo metadata tells them apart)
/// and the `dyn` impls whose concrete type that main never makes.
fn build_binary_provenance<'a>(
    input: &ContextInput<'a>,
    edges: &[Edge],
    ix: &IndexedEdges<'a>,
    closures: Option<BinaryClosures<'a>>,
) -> Option<BinaryProvenance<'a>> {
    let ctx = input.ctx;
    let defs = ctx.defs;
    let IndexedEdges {
        id_to_def,
        has_dyn,
        main_cids,
        edge_by_kind,
        out_edges,
        ..
    } = ix;
    (!main_cids.is_empty())
        .then(|| {
            let linked = closures.map(|c| c.linked).unwrap_or_default();
            let mut unmade = if *has_dyn {
                unmade_impls(
                    ctx,
                    defs,
                    edges,
                    id_to_def,
                    out_edges,
                    |main, pkg| {
                        main_cids[&main].is_none_or(|cid| linked[usize::from(cid)].contains(pkg))
                    },
                    main_cids.keys().copied(),
                )
            } else {
                HashMap::new()
            };
            let of_main: Vec<_> = main_cids
                .iter()
                .map(|(&u, &cid)| (u, (cid, unmade.remove(&u).unwrap_or_default())))
                .collect();
            let mut programs: Vec<_> = of_main.iter().map(|(_, p)| p.clone()).collect();
            programs.sort();
            programs.dedup();
            let mut mains = HashMap::new();
            for (u, program) in &of_main {
                let pid = programs.binary_search(program).ok()?;
                mains.insert(*u, u16::try_from(pid).ok()?);
            }
            let mut reaches: HashSet<_> = edge_by_kind
                .iter()
                .filter(|&(&(u, v, kind), &ei)| {
                    let src = defs[u].sym.package.as_str();
                    let dst = defs[v].sym.package.as_str();
                    (!is_process_boundary(&edges[ei])
                        && src != dst
                        && linked
                            .iter()
                            .any(|set| set.contains(src) && !set.contains(dst)))
                        || (kind == EdgeKind::Dyn
                            && (linked.iter().any(|set| !set.contains(dst))
                                || programs.iter().any(|(_, unmade)| unmade.contains(&v))))
                })
                .map(|(&(u, _, _), _)| u)
                .collect();
            if reaches.is_empty() {
                return None;
            }
            let mut incoming: HashMap<usize, Vec<usize>> = HashMap::new();
            for &(u, v, _) in edge_by_kind.keys() {
                incoming.entry(v).or_default().push(u);
            }
            let mut stack: Vec<_> = reaches.iter().copied().collect();
            while let Some(v) = stack.pop() {
                for &u in incoming.get(&v).into_iter().flatten() {
                    if reaches.insert(u) {
                        stack.push(u);
                    }
                }
            }
            Some((programs, linked, reaches, mains))
        })
        .flatten()
}

impl ContextEval<'_> {
    /// Evaluates direct call-site bindings from `(u, u_ctx)` to `v` over `calls`.
    fn eval_direct_calls(
        &self,
        u: usize,
        v: usize,
        calls: &[(usize, &Call)],
        u_ctx: Option<&FnContext>,
    ) -> Vec<Option<FnContext>> {
        let ContextInput {
            ctx,
            solver,
            chan_origins,
            ..
        } = *self.input;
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
                closure: None,
                chans: ch.into_iter().collect(),
                chan_owners: owners.into_iter().collect(),
                types: ty.into_iter().collect(),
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
    }

    /// Evaluates the call-site context passed from `(u, u_ctx)` along graph edge `ei: u -> v`.
    fn eval_bindings(
        &self,
        u: usize,
        v: usize,
        ei: usize,
        u_ctx: Option<&FnContext>,
    ) -> Vec<Option<FnContext>> {
        let ContextInput {
            ctx,
            solver,
            chan_origins,
            found,
            dyn_sites,
            ..
        } = *self.input;
        let chan_sites = &found.chan_sites;
        let src = &self.ix.sources[ei];
        if !src.direct_calls.is_empty() {
            return self.eval_direct_calls(u, v, &src.direct_calls, u_ctx);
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
                    closure: None,
                    chans: BTreeMap::new(),
                    chan_owners: BTreeMap::new(),
                    types: ty.into_iter().collect(),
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
                    closure: None,
                    chans: BTreeMap::new(),
                    chan_owners: BTreeMap::new(),
                    types,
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
    }

    /// Contexts `v` is entered in along graph edge `ei: u -> v` from `fc`, carrying the binary
    /// program `v` runs in; empty when `v` lies outside `fc`'s program.
    fn eval_call_targets(
        &self,
        edges: &[Edge],
        u: usize,
        v: usize,
        ei: usize,
        fc: Option<&FnContext>,
    ) -> Vec<Option<FnContext>> {
        let defs = self.input.ctx.defs;
        let mut closure = None;
        let current = fc.and_then(|c| c.closure);
        if let Some((programs, linked, reaches, mains)) = &self.binary
            && let Some(pid) = current.or_else(|| mains.get(&u).copied())
        {
            let edge = &edges[ei];
            if !is_process_boundary(edge) {
                let (cid, unmade) = &programs[usize::from(pid)];
                let in_program = cid.is_none_or(|cid| {
                    linked[usize::from(cid)].contains(defs[v].sym.package.as_str())
                }) && !(edge.kind == EdgeKind::Dyn && unmade.contains(&v));
                if current.is_some() && !in_program {
                    return Vec::new();
                }
                closure = (in_program && reaches.contains(&v)).then_some(pid);
            }
        }
        let mut targets = self.eval_bindings(u, v, ei, fc);
        if closure.is_some() {
            for t in &mut targets {
                t.get_or_insert_with(FnContext::default).closure = closure;
            }
        }
        targets
    }

    /// Whether graph edge `ei` out of `u` can be taken in context `fc`.
    fn edge_allowed_in(&self, edges: &[Edge], u: usize, ei: usize, fc: &FnContext) -> bool {
        let ContextInput {
            ctx,
            solver,
            chan_origins,
            found,
            dyn_sites,
            ..
        } = *self.input;
        let chan_sites = &found.chan_sites;
        let id_to_def = &self.ix.id_to_def;
        let src = &self.ix.sources[ei];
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
    }
}

impl DiscoverResult {
    /// Index of `target` among `v`'s discovered contexts (a collapsed group's single context).
    fn lookup_ctx_idx(&self, v: usize, target: Option<FnContext>) -> Option<usize> {
        let Self {
            fn_contexts,
            collapsed,
            ..
        } = self;
        let mut fc = target?;
        if collapsed.contains(&(v, fc.closure)) {
            fc = FnContext {
                closure: Some(fc.closure?),
                ..Default::default()
            };
        }
        fn_contexts
            .get(&v)
            .and_then(|l| l.iter().position(|x| *x == fc))
    }
}

/// Phase 2: discovers reachable `(fn_def, FnContext)` pairs via bounded worklist fixed-point.
fn discover_contexts(eval: &ContextEval<'_>, edges: &[Edge]) -> DiscoverResult {
    let ContextInput { ctx, graph, .. } = *eval.input;
    let defs = ctx.defs;
    let IndexedEdges {
        test_calls,
        out_edges,
        ..
    } = eval.ix;
    let mut groups = BTreeMap::new();
    let mut collapsed = HashSet::new();
    let mut queue = VecDeque::new();

    let register_ctx = |v: usize,
                        mut fc: FnContext,
                        groups: &mut BTreeMap<Group, Vec<FnContext>>,
                        collapsed: &mut HashSet<Group>,
                        queue: &mut VecDeque<(Group, usize)>| {
        let group = (v, fc.closure);
        if collapsed.contains(&group) {
            return;
        }
        let list = groups.entry(group).or_default();
        if list.contains(&fc) {
            return;
        }
        if list.len() >= CTX_MAX {
            list.clear();
            collapsed.insert(group);
            fc = FnContext {
                closure: fc.closure,
                ..Default::default()
            };
            if fc.is_empty() {
                return;
            }
        }
        let idx = list.len();
        list.push(fc);
        queue.push_back((group, idx));
    };

    // 2a. Seed from unconstrained `(u, None)` across all graph functions.
    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            for fc in eval
                .eval_call_targets(edges, u, v, ei, None)
                .into_iter()
                .flatten()
            {
                register_ctx(v, fc, &mut groups, &mut collapsed, &mut queue);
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
            let nexts = eval.eval_direct_calls(f, to, calls, fc_opt.as_ref());
            match defs[to].role {
                Role::Graph => {
                    for fc in nexts.into_iter().flatten() {
                        register_ctx(to, fc, &mut groups, &mut collapsed, &mut queue);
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

    while let Some((group @ (u, _), cidx)) = queue.pop_front() {
        let Some(fc) = groups.get(&group).and_then(|l| l.get(cidx)).cloned() else {
            continue;
        };
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            for next_fc in eval
                .eval_call_targets(edges, u, v, ei, Some(&fc))
                .into_iter()
                .flatten()
            {
                register_ctx(v, next_fc, &mut groups, &mut collapsed, &mut queue);
            }
        }
    }

    let mut fn_contexts: HashMap<usize, Vec<FnContext>> = HashMap::new();
    for ((u, _), contexts) in groups {
        fn_contexts.entry(u).or_default().extend(contexts);
    }
    DiscoverResult {
        fn_contexts,
        collapsed,
        helper_collapsed,
    }
}

/// Phases 3–4: evaluates per-context edge permissions and transitions, keeps the contexts that
/// reach a direct edge guard, and labels them. `None` when no context survives.
fn collect_and_prune_transitions(
    eval: &ContextEval<'_>,
    discovered: &DiscoverResult,
    edges: &[Edge],
    start: Instant,
    transitions_timing: &mut PhaseTiming,
    prune_timing: &mut PhaseTiming,
) -> Option<PrunedTransitions> {
    let graph = eval.input.graph;
    let out_edges = &eval.ix.out_edges;
    let fn_contexts = &discovered.fn_contexts;
    // 3. Evaluate per-context edge permissions and transitions.
    // Index transitions by edge and collect incoming links for liveness.
    let mut useful = HashSet::<ContextKey>::new();
    let mut reverse = HashMap::<ContextKey, Vec<ContextKey>>::new();
    let mut ctx_trans = HashMap::new();
    let mut base_trans = vec![Vec::new(); edges.len()];
    let mut transitions = 0;

    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            base_trans[ei] = eval
                .eval_call_targets(edges, u, v, ei, None)
                .into_iter()
                .map(|t| discovered.lookup_ctx_idx(v, t))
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
                if !eval.edge_allowed_in(edges, u, ei, fc) {
                    useful.insert(key);
                    entries.push(None);
                    continue;
                }
                let targets: Vec<_> = eval
                    .eval_call_targets(edges, u, v, ei, Some(fc))
                    .into_iter()
                    .map(|t| discovered.lookup_ctx_idx(v, t))
                    .collect();
                if targets.is_empty() {
                    useful.insert(key);
                }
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

    *prune_timing = PhaseTiming::new(
        "context.prune",
        start,
        &[("contextSweeps", 0), ("queuePops", queue_pops)],
    );
    if useful.is_empty() {
        return None;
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
    Some(PrunedTransitions {
        label_of,
        useful_by_fn,
        base_trans,
        ctx_trans,
    })
}

/// Phase 5: emits minimal `Edge.ctx` rules on each edge that introduces, forwards, or guards a
/// useful context.
fn emit_edge_ctx_rules(
    input: &ContextInput<'_>,
    out_edges: &HashMap<usize, Vec<(usize, usize)>>,
    pruned: &PrunedTransitions,
    edges: &mut [Edge],
) {
    let graph = input.graph;
    let PrunedTransitions {
        label_of,
        useful_by_fn,
        base_trans,
        ctx_trans,
    } = pruned;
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
}

/// Phase 6: computes per-test entry contexts for every Role::Test reaching a graph function with
/// surviving useful contexts. Any unconstrained path to an entry falls back to base `None`.
fn compute_test_entry_contexts(
    eval: &ContextEval<'_>,
    discovered: &DiscoverResult,
    pruned: &PrunedTransitions,
    test_timing: &mut PhaseTiming,
) -> HashMap<(usize, usize), Vec<String>> {
    let ContextInput {
        ctx,
        process_res,
        test_targets,
        ..
    } = *eval.input;
    let defs = ctx.defs;
    let IndexedEdges {
        test_calls,
        test_unconditional,
        ..
    } = eval.ix;
    let helper_collapsed = &discovered.helper_collapsed;
    let PrunedTransitions {
        label_of,
        useful_by_fn,
        ..
    } = pruned;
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
                            for next_fc in eval.eval_direct_calls(f, to, calls, fc_opt.as_ref()) {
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
                        if process_res.exec_sites.contains(&(f, to))
                            || test_unconditional.contains(&(f, to))
                        {
                            add_entry(to, None);
                        } else if let Some(calls) = test_calls.get(&(f, to)) {
                            for target_fc in eval.eval_direct_calls(f, to, calls, fc_opt.as_ref()) {
                                let lbl = discovered
                                    .lookup_ctx_idx(to, target_fc)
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

/// A net edge or a spawn of another binary leaves the current program.
fn is_process_boundary(edge: &Edge) -> bool {
    edge.kind == EdgeKind::Net
        || (edge.kind == EdgeKind::Spawn
            && edge.via.as_deref().is_some_and(|s| s.starts_with("bin:")))
}

/// The names of the types a symbol's descriptors pass through (`… a/A#new().` → `A`).
fn named_types(symbol: &str) -> impl Iterator<Item = &str> {
    symbol.match_indices('#').filter_map(move |(i, _)| {
        let start = symbol[..i]
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(0, |j| j + 1);
        (start < i).then(|| &symbol[start..i])
    })
}

/// E4: per binary main, the `dyn` impl methods whose concrete type that main never makes. A
/// type is made by the functions that name it (or name a struct/enum that contains it in a
/// field/variant); a main makes it when it reaches one of them without dispatching to the type
/// itself, or when a `const`/`static` in a package linked into that main names it. A type no
/// function or reachable container ever names (macro, serde or external construction) is never
/// excluded.
fn unmade_impls<'a>(
    ctx: &'a Ctx<'a>,
    defs: &'a [Def],
    edges: &[Edge],
    id_to_def: &HashMap<&str, usize>,
    out_edges: &HashMap<usize, Vec<(usize, usize)>>,
    pkg_in_program: impl Fn(usize, &str) -> bool,
    mains: impl Iterator<Item = usize>,
) -> HashMap<usize, BTreeSet<usize>> {
    let mut impl_ty: HashMap<usize, &'a str> = HashMap::new();
    for e in edges.iter().filter(|e| e.kind == EdgeKind::Dyn) {
        if let Some(&v) = id_to_def.get(e.to.as_str())
            && let Some((ty, _)) = defs[v].sym.impl_of()
            && let Some(name) = ty
                .split('<')
                .next()
                .and_then(|head| {
                    head.rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .next()
                })
                .filter(|name| !name.is_empty())
        {
            impl_ty.insert(v, name);
        }
    }
    let wanted: HashSet<&str> = impl_ty.values().copied().collect();

    // Build `contains[outer] -> [inner]` from field/variant/type definitions so making an outer
    // wrapper (e.g. `#[derive(Default)] struct Holder { inner: Inner }`) transitively marks
    // `Inner` as made for the binary that constructs `Holder`, without leaking `Inner` into other
    // binaries that never touch `Holder`.
    let mut rev_contains: HashMap<&str, Vec<&str>> = HashMap::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let type_defs: Vec<_> = d
            .defs
            .iter()
            .filter(|def| {
                matches!(
                    ctx.ix.kind(&def.symbol),
                    Kind::Type | Kind::Field | Kind::Variant
                )
            })
            .collect();
        if type_defs.is_empty() {
            continue;
        }
        for r in &d.refs {
            if ctx.enclosing(di, r.at).is_some()
                || ctx.const_inits[di].iter().any(|init| init.contains(r.at))
            {
                continue;
            }
            for def in &type_defs {
                if !def.range.contains(r.at) {
                    continue;
                }
                for outer in named_types(&def.symbol) {
                    for inner in named_types(&r.symbol) {
                        if inner != outer {
                            rev_contains.entry(inner).or_default().push(outer);
                        }
                    }
                }
            }
        }
    }
    let mut tracked: HashSet<&str> = wanted.clone();
    let mut contains: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut q: Vec<&str> = wanted.iter().copied().collect();
    while let Some(inner) = q.pop() {
        for &outer in rev_contains.get(inner).into_iter().flatten() {
            contains.entry(outer).or_default().push(inner);
            if tracked.insert(outer) {
                q.push(outer);
            }
        }
    }
    for list in contains.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    let mut makers: HashMap<usize, Vec<&str>> = HashMap::new();
    let mut static_makers: Vec<(String, &str)> = Vec::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let doc_pkg = || {
            d.defs
                .first()
                .and_then(|def| Symbol::parse(&def.symbol))
                .map(|s| s.package)
        };
        let mut pkg_cache: Option<Option<String>> = None;
        for r in &d.refs {
            for name in named_types(&r.symbol).filter_map(|n| tracked.get(n).copied()) {
                let in_init = ctx.const_inits[di].iter().any(|init| init.contains(r.at));
                match ctx.enclosing(di, r.at) {
                    Some(f) if !in_init => makers.entry(f).or_default().push(name),
                    _ if in_init => {
                        let pkg = pkg_cache.get_or_insert_with(doc_pkg).clone();
                        static_makers.push((pkg.unwrap_or_default(), name));
                    }
                    _ => {}
                }
            }
        }
    }
    // Keep any `wanted` type that has no maker anywhere in the workspace (neither directly nor via
    // a containing type or static/const initializer) unconstrained.
    let mut any_made: HashSet<&str> = makers
        .values()
        .flatten()
        .copied()
        .chain(static_makers.iter().map(|(_, n)| *n))
        .collect();
    let mut grow: Vec<&str> = any_made.iter().copied().collect();
    while let Some(t) = grow.pop() {
        for &inner in contains.get(t).into_iter().flatten() {
            if any_made.insert(inner) {
                grow.push(inner);
            }
        }
    }
    impl_ty.retain(|_, name| any_made.contains(name));

    fn mark_made<'a>(
        start: &'a str,
        contains: &HashMap<&'a str, Vec<&'a str>>,
        made: &mut HashSet<&'a str>,
        waiting: &mut HashMap<&'a str, Vec<usize>>,
        seen: &mut HashSet<usize>,
        stack: &mut Vec<usize>,
    ) {
        let mut pending = vec![start];
        while let Some(name) = pending.pop() {
            if !made.insert(name) {
                continue;
            }
            let ready = waiting.remove(name).into_iter().flatten();
            stack.extend(ready.filter(|&v| seen.insert(v)));
            for &inner in contains.get(name).into_iter().flatten() {
                if !made.contains(inner) {
                    pending.push(inner);
                }
            }
        }
    }

    let mut out = HashMap::new();
    for main in mains {
        let mut made: HashSet<&'a str> = HashSet::new();
        let mut waiting: HashMap<&'a str, Vec<usize>> = HashMap::new();
        let mut seen = HashSet::from([main]);
        let mut stack = vec![main];
        for (pkg, name) in &static_makers {
            if pkg.is_empty() || pkg_in_program(main, pkg) {
                mark_made(
                    name,
                    &contains,
                    &mut made,
                    &mut waiting,
                    &mut seen,
                    &mut stack,
                );
            }
        }
        while let Some(u) = stack.pop() {
            for &name in makers.get(&u).into_iter().flatten() {
                mark_made(
                    name,
                    &contains,
                    &mut made,
                    &mut waiting,
                    &mut seen,
                    &mut stack,
                );
            }
            for &(ei, v) in out_edges.get(&u).into_iter().flatten() {
                let e = &edges[ei];
                if is_process_boundary(e) || !pkg_in_program(main, defs[v].sym.package.as_str()) {
                    continue;
                }
                match impl_ty.get(&v) {
                    Some(&name) if e.kind == EdgeKind::Dyn && !made.contains(name) => {
                        waiting.entry(name).or_default().push(v);
                    }
                    _ => {
                        if seen.insert(v) {
                            stack.push(v);
                        }
                    }
                }
            }
        }
        let unmade = impl_ty
            .iter()
            .filter(|(_, name)| !made.contains(*name))
            .map(|(&v, _)| v)
            .collect();
        out.insert(main, unmade);
    }
    out
}

// Cargo test executables supply bin: edges. Inject the same edge kind between product mains.
#[test]
fn binary_spawn_resets_program_before_entering_the_child_main() {
    use crate::index::{Document, Index, Range};
    use crate::workspace::{Package, Target, Workspace};
    let mut ix = Index::default();
    let mut defs = Vec::new();
    let mut ws = Workspace {
        packages: Vec::new(),
    };
    let mut texts = Vec::new();
    for (pkg, name, kind, deps) in [
        ("small", "main", "bin", vec!["shared"]),
        ("full", "main", "bin", vec!["shared", "lock"]),
        ("shared", "visit", "lib", vec![]),
        ("lock", "custom", "lib", vec![]),
    ] {
        let path = format!("{pkg}/src/{kind}.rs");
        ws.packages.push(Package {
            name: pkg.into(),
            dir: pkg.into(),
            targets: vec![Target {
                name: pkg.into(),
                kind: vec![kind.into()],
                src_path: path.clone(),
                ..Default::default()
            }],
            deps: Some(deps.into_iter().map(String::from).collect()),
            ..Default::default()
        });
        let symbol = format!("rust-analyzer cargo {pkg} 0.1.0 {name}().");
        let text = format!("fn {name}() {{}}");
        let range = Range {
            start: Pos { line: 0, col: 0 },
            end: Pos {
                line: 0,
                col: text.len() as u32,
            },
        };
        defs.push(Def {
            sym: Symbol::parse(&symbol).unwrap(),
            symbol: symbol.into(),
            doc: ix.documents.len(),
            at: Pos { line: 0, col: 3 },
            range,
            item: crate::source::Item {
                line: 1,
                code: text.clone(),
                attrs: String::new(),
            },
            role: Role::Graph,
            integration: false,
            cfg: crate::cfg::CfgExpr::True,
        });
        ix.documents.push(Document {
            path,
            defs: vec![],
            refs: vec![],
            locals: vec![],
            local_occ: vec![],
            local_info: Default::default(),
        });
        texts.push(Some(text));
    }
    let ids: Vec<_> = defs.iter().map(|d| d.sym.path()).collect();
    let by_symbol = crate::index_by_symbol(defs.iter().map(|d| &*d.symbol));
    let ctx = Ctx::new(
        &ix,
        &ws,
        &defs,
        &ids,
        &by_symbol,
        crate::parse_sources(&texts),
        &texts,
    );
    let members = ws.packages.iter().map(|p| p.name.as_str()).collect();
    let skip = [false; 4];
    let input = crate::SiteInputs {
        ctx: &ctx,
        skip_doc: &skip,
        members: &members,
        resolved: None,
        target_cfg: None,
        commands: &[],
    };
    let origins = ChanOrigins::analyze(&ctx, &skip);
    let found = adapters::find(&ctx, &origins);
    let exec = crate::callable::ExecEvidence::analyze(
        &ctx,
        &members,
        &skip,
        &Default::default(),
        &found,
        &mut vec![],
    );
    let (solver, _) = Solver::solve(&input, &mut []);
    let mut edges: Vec<_> = [
        (0, 2, EdgeKind::Call, None),
        (0, 1, EdgeKind::Spawn, Some("bin:full")),
        (2, 1, EdgeKind::Spawn, Some("bin:full")),
        (1, 2, EdgeKind::Call, None),
        (2, 3, EdgeKind::Call, Some("mono")),
    ]
    .into_iter()
    .map(|(from, to, kind, via): (usize, usize, _, _)| Edge {
        from: ids[from].clone(),
        to: ids[to].clone(),
        kind,
        via: via.map(String::from),
        ctx: None,
        cond: None,
        conf: None,
        sites: None,
        candidates: None,
    })
    .collect();
    attach_edge_contexts(
        &ContextInput {
            ctx: &ctx,
            graph: &[0, 1, 2, 3],
            skip_doc: &skip,
            out: &[vec![], vec![], vec![], vec![]],
            exec: &exec,
            process_res: &Default::default(),
            solver: &solver,
            chan_origins: &origins,
            found: &found,
            dyn_sites: &[],
            test_targets: &[vec![], vec![], vec![], vec![]],
        },
        &mut edges,
        &mut Default::default(),
    );
    let edge = |u: usize, v: usize| {
        edges
            .iter()
            .find(|e| e.from == ids[u] && e.to == ids[v])
            .unwrap()
    };
    let parent = edge(0, 2).step_ctx(None)[0];
    assert!(parent.is_some());
    assert!(edge(2, 3).step_ctx(parent).is_empty());
    assert_eq!(edge(0, 1).step_ctx(None), [None]);
    assert_eq!(edge(2, 1).step_ctx(parent), [None]);
    let child = edge(1, 2).step_ctx(None)[0];
    assert!(!edge(2, 3).step_ctx(child).is_empty());
}
