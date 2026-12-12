use super::*;

// Rustc emits a closure's body even when the enclosing function only builds
// the closure. Match its receiver span to the existing execution analysis.
pub(super) fn closure_execution(
    ctx: &Ctx,
    exec: &ExecEvidence,
    from: usize,
    receiver: &str,
) -> ClosureExecution {
    let Some((kind, location)) = receiver
        .split_once('{')
        .and_then(|(_, body)| body.split_once('@'))
    else {
        return ClosureExecution::Confirmed;
    };
    if !matches!(
        kind,
        "closure" | "async closure" | "async closure body" | "async block"
    ) {
        return ClosureExecution::Confirmed;
    }
    let Some(span) = location
        .split_once('}')
        .and_then(|(s, _)| parse_impl_span(s))
    else {
        return ClosureExecution::Confirmed;
    };
    let doc = ctx.defs[from].doc;
    let path = &ctx.ix.documents[doc].path;
    if span.file != *path
        && !span
            .file
            .strip_suffix(path)
            .is_some_and(|prefix| prefix.ends_with('/'))
    {
        return ClosureExecution::Confirmed;
    }
    let at = mir_pos_to_scip(ctx, doc, span.start_line, span.start_col);
    exec.closure_execution(from, at)
}

fn capture_field(place: &str) -> Option<u32> {
    let place = place.trim_start_matches(['(', '*']).strip_prefix("_1")?;
    let field = place.trim_start_matches(')').strip_prefix('.')?;
    field.split_once(':')?.0.parse().ok()
}

fn operand_place(s: &str) -> &str {
    let s = s.strip_prefix("no_retag ").unwrap_or(s);
    ["copy ", "move ", "&mut ", "&"]
        .into_iter()
        .find_map(|prefix| s.strip_prefix(prefix))
        .unwrap_or(s)
}

fn callback_passthrough(base: &str) -> bool {
    split_last_mir_segment(base).is_some_and(|(owner, method)| match mir_turbofish(owner).0 {
        "std::boxed::Box" | "alloc::boxed::Box" | "Box" => method == "new",
        "std::option::Option" => matches!(method, "take" | "ok_or_else" | "ok_or"),
        _ => {
            method == "branch"
                && owner.starts_with("<std::result::Result<")
                && owner.ends_with(" as std::ops::Try>")
        }
    })
}

fn callback_invoke(callee: &str) -> bool {
    let tr = callee.rsplit_once(" as ").and_then(|(_, tr)| {
        tr.strip_prefix("std::ops::")
            .or_else(|| tr.strip_prefix("core::ops::"))
    });
    matches!(
        tr.and_then(|tr| Some((tr.split_once('<')?.0, tr.rsplit_once(">>::")?.1))),
        Some(("Fn", "call") | ("FnMut", "call_mut") | ("FnOnce", "call_once"))
    )
}

// The origin executes if its enclosing closure and the destination parameter
// execute. The flag records whether the evidence crosses virtual dispatch.
pub(super) type CallbackRule<'a> = (
    Callback<'a>,
    Option<Callback<'a>>,
    Option<Callback<'a>>,
    bool,
);

pub(super) fn solve_callbacks<'a>(groups: &[Vec<CallbackRule<'a>>]) -> HashMap<Callback<'a>, bool> {
    let mut invoked = HashMap::<_, bool>::new();
    loop {
        let mut changed = false;
        for &(origin, body, param, mut dynamic) in groups.iter().flatten() {
            if [body, param].into_iter().flatten().all(|key| {
                invoked.get(&key).is_some_and(|&proof| {
                    dynamic |= proof;
                    true
                })
            }) && invoked.get(&origin).is_none_or(|known| dynamic && !known)
            {
                invoked.insert(origin, dynamic);
                changed = true;
            }
        }
        if !changed {
            return invoked;
        }
    }
}

fn callback_payload(operand: &str) -> Option<&str> {
    if let Some((cast, _)) = operand.split_once(" (PointerCoercion(Unsize,") {
        return Some(cast.split_once(" as ")?.0);
    }
    if operand.starts_with("std::option::Option::") {
        let (_, callee, args) = split_mir_call(operand)?;
        return args.first().copied().filter(|_| callee.ends_with("::Some"));
    }
    Some(operand)
}

// Trace single-definition temporaries through the ownership operations rustc
// uses to pass a callback. Closure aggregates and capture projections agree on
// field positions. Rustc can print aggregate field names in a different order.
fn callback_origin<'a>(
    target: Target,
    from: usize,
    body: Option<&'a str>,
    f: &'a ParsedMirFn<impl Sized>,
    defs: &HashMap<u32, &'a str>,
    mut operand: &'a str,
) -> Option<Callback<'a>> {
    for _ in 0..=defs.len() {
        operand = callback_payload(operand)?;
        if operand.starts_with("{closure@") || operand.starts_with("const ZeroSized: {closure@") {
            return Some(Callback::Closure(target, closure_type(operand)?));
        }
        let operand_place = operand_place(operand);
        if let (Some(field), Some(body)) = (capture_field(operand_place), body) {
            return Some(Callback::Capture(target, body, field));
        }
        let id = callback_local(operand_place)?;
        if body.is_none()
            && let Some((_, ty)) = f.params.iter().find(|(param, _)| *param == id)
        {
            let callable = callback_type(ty) || ty.len() == 1;
            return (callable && !defs.contains_key(&id))
                .then_some(Callback::Param(target, from, id));
        }
        operand = defs.get(&id)?;
        if operand.starts_with("const ") && operand.contains("::promoted[") {
            return Some(Callback::Closure(target, closure_type(f.locals.get(&id)?)?));
        }
    }
    None
}

fn callback_local(operand_place: &str) -> Option<u32> {
    let place = operand_place.trim_start_matches(['(', '*']);
    let local = if place.contains(" as Some).0:") || place.contains(" as Continue).0:") {
        place.split_once(' ')?.0
    } else {
        place.trim_end_matches(')')
    };
    parse_local_id(local)
}

pub(super) fn callback_rules<'a, H>(
    index: &DropIndex,
    lookup: &CalleeLookup<'_, '_>,
    target: Target,
    from: usize,
    f: &'a ParsedMirFn<H>,
    body: Option<&'a str>,
    out: &mut Vec<CallbackRule<'a>>,
) {
    let typed_callback = f
        .params
        .iter()
        .skip(usize::from(body.is_some()))
        .any(|(_, ty)| callback_type(ty))
        || f.locals.values().any(|ty| callback_type(ty));
    if !typed_callback
        && !f
            .blocks
            .values()
            .filter_map(|b| b.terminator)
            .any(callback_type)
    {
        return;
    }
    let (defs, calls) = callback_inputs(f);
    let entered = body.map(|key| Callback::Closure(target, key));
    let mut record = |origin, invoked, dynamic| out.push((origin, entered, invoked, dynamic));
    let origin = |operand| callback_origin(target, from, body, f, &defs, operand);
    capture_rules(target, &defs, origin, &mut record);
    for call in calls {
        call_rules(index, lookup, target, from, call, origin, &mut record);
    }
}

fn callback_inputs<'a, H>(f: &'a ParsedMirFn<H>) -> (HashMap<u32, &'a str>, Vec<&'a MirCall<'a>>) {
    let mut defs = HashMap::new();
    let mut calls = Vec::new();
    let mut define = |id, rhs| {
        defs.entry(id).and_modify(|old| *old = "").or_insert(rhs);
    };
    for b in f.blocks.values().filter(|b| !b.is_cleanup) {
        for (id, rhs) in b.stmts.iter().filter_map(|stmt| {
            let (lhs, rhs) = stmt.strip_suffix(';')?.split_once(" = ")?;
            Some((parse_local_id(lhs)?, rhs))
        }) {
            define(id, rhs);
        }
        if let Some((dest, call)) = b.assigned_call() {
            if let Some(id) = dest {
                let rhs = call
                    .args
                    .first()
                    .copied()
                    .filter(|_| callback_passthrough(call.base));
                define(id, rhs.unwrap_or(""));
            }
            calls.push(call);
        }
    }
    (defs, calls)
}

fn capture_rules<'a>(
    target: Target,
    defs: &HashMap<u32, &'a str>,
    origin: impl Fn(&'a str) -> Option<Callback<'a>>,
    mut record: impl FnMut(Callback<'a>, Option<Callback<'a>>, bool),
) {
    for (key, fields) in defs
        .values()
        .filter_map(|rhs| rhs.strip_prefix("{closure@")?.split_once("} { "))
    {
        for (field, operand) in split_top_level_commas(fields.trim_end_matches(" }"))
            .into_iter()
            .enumerate()
        {
            if let Some((_, value)) = operand.split_once(": ")
                && let Some(origin) = origin(value)
            {
                record(
                    origin,
                    Some(Callback::Capture(target, key, field as u32)),
                    false,
                );
            }
        }
    }
}

fn call_rules<'a>(
    index: &DropIndex,
    lookup: &CalleeLookup,
    target: Target,
    from: usize,
    call: &MirCall<'a>,
    origin: impl Fn(&'a str) -> Option<Callback<'a>>,
    mut record: impl FnMut(Callback<'a>, Option<Callback<'a>>, bool),
) {
    let arity = call.args.len();
    let mut args = call
        .args
        .iter()
        .copied()
        .enumerate()
        .filter_map(|(i, arg)| Some((i, origin(arg)?)))
        .peekable();
    let Some(&(first, src)) = args.peek() else {
        return;
    };
    if callback_invoke(call.callee) {
        if first == 0 {
            record(src, None, false);
        }
        return;
    }
    let base = call.base;
    let (owner, method) = split_last_mir_segment(base).unwrap_or(("", base));
    let dynamic = qualified(owner).and_then(|(ty, tr)| {
        ty.strip_prefix("dyn ")?;
        path_base(tr)
    });
    let candidates = lookup.names.get(&(method, Some(arity)));
    let resolved = (dynamic.is_none() && candidates.is_some())
        .then(|| resolve(index, lookup, target, from, call.into(), arity, false))
        .flatten();
    let targets: Vec<_> = candidates
        .into_iter()
        .flatten()
        .filter(|c| {
            if let Some(tr) = &dynamic {
                c.is_impl
                    && c.workspace_trait.is_some()
                    && c.trait_ty
                        .as_deref()
                        .is_some_and(|path| matches_trait_path(path, tr))
            } else {
                resolved == Some(c.def)
            }
        })
        .collect();
    if targets
        .windows(2)
        .any(|pair| pair[0].workspace_trait != pair[1].workspace_trait)
    {
        return;
    }
    for (i, origin) in args {
        if dynamic.is_some()
            && let Callback::Closure(target, key) = origin
        {
            record(Callback::DynArgument(target, key), None, false);
        }
        for c in &targets {
            record(
                origin,
                Some(Callback::Param(c.owner, c.def, i as u32 + 1)),
                dynamic.is_some(),
            );
        }
    }
}
