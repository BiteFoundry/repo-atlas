use super::*;

#[derive(Default)]
pub(super) struct FnFacts<'a> {
    pub(super) closures: Vec<&'a ClosureInfo>,
    pub(super) macro_closures: Vec<&'a MacroClosure>,
    pub(super) binds: Vec<&'a CallableBind>,
    pub(super) receiver_binds: Vec<&'a CallableBind>,
    pub(super) indirect_calls: Vec<&'a IndirectCall>,
    // Local call heads inside macros and local futures polled by `.await`.
    pub(super) local_calls: Vec<Pos>,
    pub(super) field_writes: Vec<(&'a str, Pos, &'a CallableExpr)>,
    pub(super) field_assigns: Vec<&'a CallableFieldAssign>,
    pub(super) returns: Vec<&'a (Pos, CallableExpr)>,
    pub(super) macro_callbacks: Vec<&'a (Pos, Pos)>,
}

#[derive(Default)]
pub(super) struct DocumentFacts<'a> {
    pub(super) by_fn: HashMap<usize, FnFacts<'a>>,
    pub(super) discarded_lazy: HashSet<Pos>,
}

pub(super) fn document_facts<'a>(
    ctx: &Ctx<'a>,
    doc: usize,
    syn: &'a Syntax,
    receiver_binds: &'a [CallableBind],
) -> DocumentFacts<'a> {
    let mut facts = HashMap::<_, FnFacts<'_>>::new();
    let c = &syn.callable;
    macro_rules! bucket {
        ($list:ident, $field:ident, $($pos:tt)+) => {
            for item in &c.$list {
                if let Some(owner) = ctx.enclosing(doc, item.$($pos)+) {
                    facts.entry(owner).or_default().$field.push(item);
                }
            }
        };
    }
    bucket!(closures, closures, at);
    bucket!(macro_closures, macro_closures, range.start);
    bucket!(indirect_calls, indirect_calls, at);
    for &at in c.macro_call_heads.iter().chain(&syn.local_awaits) {
        if let Some(owner) = ctx.enclosing(doc, at) {
            facts.entry(owner).or_default().local_calls.push(at);
        }
    }
    bucket!(field_assigns, field_assigns, base_at);
    for (at, value) in c
        .field_writes
        .iter()
        .map(|f| (f.field_at, &f.value))
        .chain(c.field_assigns.iter().map(|f| (f.field_at, &f.value)))
    {
        if let Some(owner) = ctx.enclosing(doc, at)
            && let Some(sym) = ctx.symbol_at(doc, at)
        {
            facts
                .entry(owner)
                .or_default()
                .field_writes
                .push((sym, at, value));
        }
    }
    bucket!(returns, returns, 0);
    bucket!(macro_callback_refs, macro_callbacks, 0);
    for (binds, receiver) in [(c.binds.as_slice(), false), (receiver_binds, true)] {
        for b in binds {
            let mut add = |i| {
                let f = facts.entry(i).or_default();
                let list = if receiver {
                    &mut f.receiver_binds
                } else {
                    &mut f.binds
                };
                if !list.last().is_some_and(|&last| std::ptr::eq(last, b)) {
                    list.push(b);
                }
            };
            match &b.pat {
                BindPat::Single(p) => ctx.enclosing(doc, *p).into_iter().for_each(add),
                BindPat::Tuple(ps) => ps
                    .iter()
                    .flatten()
                    .filter_map(|&p| ctx.enclosing(doc, p))
                    .for_each(&mut add),
                BindPat::Destructure(_) => {}
            }
        }
    }
    DocumentFacts {
        by_fn: facts,
        discarded_lazy: discarded_lazy_calls(ctx, doc, syn),
    }
}

/// A parameter key inside a workspace function: SCIP local symbol when present, or identifier
/// name fallback for synthetic indexes without `local_occ`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum LocalKey<'a> {
    Sym(&'a str),
    Name(&'a str),
}

pub(super) fn local_sym_at<'a>(ctx: &'a Ctx<'a>, doc: usize, at: Pos) -> Option<&'a str> {
    let occ = &ctx.ix.documents[doc].local_occ;
    let i = occ.partition_point(|(q, _, _)| *q < at);
    occ.get(i)
        .filter(|(q, _, _)| *q == at)
        .map(|(_, s, _)| &**s)
}

fn ident_at<'a>(ctx: &'a Ctx<'a>, doc: usize, at: Pos) -> Option<&'a str> {
    let line = ctx.line(doc, at.line)?;
    let rest = line.get(at.col as usize..)?;
    let len = rest
        .bytes()
        .take_while(|&b| b.is_ascii_alphanumeric() || b == b'_')
        .count();
    (len > 0).then(|| &rest[..len])
}

pub(super) fn local_key_at<'a>(ctx: &'a Ctx<'a>, doc: usize, at: Pos) -> Option<LocalKey<'a>> {
    if let Some(sym) = local_sym_at(ctx, doc, at) {
        return Some(LocalKey::Sym(sym));
    }
    if let Some(bind) = local_closure_bind(ctx, doc, at)
        && let Some(sym) = local_sym_at(ctx, doc, bind)
    {
        return Some(LocalKey::Sym(sym));
    }
    if ctx.ix.documents[doc].local_occ.is_empty()
        && ctx.symbol_at(doc, at).is_none()
        && let Some(name) = ident_at(ctx, doc, at)
    {
        return Some(LocalKey::Name(name));
    }
    None
}

pub(super) fn call_at(syn: &Syntax, at: Pos) -> Option<&crate::syntax::Call> {
    let i = syn.calls.partition_point(|c| c.at < at);
    syn.calls.get(i).filter(|c| c.at == at)
}

/// Checks whether `r.at` is a direct call head in `syn.calls` (including synthetic indexes that
/// place a method-call reference at `c.range.start` instead of `c.at`).
pub(super) fn is_direct_call_head(syn: &Syntax, at: Pos, raw_sym: &str) -> bool {
    if call_at(syn, at).is_some() {
        return true;
    }
    if syn.callable.macro_call_heads.binary_search(&at).is_ok()
        || syn.callable.operator_calls.binary_search(&at).is_ok()
    {
        return true;
    }
    // Synthetic tests may record a method call ref at `recv.method()`'s start (`c.range.start`).
    if raw_sym.ends_with(").")
        && let Some(method) = Symbol::parse(raw_sym).and_then(|s| s.method().map(str::to_string))
    {
        return syn
            .calls
            .iter()
            .any(|c| c.method && c.range.start == at && c.name == method);
    }
    false
}

/// The binding of the local closure a bare call argument names, which rust-analyzer can index as
/// a same-named function in a cfg-inactive statement.
fn local_closure_bind(ctx: &Ctx<'_>, doc: usize, at: Pos) -> Option<Pos> {
    ctx.syntax[doc].as_ref()?.local_closure_bind(at)
}

pub(super) fn is_fn_ref(ctx: &Ctx<'_>, doc: usize, at: Pos) -> bool {
    let Some(raw) = ctx.symbol_at(doc, at) else {
        return false;
    };
    if local_closure_bind(ctx, doc, at).is_some() {
        return false;
    }
    ctx.resolve(raw, doc, at).is_some() || ctx.ix.is_trait_method(raw)
}

/// Treat an inline combinator callback's first parameter like a binding of the payload.
pub(super) fn combinator_receiver_binds(
    ctx: &Ctx<'_>,
    doc: usize,
    syn: &Syntax,
) -> Vec<CallableBind> {
    syn.callable
        .call_args
        .iter()
        .filter_map(|ca| {
            let receiver = ca.recv.as_ref()?;
            let raw = ctx.symbol_at(doc, ca.at)?;
            if package_of(raw) != Some("core") {
                return None;
            }
            let sym = Symbol::parse(raw)?;
            let owner = sym.owner_type().or_else(|| {
                sym.impl_of()
                    .map(|(ty, _)| ty.split('<').next().unwrap_or(ty))
            })?;
            let arg = match (owner, sym.method()?) {
                ("Option" | "Result", "map" | "and_then" | "inspect") => 0,
                ("Option", "map_or" | "map_or_else") => 1,
                _ => return None,
            };
            let (_, CallableExpr::Closure(at)) = ca.args.iter().find(|(i, _)| *i == arg)? else {
                return None;
            };
            let closure = {
                let i = syn.callable.closures.partition_point(|cl| cl.at < *at);
                syn.callable.closures.get(i).filter(|cl| cl.at == *at)?
            };
            Some(CallableBind {
                pat: BindPat::Single(closure.params.first().copied().flatten()?),
                init: receiver.clone(),
            })
        })
        .collect()
}

/// Collects every `CallableExpr::Tuple` branch reachable directly or through `CallableExpr::AnyOf`
/// (e.g. `if c { (a, f1) } else { (b, f2) }`), preserving per-slot element positions.
pub(super) fn collect_tuple_branches<'a>(
    expr: &'a CallableExpr,
    out: &mut Vec<&'a [CallableExpr]>,
) {
    match expr {
        CallableExpr::Tuple(elems) => out.push(elems),
        CallableExpr::AnyOf(opts) => {
            for o in opts {
                collect_tuple_branches(o, out);
            }
        }
        _ => {}
    }
}
