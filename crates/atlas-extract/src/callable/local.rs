use super::*;

/// A callable value tracked inside one function body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum CallableVal {
    /// A non-call-head function reference written at `Pos` in the current document.
    FnRef(Pos),
    /// Closure index in the current function's closure list.
    Closure(usize),
}

/// The local callable values one function has bound so far, read by [`eval_callable_expr`].
pub(super) struct CallableEvalEnv<'e, 'a> {
    pub(super) local_vals: &'e HashMap<LocalKey<'a>, BTreeSet<CallableVal>>,
    pub(super) local_field_vals: &'e HashMap<(LocalKey<'a>, String), BTreeSet<CallableVal>>,
    pub(super) closure_by_at: &'e HashMap<Pos, usize>,
    pub(super) passthrough_params: &'e HashMap<usize, usize>,
}

/// Evaluates a [`CallableExpr`] into tracked [`CallableVal`]s inside one function.
pub(super) fn eval_callable_expr<'a>(
    d: DocRef<'a>,
    expr: &CallableExpr,
    tuple_slot: Option<usize>,
    env: &CallableEvalEnv<'_, 'a>,
    depth: usize,
) -> BTreeSet<CallableVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    let DocRef { ctx, doc, syn } = d;
    let rec = |e, s| eval_callable_expr(d, e, s, env, depth + 1);
    if let Some(slot) = tuple_slot {
        return eval_callable_slot(d, expr, slot, env, depth);
    }
    match expr {
        CallableExpr::Local(pos) | CallableExpr::Path(pos) if is_fn_ref(ctx, doc, *pos) => {
            BTreeSet::from([CallableVal::FnRef(*pos)])
        }
        CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
            .and_then(|key| env.local_vals.get(&key))
            .cloned()
            .unwrap_or_default(),
        CallableExpr::Path(_) => BTreeSet::new(),
        CallableExpr::Closure(at) => env
            .closure_by_at
            .get(at)
            .copied()
            .map(|k| BTreeSet::from([CallableVal::Closure(k)]))
            .unwrap_or_default(),
        CallableExpr::Call { at, args } => passthrough_call_arg(ctx, doc, syn, *at, &|f| {
            env.passthrough_params.get(&f).copied()
        })
        .and_then(|p_arg| args.get(p_arg))
        .map(|a| rec(a, None))
        .unwrap_or_default(),
        CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
            rec(recv, None)
        }
        CallableExpr::Field(base, field, _) => eval_field(d, base, field, env, depth),
        CallableExpr::Index(base) => rec(base, None),
        CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, None)).collect(),
        CallableExpr::MethodCall { .. }
        | CallableExpr::Struct(_)
        | CallableExpr::Tuple(_)
        | CallableExpr::Other => BTreeSet::new(),
    }
}

fn eval_callable_slot<'a>(
    d: DocRef<'a>,
    expr: &CallableExpr,
    slot: usize,
    env: &CallableEvalEnv<'_, 'a>,
    depth: usize,
) -> BTreeSet<CallableVal> {
    let DocRef { ctx, doc, syn } = d;
    let rec = |e, s| eval_callable_expr(d, e, s, env, depth + 1);
    match expr {
        CallableExpr::Tuple(elems) => elems.get(slot).map(|e| rec(e, None)).unwrap_or_default(),
        CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, Some(slot))).collect(),
        CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
            .and_then(|lsym| env.local_field_vals.get(&(lsym, slot.to_string())))
            .cloned()
            .unwrap_or_default(),
        CallableExpr::Call { at, args } => passthrough_call_arg(ctx, doc, syn, *at, &|f| {
            env.passthrough_params.get(&f).copied()
        })
        .and_then(|p_arg| args.get(p_arg))
        .map(|a| rec(a, Some(slot)))
        .unwrap_or_default(),
        CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
            rec(recv, Some(slot))
        }
        _ => BTreeSet::new(),
    }
}

fn eval_field<'a>(
    d: DocRef<'a>,
    base: &CallableExpr,
    field: &str,
    env: &CallableEvalEnv<'_, 'a>,
    depth: usize,
) -> BTreeSet<CallableVal> {
    let rec = |e, s| eval_callable_expr(d, e, s, env, depth + 1);
    if let Ok(slot) = field.parse::<usize>() {
        return rec(base, Some(slot));
    }
    match base {
        CallableExpr::Local(pos) => local_key_at(d.ctx, d.doc, *pos)
            .and_then(|lsym| env.local_field_vals.get(&(lsym, field.to_owned())))
            .cloned()
            .unwrap_or_default(),
        CallableExpr::Struct(fields) => fields
            .iter()
            .find(|(n, _)| n == field)
            .map(|(_, v)| rec(v, None))
            .unwrap_or_default(),
        _ => BTreeSet::new(),
    }
}
/// Evaluates a returned [`CallableExpr`] deeply (unwrapping `Tuple`, `Ok`, `Some`, `Box::new`,
/// etc.) into all [`CallableVal`]s contained in the returned value.
pub(super) fn eval_returned_callable_expr<'a>(
    d: DocRef<'a>,
    expr: &CallableExpr,
    env: &CallableEvalEnv<'_, 'a>,
    depth: usize,
) -> BTreeSet<CallableVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    match expr {
        CallableExpr::Tuple(elems) => {
            let mut out = BTreeSet::new();
            for e in elems {
                out.extend(eval_returned_callable_expr(d, e, env, depth + 1));
            }
            out
        }
        CallableExpr::Call { at, args } => {
            if let Some(p_arg) = passthrough_call_arg(d.ctx, d.doc, d.syn, *at, &|f| {
                env.passthrough_params.get(&f).copied()
            }) && let Some(a) = args.get(p_arg)
            {
                return eval_returned_callable_expr(d, a, env, depth + 1);
            }
            BTreeSet::new()
        }
        CallableExpr::AnyOf(opts) => {
            let mut out = BTreeSet::new();
            for o in opts {
                out.extend(eval_returned_callable_expr(d, o, env, depth + 1));
            }
            out
        }
        _ => eval_callable_expr(d, expr, None, env, depth + 1),
    }
}

/// A function's callable values: locals, and their fields or tuple slots.
type CallableLocals<'a> = (
    HashMap<LocalKey<'a>, BTreeSet<CallableVal>>,
    HashMap<(LocalKey<'a>, String), BTreeSet<CallableVal>>,
);

/// Propagates callable values through local binds and field assignments within `from`.
pub(super) fn propagate_local_callables<'a>(
    d: DocRef<'a>,
    from: usize,
    facts: &FnFacts<'_>,
    closure_by_at: &HashMap<Pos, usize>,
    passthrough_params: &HashMap<usize, usize>,
    facts_visited: &mut usize,
) -> CallableLocals<'a> {
    let mut values = LocalValues {
        d,
        closure_by_at,
        passthrough_params,
        local_vals: HashMap::new(),
        local_field_vals: HashMap::new(),
    };
    for _ in 0..16 {
        let mut changed = false;
        for b in facts.binds.iter().chain(&facts.receiver_binds) {
            *facts_visited += 1;
            match &b.pat {
                BindPat::Single(p) => {
                    if let Some(lsym) = local_key_at(d.ctx, d.doc, *p) {
                        changed |= values.bind_local(lsym, &b.init);
                    }
                }
                BindPat::Tuple(elems) => changed |= values.bind_tuple(from, elems, &b.init),
                BindPat::Destructure(_) => {}
            }
        }
        for fa in &facts.field_assigns {
            *facts_visited += 1;
            if let Some(lsym) = local_key_at(d.ctx, d.doc, fa.base_at) {
                changed |= values.bind_field(lsym, fa.field.clone(), &fa.value);
            }
        }
        if !changed {
            break;
        }
    }
    (values.local_vals, values.local_field_vals)
}

struct LocalValues<'e, 'a> {
    d: DocRef<'a>,
    local_vals: HashMap<LocalKey<'a>, BTreeSet<CallableVal>>,
    local_field_vals: HashMap<(LocalKey<'a>, String), BTreeSet<CallableVal>>,
    closure_by_at: &'e HashMap<Pos, usize>,
    passthrough_params: &'e HashMap<usize, usize>,
}

impl<'a> LocalValues<'_, 'a> {
    fn eval(&self, expr: &CallableExpr, slot: Option<usize>) -> BTreeSet<CallableVal> {
        eval_callable_expr(
            self.d,
            expr,
            slot,
            &CallableEvalEnv {
                local_vals: &self.local_vals,
                local_field_vals: &self.local_field_vals,
                closure_by_at: self.closure_by_at,
                passthrough_params: self.passthrough_params,
            },
            0,
        )
    }

    fn bind_field(&mut self, key: LocalKey<'a>, field: String, expr: &CallableExpr) -> bool {
        let vals = self.eval(expr, None);
        if vals.is_empty() {
            return false;
        }
        let entry = self.local_field_vals.entry((key, field)).or_default();
        let before = entry.len();
        entry.extend(vals);
        entry.len() != before
    }

    fn bind_value(&mut self, key: LocalKey<'a>, expr: &CallableExpr, slot: Option<usize>) -> bool {
        let vals = self.eval(expr, slot);
        if vals.is_empty() {
            return false;
        }
        let entry = self.local_vals.entry(key).or_default();
        let before = entry.len();
        entry.extend(vals);
        entry.len() != before
    }

    fn bind_local(&mut self, lsym: LocalKey<'a>, init: &CallableExpr) -> bool {
        let mut changed = false;
        // Record struct literal fields directly on `(lsym, field)`.
        if let CallableExpr::Struct(fields) = init {
            for (fname, fexpr) in fields {
                changed |= self.bind_field(lsym.clone(), fname.clone(), fexpr);
            }
            return changed;
        }
        let mut tuples = Vec::new();
        collect_tuple_branches(init, &mut tuples);
        if tuples.is_empty() {
            return self.bind_value(lsym, init, None);
        }
        for elems in tuples {
            for (idx, elem) in elems.iter().enumerate() {
                changed |= self.bind_field(lsym.clone(), idx.to_string(), elem);
            }
        }
        changed
    }

    fn bind_tuple(&mut self, from: usize, elems: &[Option<Pos>], init: &CallableExpr) -> bool {
        let mut changed = false;
        let DocRef { ctx, doc, .. } = self.d;
        let range = ctx.defs[from].range;
        for (slot, opt_p) in elems.iter().enumerate() {
            let Some(p) = opt_p else { continue };
            if !range.contains(*p) || ctx.enclosing(doc, *p) != Some(from) {
                continue;
            }
            let Some(lsym) = local_key_at(ctx, doc, *p) else {
                continue;
            };
            changed |= self.bind_value(lsym, init, Some(slot));
        }
        changed
    }
}
