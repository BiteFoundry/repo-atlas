use super::*;

/// A callable or parameter value tracked while summarizing a workspace function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum ParamVal {
    Param(usize),
    Closure(usize),
    Function(usize),
}

/// The local values a workspace function body has bound so far, read by [`eval_param_expr`].
pub(super) struct ParamEvalEnv<'e, 'a, F: Fn(usize) -> Option<usize>> {
    pub(super) local_vals: &'e HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
    pub(super) local_tuple_vals: &'e HashMap<(LocalKey<'a>, usize), BTreeSet<ParamVal>>,
    pub(super) closure_idx_by_at: &'e HashMap<Pos, usize>,
    pub(super) passthrough_params: &'e F,
}

/// Evaluates a [`CallableExpr`] into a set of tracked [`ParamVal`]s inside a workspace function.
pub(super) fn eval_param_expr<'a, F: Fn(usize) -> Option<usize>>(
    d: DocRef<'a>,
    expr: &CallableExpr,
    tuple_slot: Option<usize>,
    env: &ParamEvalEnv<'_, 'a, F>,
    depth: usize,
) -> BTreeSet<ParamVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    let DocRef { ctx, doc, syn } = d;
    let rec = |e, s| eval_param_expr(d, e, s, env, depth + 1);
    if let Some(slot) = tuple_slot {
        return eval_param_slot(d, expr, slot, env, depth);
    }
    match expr {
        CallableExpr::Local(pos) | CallableExpr::Path(pos) => {
            if let Some(vals) =
                local_key_at(ctx, doc, *pos).and_then(|key| env.local_vals.get(&key))
            {
                vals.clone()
            } else {
                ctx.symbol_at(doc, *pos)
                    .and_then(|raw| ctx.resolve(raw, doc, *pos))
                    .map(|callee| BTreeSet::from([ParamVal::Function(callee)]))
                    .unwrap_or_default()
            }
        }
        CallableExpr::Closure(at) => env
            .closure_idx_by_at
            .get(at)
            .copied()
            .map(|k| BTreeSet::from([ParamVal::Closure(k)]))
            .unwrap_or_default(),
        CallableExpr::Call { at, args } => {
            passthrough_call_arg(ctx, doc, syn, *at, env.passthrough_params)
                .and_then(|p_arg| args.get(p_arg))
                .map(|a| rec(a, None))
                .unwrap_or_default()
        }
        CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
            rec(recv, None)
        }
        CallableExpr::Field(base, field, _) => field
            .parse::<usize>()
            .ok()
            .map(|slot| rec(base, Some(slot)))
            .unwrap_or_default(),
        CallableExpr::Index(base) => rec(base, None),
        CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, None)).collect(),
        CallableExpr::MethodCall { .. }
        | CallableExpr::Struct(_)
        | CallableExpr::Tuple(_)
        | CallableExpr::Other => BTreeSet::new(),
    }
}

fn eval_param_slot<'a, F: Fn(usize) -> Option<usize>>(
    d: DocRef<'a>,
    expr: &CallableExpr,
    slot: usize,
    env: &ParamEvalEnv<'_, 'a, F>,
    depth: usize,
) -> BTreeSet<ParamVal> {
    let DocRef { ctx, doc, syn } = d;
    let rec = |e, s| eval_param_expr(d, e, s, env, depth + 1);
    match expr {
        CallableExpr::Tuple(elems) => elems.get(slot).map(|e| rec(e, None)).unwrap_or_default(),
        CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, Some(slot))).collect(),
        CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
            .and_then(|s| env.local_tuple_vals.get(&(s, slot)))
            .cloned()
            .unwrap_or_default(),
        CallableExpr::Call { at, args } => {
            passthrough_call_arg(ctx, doc, syn, *at, env.passthrough_params)
                .and_then(|p_arg| args.get(p_arg))
                .map(|a| rec(a, Some(slot)))
                .unwrap_or_default()
        }
        CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
            rec(recv, Some(slot))
        }
        _ => BTreeSet::new(),
    }
}

/// Evaluates a returned [`CallableExpr`] deeply (unwrapping `Tuple`, `Ok`, `Some`, `Box::new`,
/// etc.) into all [`ParamVal`]s contained in the returned value.
pub(super) fn eval_returned_param_expr<'a, F: Fn(usize) -> Option<usize>>(
    d: DocRef<'a>,
    expr: &CallableExpr,
    env: &ParamEvalEnv<'_, 'a, F>,
    depth: usize,
) -> BTreeSet<ParamVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    match expr {
        CallableExpr::Tuple(elems) => {
            let mut out = BTreeSet::new();
            for e in elems {
                out.extend(eval_returned_param_expr(d, e, env, depth + 1));
            }
            out
        }
        CallableExpr::Call { at, args } => {
            if let Some(p_arg) =
                passthrough_call_arg(d.ctx, d.doc, d.syn, *at, env.passthrough_params)
                && let Some(a) = args.get(p_arg)
            {
                return eval_returned_param_expr(d, a, env, depth + 1);
            }
            BTreeSet::new()
        }
        CallableExpr::AnyOf(opts) => {
            let mut out = BTreeSet::new();
            for o in opts {
                out.extend(eval_returned_param_expr(d, o, env, depth + 1));
            }
            out
        }
        _ => {
            // A returned value is evaluated without tuple-slot locals.
            let empty_tuples = HashMap::new();
            let env = ParamEvalEnv {
                local_tuple_vals: &empty_tuples,
                ..*env
            };
            eval_param_expr(d, expr, None, &env, depth + 1)
        }
    }
}

/// A body's parameter values: locals, tuple-slot locals, and closure-input slots.
type BodyParamLocals<'a> = (
    HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
    HashMap<(LocalKey<'a>, usize), BTreeSet<ParamVal>>,
    Vec<(usize, usize)>,
);

/// Seeds `body`'s parameter and closure-input slots, then propagates them through local binds.
pub(super) fn seed_body_param_locals<'a, F: Fn(usize) -> Option<usize>>(
    d: DocRef<'a>,
    body: &FnBody<'a>,
    facts: &FnFacts<'_>,
    passthrough_params: &F,
    facts_visited: &mut usize,
) -> BodyParamLocals<'a> {
    let ctx = d.ctx;

    let mut local_vals: HashMap<LocalKey<'_>, BTreeSet<ParamVal>> = HashMap::new();
    let mut local_tuple_vals: HashMap<(LocalKey<'_>, usize), BTreeSet<ParamVal>> = HashMap::new();
    for (p_idx, sym) in &body.param_syms {
        local_vals
            .entry(sym.clone())
            .or_default()
            .insert(ParamVal::Param(*p_idx));
    }
    let closure_param_slots = seed_closure_slots(ctx, body, &mut local_vals);
    // Local value propagation within `body`.
    for _ in 0..8 {
        let mut lchanged = false;
        for b in facts.binds.iter().chain(&facts.receiver_binds) {
            *facts_visited += 1;
            match &b.pat {
                BindPat::Single(p) => {
                    if let Some(lsym) = local_key_at(ctx, body.doc, *p) {
                        let mut tuples = Vec::new();
                        collect_tuple_branches(&b.init, &mut tuples);
                        if tuples.is_empty() {
                            let vals = eval_param_expr(
                                d,
                                &b.init,
                                None,
                                &ParamEvalEnv {
                                    local_vals: &local_vals,
                                    local_tuple_vals: &local_tuple_vals,
                                    closure_idx_by_at: &body.closure_by_at,
                                    passthrough_params,
                                },
                                0,
                            );
                            if !vals.is_empty() {
                                let entry = local_vals.entry(lsym).or_default();
                                for v in vals {
                                    lchanged |= entry.insert(v);
                                }
                            }
                        } else {
                            lchanged |= seed_tuple_slots(
                                d,
                                lsym,
                                tuples,
                                &local_vals,
                                &mut local_tuple_vals,
                                &body.closure_by_at,
                                passthrough_params,
                            );
                        }
                    }
                }
                BindPat::Tuple(elems) => {
                    lchanged |= bind_tuple_params(
                        d,
                        body,
                        b,
                        elems,
                        &mut local_vals,
                        &local_tuple_vals,
                        passthrough_params,
                    );
                }
                BindPat::Destructure(_) => {}
            }
        }
        if !lchanged {
            break;
        }
    }

    (local_vals, local_tuple_vals, closure_param_slots)
}

fn seed_closure_slots<'a>(
    ctx: &'a Ctx<'a>,
    body: &FnBody<'a>,
    local_vals: &mut HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
) -> Vec<(usize, usize)> {
    let first_closure_slot = body.param_count;
    // Closure inputs occupy their own slots after the function's parameter indices.
    let mut closure_param_slots = Vec::new();
    for (k, cl) in body.closures.iter().enumerate() {
        for (arg, pos) in cl.params.iter().enumerate() {
            if let Some(key) = pos.and_then(|p| local_key_at(ctx, body.doc, p)) {
                let slot = first_closure_slot + closure_param_slots.len();
                closure_param_slots.push((k, arg));
                local_vals
                    .entry(key)
                    .or_default()
                    .insert(ParamVal::Param(slot));
            }
        }
    }
    closure_param_slots
}

fn seed_tuple_slots<'a, F: Fn(usize) -> Option<usize>>(
    d: DocRef<'a>,
    lsym: LocalKey<'a>,
    tuples: Vec<&[CallableExpr]>,
    local_vals: &HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
    local_tuple_vals: &mut HashMap<(LocalKey<'a>, usize), BTreeSet<ParamVal>>,
    closure_idx_by_at: &HashMap<Pos, usize>,
    passthrough_params: &F,
) -> bool {
    let mut lchanged = false;
    for elems in tuples {
        for (slot, elem) in elems.iter().enumerate() {
            let vals = eval_param_expr(
                d,
                elem,
                None,
                &ParamEvalEnv {
                    local_vals,
                    local_tuple_vals,
                    closure_idx_by_at,
                    passthrough_params,
                },
                0,
            );
            if !vals.is_empty() {
                let entry = local_tuple_vals.entry((lsym.clone(), slot)).or_default();
                for v in vals {
                    lchanged |= entry.insert(v);
                }
            }
        }
    }
    lchanged
}

fn bind_tuple_params<'a, F: Fn(usize) -> Option<usize>>(
    d: DocRef<'a>,
    body: &FnBody<'a>,
    b: &CallableBind,
    elems: &[Option<Pos>],
    local_vals: &mut HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
    local_tuple_vals: &HashMap<(LocalKey<'a>, usize), BTreeSet<ParamVal>>,
    passthrough_params: &F,
) -> bool {
    let ctx = d.ctx;
    let mut lchanged = false;
    for (slot, opt_p) in elems.iter().enumerate() {
        let Some(p) = opt_p else { continue };
        if !body.range.contains(*p) || ctx.enclosing(body.doc, *p) != Some(body.def_idx) {
            continue;
        }
        if let Some(lsym) = local_key_at(ctx, body.doc, *p) {
            let vals = eval_param_expr(
                d,
                &b.init,
                Some(slot),
                &ParamEvalEnv {
                    local_vals,
                    local_tuple_vals,
                    closure_idx_by_at: &body.closure_by_at,
                    passthrough_params,
                },
                0,
            );
            if !vals.is_empty() {
                let entry = local_vals.entry(lsym).or_default();
                for v in vals {
                    lchanged |= entry.insert(v);
                }
            }
        }
    }
    lchanged
}
