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

use crate::Ctx;
use crate::adapters;
use crate::generic::{self, ParamSlot, Solver, Ty};
use crate::index::{Kind, Pos};
use crate::symbol::Symbol;
use crate::syntax::{BindPat, Call, FieldWrite, Shape};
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
}

/// Workspace-wide channel creation origin analysis.
pub(crate) struct ChanOrigins<'a> {
    /// `(doc, call_pos)` of channel constructors → unique creation site ID.
    ctors: HashMap<(usize, Pos), u32>,
    /// Per document: local SCIP symbol → definition position.
    local_defs: Vec<HashMap<&'a str, Pos>>,
    /// Per document: local SCIP symbol → `(init_shape, tuple_element_index)` writes.
    local_inits: Vec<HashMap<&'a str, Vec<(Shape, Option<usize>)>>>,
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
fn resolve_field_write<'a>(ctx: &Ctx<'a>, di: usize, fw: &FieldWrite) -> Option<&'a str> {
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
        let mut local_inits: Vec<HashMap<&'a str, Vec<(Shape, Option<usize>)>>> =
            Vec::with_capacity(ctx.ix.documents.len());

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

        // Fixed-point propagation of field, parameter, and return origins.
        // Round 0..: unvisited params/fields stay `Empty` until populated; after convergence,
        // remaining `Empty` fields/params are treated as `Top` on queries.
        let empty_ctx = HashMap::new();
        for _ in 0..32 {
            let mut changed = false;
            for (di, g, fsym, sh) in &field_writes {
                let v = origins.eval_shape_inner(ctx, *di, *g, sh, None, &empty_ctx, false, 0);
                let entry = origins
                    .field_origins
                    .entry(*fsym)
                    .or_insert(OriginVal::Empty);
                changed |= entry.join(&v);
            }
            for (di, caller, callee, pidx, sh) in &param_calls {
                let v = origins.eval_shape_inner(ctx, *di, *caller, sh, None, &empty_ctx, false, 0);
                let entry = origins
                    .param_origins
                    .entry((*callee, *pidx))
                    .or_insert(OriginVal::Empty);
                changed |= entry.join(&v);
            }
            for (di, f, sh) in &fn_rets {
                let v =
                    origins.eval_shape_inner(ctx, *di, Some(*f), sh, None, &empty_ctx, false, 0);
                if matches!(v, OriginVal::Exact(_)) {
                    changed |= origins.ret_origins[*f].join(&v);
                }
            }
            if !changed {
                break;
            }
        }

        // Second pass with `empty_is_top = true` so fields/params written from unknown sources
        // (e.g., parameters of uncalled public functions) widen conservatively to `Top`.
        for _ in 0..16 {
            let mut changed = false;
            for (di, g, fsym, sh) in &field_writes {
                let v = origins.eval_shape_inner(ctx, *di, *g, sh, None, &empty_ctx, true, 0);
                let entry = origins
                    .field_origins
                    .entry(*fsym)
                    .or_insert(OriginVal::Empty);
                changed |= entry.join(&v);
            }
            for (di, caller, callee, pidx, sh) in &param_calls {
                let v = origins.eval_shape_inner(ctx, *di, *caller, sh, None, &empty_ctx, true, 0);
                let entry = origins
                    .param_origins
                    .entry((*callee, *pidx))
                    .or_insert(OriginVal::Empty);
                changed |= entry.join(&v);
            }
            if !changed {
                break;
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
            Shape::Named(_) | Shape::Other => unknown(),
        }
    }
}

/// Abstract call context for one graph function: known channel origins per parameter and known
/// concrete types per `dyn`/generic parameter.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
struct FnContext {
    chans: BTreeMap<usize, BTreeSet<u32>>,
    types: BTreeMap<ParamSlot, BTreeSet<Ty>>,
}

impl FnContext {
    fn is_empty(&self) -> bool {
        self.chans.is_empty() && self.types.is_empty()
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

/// Computes minimal call-context transition/guard annotations (`Edge.ctx`) for context-dependent
/// shared graph functions and attaches them to `edges` in place.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attach_edge_contexts(
    ctx: &Ctx<'_>,
    ids: &[String],
    graph: &[usize],
    skip_doc: &[bool],
    solver: &Solver<'_, '_>,
    chan_origins: &ChanOrigins<'_>,
    chan_sites: &[ChanEdgeSite],
    dyn_sites: &[generic::DynSite],
    edges: &mut [Edge],
) {
    if edges.is_empty() {
        return;
    }
    let id_to_def: HashMap<&str, usize> = graph.iter().map(|&i| (ids[i].as_str(), i)).collect();
    let edge_by_pair: HashMap<(usize, usize), usize> = edges
        .iter()
        .enumerate()
        .filter_map(|(ei, e)| {
            Some((
                *id_to_def.get(e.from.as_str())?,
                *id_to_def.get(e.to.as_str())?,
            ))
            .map(|pair| (pair, ei))
        })
        .collect();

    // 1. Index every graph edge's underlying call/trait/channel sites.
    let mut sources: Vec<EdgeSources<'_>> =
        (0..edges.len()).map(|_| EdgeSources::default()).collect();
    let dyn_by_pos: HashMap<(usize, Pos), usize> = dyn_sites
        .iter()
        .enumerate()
        .map(|(idx, s)| ((s.doc, s.at), idx))
        .collect();

    // Index channel send sites.
    for (ci, cs) in chan_sites.iter().enumerate() {
        if let Some(&ei) = edge_by_pair.get(&(cs.from, cs.to)) {
            sources[ei].chan_sites.push(ci);
        }
    }

    // Index trait sites (both overrides and default trait method calls) and direct calls.
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let syn = ctx.syntax[di].as_ref();
        for r in &d.refs {
            let Some(from) = ctx.enclosing(di, r.at).filter(|&i| ctx.is_graph(i)) else {
                continue;
            };
            if ctx.in_local_const_init(di, r.at, from) {
                continue;
            }
            if let Some(&ds_idx) = dyn_by_pos.get(&(di, r.at)) {
                if let Some(def_to) = ctx
                    .resolve(&r.symbol, di, r.at)
                    .filter(|&i| ctx.is_graph(i))
                    && let Some(&ei) = edge_by_pair.get(&(from, def_to))
                {
                    sources[ei].trait_sites.push((ds_idx, true));
                }
                for &imp in &dyn_sites[ds_idx].impls {
                    if let Some(&ei) = edge_by_pair.get(&(from, imp)) {
                        sources[ei].trait_sites.push((ds_idx, false));
                    }
                }
                continue;
            }
            if let Some(to) = ctx
                .resolve(&r.symbol, di, r.at)
                .filter(|&i| ctx.is_graph(i))
                && to != from
                && let Some(&ei) = edge_by_pair.get(&(from, to))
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

    // Any edge that has neither trait sites nor channel sites (e.g. `?` conversion, callback,
    // const-init, HTTP/gRPC) is unconditional.
    for (ei, src) in sources.iter_mut().enumerate() {
        if src.trait_sites.is_empty() && src.chan_sites.is_empty() {
            src.has_unconditional = true;
        }
        let _ = ei;
    }

    // Outgoing edge indices per graph function def.
    let mut out_edges: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (ei, e) in edges.iter().enumerate() {
        if let (Some(&u), Some(&v)) = (id_to_def.get(e.from.as_str()), id_to_def.get(e.to.as_str()))
        {
            out_edges.entry(u).or_default().push((ei, v));
        }
    }

    // Helper: evaluate call-site context passed from `(u, u_ctx)` along direct call edge `ei: u -> v`.
    let eval_call_targets =
        |u: usize, v: usize, ei: usize, u_ctx: Option<&FnContext>| -> Vec<Option<FnContext>> {
            let src = &sources[ei];
            if src.direct_calls.is_empty() {
                return vec![None];
            }
            let needs_check = solver.has_type_params_or_dyn(v) || !chan_origins.ctors.is_empty();
            if !needs_check {
                return vec![None];
            }
            let empty_chans = HashMap::new();
            let empty_types = HashMap::new();
            let (u_chans, u_types): (
                HashMap<usize, BTreeSet<u32>>,
                HashMap<ParamSlot, BTreeSet<Ty>>,
            ) = match u_ctx {
                None => (empty_chans, empty_types),
                Some(fc) => (
                    fc.chans.iter().map(|(&k, s)| (k, s.clone())).collect(),
                    fc.types.iter().map(|(&k, s)| (k, s.clone())).collect(),
                ),
            };
            let mut results: Vec<Option<FnContext>> = Vec::new();
            for &(di, call) in &src.direct_calls {
                let ch = chan_origins.call_origin_bindings(ctx, di, Some(u), call, v, &u_chans);
                let ty = solver.call_type_bindings(di, call.at, Some(u), call, v, &u_types);
                let fc = FnContext {
                    chans: ch.into_iter().collect(),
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

    // Seed from unconstrained `(u, None)` across all graph functions.
    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            for target in eval_call_targets(u, v, ei, None) {
                if let Some(fc) = target {
                    register_ctx(v, fc, &mut fn_contexts, &mut collapsed, &mut queue);
                }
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
            for target in eval_call_targets(u, v, ei, Some(&fc)) {
                if let Some(next_fc) = target {
                    register_ctx(v, next_fc, &mut fn_contexts, &mut collapsed, &mut queue);
                }
            }
        }
    }

    if fn_contexts.values().all(Vec::is_empty) {
        return;
    }

    // 3. Evaluate per-context edge permissions and transitions.
    let edge_allowed_in = |u: usize, ei: usize, fc: &FnContext| -> bool {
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

    // Map `(u, cidx)` → for each outgoing `(ei, v)`: `Option<Vec<Option<usize>>>`
    // (`None` = edge blocked in this context; `Some(targets)` = target context indices on `v`).
    let mut ctx_blocked: HashSet<(usize, usize)> = HashSet::new();
    let mut ctx_trans: HashMap<(usize, usize), Vec<(usize, usize, Vec<Option<usize>>)>> =
        HashMap::new();
    let mut base_trans: HashMap<usize, Vec<(usize, usize, Vec<Option<usize>>)>> = HashMap::new();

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
        let mut b_entries = Vec::new();
        for &(ei, v) in outs {
            let targets: Vec<Option<usize>> = eval_call_targets(u, v, ei, None)
                .into_iter()
                .map(|t| lookup_ctx_idx(v, t))
                .collect();
            b_entries.push((ei, v, targets));
        }
        base_trans.insert(u, b_entries);

        let Some(list) = fn_contexts.get(&u) else {
            continue;
        };
        for (cidx, fc) in list.iter().enumerate() {
            let mut entries = Vec::new();
            for &(ei, v) in outs {
                if !edge_allowed_in(u, ei, fc) {
                    ctx_blocked.insert((u, cidx));
                    continue;
                }
                let targets: Vec<Option<usize>> = eval_call_targets(u, v, ei, Some(fc))
                    .into_iter()
                    .map(|t| lookup_ctx_idx(v, t))
                    .collect();
                entries.push((ei, v, targets));
            }
            ctx_trans.insert((u, cidx), entries);
        }
    }

    // 4. Backward liveness pruning: keep ONLY contexts that block at least one edge directly or
    //    can reach a useful context downstream.
    let mut useful: HashSet<(usize, usize)> = ctx_blocked;
    loop {
        let mut added = false;
        for (&(u, cidx), entries) in &ctx_trans {
            if useful.contains(&(u, cidx)) {
                continue;
            }
            let reaches_useful = entries.iter().any(|(_, v, targets)| {
                targets
                    .iter()
                    .any(|t| t.is_some_and(|tv| useful.contains(&(*v, tv))))
            });
            if reaches_useful {
                useful.insert((u, cidx));
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    if useful.is_empty() {
        return;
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
        for &(ei, v) in outs {
            let v_useful = useful_by_fn.contains_key(&v);
            if u_useful.is_none() && !v_useful {
                continue;
            }
            let base_targets = base_trans
                .get(&u)
                .and_then(|l| l.iter().find(|&&(e, _, _)| e == ei))
                .map(|(_, _, raw)| resolve_targets(v, raw))
                .unwrap_or_else(|| vec![None]);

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
                    .and_then(|l| l.iter().find(|&&(e, _, _)| e == ei))
                    .map(|(_, _, raw)| resolve_targets(v, raw))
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
