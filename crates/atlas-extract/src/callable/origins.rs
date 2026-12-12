use super::*;

/// Tracks which SCIP struct fields and workspace function return values flow into an execution
/// sink anywhere in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum OriginTag<'a> {
    Field(&'a str),
    CallRet(usize),
}

/// How a value carrying an [`OriginTag`] is used at a site.
pub(super) enum OriginUse<'a> {
    Call,
    Argument(&'a CallArgs, usize),
    Field(&'a str),
}

pub(super) fn eval_origin_expr<'a>(
    ctx: &'a Ctx<'a>,
    doc: usize,
    syn: &Syntax,
    expr: &CallableExpr,
    locals: &HashMap<LocalKey<'a>, BTreeSet<OriginTag<'a>>>,
    passthrough_params: &HashMap<usize, usize>,
    depth: usize,
) -> BTreeSet<OriginTag<'a>> {
    if depth > 12 {
        return BTreeSet::new();
    }
    let call_origins = |at| {
        ctx.symbol_at(doc, at)
            .and_then(|raw| ctx.resolve(raw, doc, at))
            .map(OriginTag::CallRet)
            .into_iter()
            .collect::<BTreeSet<_>>()
    };
    match expr {
        CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
            .and_then(|k| locals.get(&k))
            .cloned()
            .unwrap_or_default(),
        CallableExpr::Field(_, _, field_at) => {
            if let Some(sym) = ctx.symbol_at(doc, *field_at)
                && ctx.ix.kind(sym) == crate::index::Kind::Field
            {
                return BTreeSet::from([OriginTag::Field(sym)]);
            }
            BTreeSet::new()
        }
        CallableExpr::Call { at, args } => {
            let mut out = call_origins(*at);
            if let Some(p_arg) =
                passthrough_call_arg(ctx, doc, syn, *at, &|f| passthrough_params.get(&f).copied())
                && let Some(a) = args.get(p_arg)
            {
                out.extend(eval_origin_expr(
                    ctx,
                    doc,
                    syn,
                    a,
                    locals,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        CallableExpr::MethodCall { recv, name, at } => {
            let mut out = call_origins(*at);
            if is_passthrough_method(name) {
                out.extend(eval_origin_expr(
                    ctx,
                    doc,
                    syn,
                    recv,
                    locals,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        CallableExpr::Index(base) => {
            eval_origin_expr(ctx, doc, syn, base, locals, passthrough_params, depth + 1)
        }
        CallableExpr::AnyOf(opts) | CallableExpr::Tuple(opts) => {
            let mut out = BTreeSet::new();
            for o in opts {
                out.extend(eval_origin_expr(
                    ctx,
                    doc,
                    syn,
                    o,
                    locals,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        CallableExpr::Path(_)
        | CallableExpr::Closure(_)
        | CallableExpr::Struct(_)
        | CallableExpr::Other => BTreeSet::new(),
    }
}

/// Origin use sites by owning body: `(site, use, origins)`.
type OriginUses<'a, 'u> = HashMap<usize, Vec<(Pos, OriginUse<'u>, BTreeSet<OriginTag<'a>>)>>;

/// Records the use sites of locals that carry a struct-field or call-return origin, by owner.
pub(super) fn collect_passthrough_origins<'a: 'u, 'u>(
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    facts: &'u [DocumentFacts<'u>],
    passthrough_params: &HashMap<usize, usize>,
    facts_visited: &mut usize,
    origin_uses: &mut OriginUses<'a, 'u>,
) {
    for (di, syn) in ctx.syntax.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = syn.as_ref() else {
            continue;
        };
        let origin_locals = local_origins(ctx, di, syn, passthrough_params, facts_visited);
        record_uses(
            ctx,
            di,
            syn,
            &facts[di],
            &origin_locals,
            passthrough_params,
            origin_uses,
        );
    }
}

type LocalOrigins<'a> = HashMap<LocalKey<'a>, BTreeSet<OriginTag<'a>>>;

fn field_bindings<'a>(ctx: &'a Ctx<'a>, di: usize, syn: &Syntax) -> LocalOrigins<'a> {
    let mut origin_locals: HashMap<LocalKey<'_>, BTreeSet<OriginTag<'_>>> = HashMap::new();
    // Struct/variant patterns bind the callable stored in the corresponding field.
    for bind in &syn.locals {
        if let BindPat::Destructure(fields) = &bind.pat {
            for (projection, pat) in fields {
                if let (crate::syntax::BindProjection::Field(at), BindPat::Single(local)) =
                    (projection, pat)
                    && let Some(sym) = ctx.symbol_at(di, *at)
                    && ctx.ix.kind(sym) == crate::index::Kind::Field
                    && let Some(key) = local_key_at(ctx, di, *local)
                {
                    origin_locals
                        .entry(key)
                        .or_default()
                        .insert(OriginTag::Field(sym));
                }
            }
        }
    }
    origin_locals
}

fn local_origins<'a>(
    ctx: &'a Ctx<'a>,
    di: usize,
    syn: &Syntax,
    passthrough_params: &HashMap<usize, usize>,
    facts_visited: &mut usize,
) -> LocalOrigins<'a> {
    let mut origin_locals = field_bindings(ctx, di, syn);
    for _ in 0..4 {
        let mut ochanged = false;
        for b in &syn.callable.binds {
            *facts_visited += 1;
            let tags =
                eval_origin_expr(ctx, di, syn, &b.init, &origin_locals, passthrough_params, 0);
            if tags.is_empty() {
                continue;
            }
            match &b.pat {
                BindPat::Single(p) => {
                    if let Some(k) = local_key_at(ctx, di, *p) {
                        let entry = origin_locals.entry(k).or_default();
                        for t in tags {
                            ochanged |= entry.insert(t);
                        }
                    }
                }
                BindPat::Tuple(elems) => {
                    for p in elems.iter().flatten() {
                        if let Some(k) = local_key_at(ctx, di, *p) {
                            let entry = origin_locals.entry(k).or_default();
                            for t in &tags {
                                ochanged |= entry.insert(t.clone());
                            }
                        }
                    }
                }
                BindPat::Destructure(_) => {}
            }
        }
        if !ochanged {
            break;
        }
    }
    origin_locals
}

fn record_uses<'a: 'u, 'u>(
    ctx: &'a Ctx<'a>,
    di: usize,
    syn: &'u Syntax,
    facts: &DocumentFacts<'u>,
    origin_locals: &LocalOrigins<'a>,
    passthrough_params: &HashMap<usize, usize>,
    origin_uses: &mut OriginUses<'a, 'u>,
) {
    let mut record = |at, usage, tags: BTreeSet<_>| {
        if !tags.is_empty()
            && let Some(owner) = ctx.enclosing(di, at)
        {
            origin_uses
                .entry(owner)
                .or_default()
                .push((at, usage, tags));
        }
    };
    for c in &syn.calls {
        if !c.method
            && c.qual.is_none()
            && ctx.symbol_at(di, c.at).is_none()
            && let Some(k) = local_key_at(ctx, di, c.at)
            && let Some(tags) = origin_locals.get(&k)
        {
            record(c.at, OriginUse::Call, tags.clone());
        }
    }
    for f in facts.by_fn.values() {
        for &(field, at, value) in &f.field_writes {
            let tags = eval_origin_expr(ctx, di, syn, value, origin_locals, passthrough_params, 0);
            record(at, OriginUse::Field(field), tags);
        }
    }
    for ic in &syn.callable.indirect_calls {
        let tags = eval_origin_expr(
            ctx,
            di,
            syn,
            &ic.callee,
            origin_locals,
            passthrough_params,
            0,
        );
        record(ic.at, OriginUse::Call, tags);
    }
    for ca in &syn.callable.call_args {
        for (arg_idx, arg_expr) in &ca.args {
            let tags =
                eval_origin_expr(ctx, di, syn, arg_expr, origin_locals, passthrough_params, 0);
            record(ca.at, OriginUse::Argument(ca, *arg_idx), tags);
        }
    }
}
