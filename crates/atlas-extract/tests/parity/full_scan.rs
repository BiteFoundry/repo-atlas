use super::*;

pub(super) fn analyze_workspace_params_full_scan<'a>(
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    impls: &crate::TraitImpls<'a>,
    found: &adapters::Found,
    facts: &[DocumentFacts<'_>],
    facts_visited: &mut usize,
) -> WorkspaceParamSummary<'a> {
    let (bodies, seed) = seed_workspace_params(ctx, skip_doc, impls, facts, facts_visited);
    let WorkspaceParamSummary {
        mut exec_params,
        mut local_exec_args,
        mut passthrough_params,
        has_self,
        mut trait_exec_params,
        mut executed_fields,
        mut return_executed_fns,
    } = seed;
    let mut runner_exec_args: HashMap<(usize, usize), HashSet<usize>> = HashMap::new();
    let empty = FnFacts::default();
    // Fixed-point propagation of `exec_params` and `trait_exec_params` across workspace calls
    // (capped at 32 iterations to cover deep chains like RTT's 8-hop `make_source` forwarding).
    let mut origin_version = None;
    enum OriginUse<'a> {
        Call,
        Argument(&'a CallArgs, usize),
        Field(&'a str),
    }
    let mut origin_uses = HashMap::<usize, Vec<_>>::new();
    let mut param_values = HashMap::new();
    for _ in 0..32 {
        let mut changed = false;
        let snapshot_ws = WorkspaceParamSummary {
            exec_params: exec_params.clone(),
            local_exec_args: HashSet::new(),
            passthrough_params: passthrough_params.clone(),
            has_self: has_self.clone(),
            trait_exec_params: trait_exec_params.clone(),
            executed_fields: executed_fields.clone(),
            return_executed_fns: return_executed_fns.clone(),
        };

        // Origins depend on passthrough mappings, which only shrink after seeding.
        let origins_changed = origin_version != Some(snapshot_ws.passthrough_params.len());
        let docs = if origins_changed {
            origin_version = Some(snapshot_ws.passthrough_params.len());
            origin_uses.clear();
            param_values.clear();
            &ctx.syntax[..]
        } else {
            &[]
        };
        for (di, syn) in docs.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let Some(syn) = syn.as_ref() else {
                continue;
            };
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
            for _ in 0..4 {
                let mut ochanged = false;
                for b in &syn.callable.binds {
                    *facts_visited += 1;
                    let tags = eval_origin_expr(
                        ctx,
                        di,
                        syn,
                        &b.init,
                        &origin_locals,
                        &snapshot_ws.passthrough_params,
                        0,
                    );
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
            for f in facts[di].by_fn.values() {
                for &(field, at, value) in &f.field_writes {
                    let tags = eval_origin_expr(
                        ctx,
                        di,
                        syn,
                        value,
                        &origin_locals,
                        &snapshot_ws.passthrough_params,
                        0,
                    );
                    record(at, OriginUse::Field(field), tags);
                }
            }
            for ic in &syn.callable.indirect_calls {
                let tags = eval_origin_expr(
                    ctx,
                    di,
                    syn,
                    &ic.callee,
                    &origin_locals,
                    &snapshot_ws.passthrough_params,
                    0,
                );
                record(ic.at, OriginUse::Call, tags);
            }
            for ca in &syn.callable.call_args {
                for (arg_idx, arg_expr) in &ca.args {
                    let tags = eval_origin_expr(
                        ctx,
                        di,
                        syn,
                        arg_expr,
                        &origin_locals,
                        &snapshot_ws.passthrough_params,
                        0,
                    );
                    record(ca.at, OriginUse::Argument(ca, *arg_idx), tags);
                }
            }
        }
        for body in &bodies {
            let uses = origin_uses.get(&body.def_idx);
            if !body.analyze_params && uses.is_none() {
                continue;
            }
            let doc_facts = &facts[body.doc];
            let facts = doc_facts.by_fn.get(&body.def_idx).unwrap_or(&empty);
            let Some(syn) = ctx.syntax[body.doc].as_ref() else {
                continue;
            };
            let first_closure_slot = body.param_count;
            let (local_vals, local_tuple_vals, closure_param_slots) =
                &*param_values.entry(body.def_idx).or_insert_with(|| {
                    let mut local_vals: HashMap<LocalKey<'_>, BTreeSet<ParamVal>> = HashMap::new();
                    let mut local_tuple_vals: HashMap<(LocalKey<'_>, usize), BTreeSet<ParamVal>> =
                        HashMap::new();
                    for (p_idx, sym) in &body.param_syms {
                        local_vals
                            .entry(sym.clone())
                            .or_default()
                            .insert(ParamVal::Param(*p_idx));
                    }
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
                                        if !tuples.is_empty() {
                                            for elems in tuples {
                                                for (slot, elem) in elems.iter().enumerate() {
                                                    let vals = eval_param_expr(
                                                        DocRef {
                                                            ctx,
                                                            doc: body.doc,
                                                            syn,
                                                        },
                                                        elem,
                                                        None,
                                                        &ParamEvalEnv {
                                                            local_vals: &local_vals,
                                                            local_tuple_vals: &local_tuple_vals,
                                                            closure_idx_by_at: &body.closure_by_at,
                                                            passthrough_params: &|f| {
                                                                snapshot_ws
                                                                    .passthrough_params
                                                                    .get(&f)
                                                                    .copied()
                                                            },
                                                        },
                                                        0,
                                                    );
                                                    if !vals.is_empty() {
                                                        let entry = local_tuple_vals
                                                            .entry((lsym.clone(), slot))
                                                            .or_default();
                                                        for v in vals {
                                                            lchanged |= entry.insert(v);
                                                        }
                                                    }
                                                }
                                            }
                                        } else {
                                            let vals = eval_param_expr(
                                                DocRef {
                                                    ctx,
                                                    doc: body.doc,
                                                    syn,
                                                },
                                                &b.init,
                                                None,
                                                &ParamEvalEnv {
                                                    local_vals: &local_vals,
                                                    local_tuple_vals: &local_tuple_vals,
                                                    closure_idx_by_at: &body.closure_by_at,
                                                    passthrough_params: &|f| {
                                                        snapshot_ws
                                                            .passthrough_params
                                                            .get(&f)
                                                            .copied()
                                                    },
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
                                }
                                BindPat::Tuple(elems) => {
                                    for (slot, opt_p) in elems.iter().enumerate() {
                                        let Some(p) = opt_p else { continue };
                                        if !body.range.contains(*p)
                                            || ctx.enclosing(body.doc, *p) != Some(body.def_idx)
                                        {
                                            continue;
                                        }
                                        if let Some(lsym) = local_key_at(ctx, body.doc, *p) {
                                            let vals = eval_param_expr(
                                                DocRef {
                                                    ctx,
                                                    doc: body.doc,
                                                    syn,
                                                },
                                                &b.init,
                                                Some(slot),
                                                &ParamEvalEnv {
                                                    local_vals: &local_vals,
                                                    local_tuple_vals: &local_tuple_vals,
                                                    closure_idx_by_at: &body.closure_by_at,
                                                    passthrough_params: &|f| {
                                                        snapshot_ws
                                                            .passthrough_params
                                                            .get(&f)
                                                            .copied()
                                                    },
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
                                }
                                BindPat::Destructure(_) => {}
                            }
                        }
                        if !lchanged {
                            break;
                        }
                    }

                    (local_vals, local_tuple_vals, closure_param_slots)
                });
            // Activated closures can in turn execute parameters.
            let mut active_closures: HashSet<usize> = HashSet::new();
            let mut found_params: HashSet<usize> = HashSet::new();
            let is_live = |pos: Pos, active: &HashSet<usize>| -> bool {
                body.closures
                    .iter()
                    .enumerate()
                    .all(|(k, cl)| !cl.body.contains(pos) || active.contains(&k))
            };

            let call_start = syn.calls.partition_point(|c| c.at < body.range.start);
            let ca_start = syn
                .callable
                .call_args
                .partition_point(|c| c.at < body.range.start);

            fn apply_param_vals(
                vals: BTreeSet<ParamVal>,
                found_params: &mut HashSet<usize>,
                active_closures: &mut HashSet<usize>,
                inner_changed: &mut bool,
            ) {
                for v in vals {
                    match v {
                        ParamVal::Param(p) => {
                            found_params.insert(p);
                        }
                        ParamVal::Closure(k) => {
                            *inner_changed |= active_closures.insert(k);
                        }
                        ParamVal::Function(_) => {}
                    }
                }
            }

            for _ in 0..16 {
                let mut inner_changed = false;

                // 1. Direct calls to local/parameter variables (`param()`).
                let calls = syn.calls[call_start..]
                    .iter()
                    .take_while(|c| body.range.contains(c.at))
                    .filter(|c| !c.method && c.qual.is_none())
                    .map(|c| c.at);
                let local_calls = facts.local_calls.iter().copied().filter(|p| {
                    !facts
                        .macro_closures
                        .iter()
                        .any(|mc| mc.range.contains(*p) && !mc.immediately_called)
                });
                for at in calls.chain(local_calls) {
                    if ctx.enclosing(body.doc, at) == Some(body.def_idx)
                        && is_live(at, &active_closures)
                        && ctx.symbol_at(body.doc, at).is_none()
                        && let Some(lsym) = local_key_at(ctx, body.doc, at)
                        && let Some(vals) = local_vals.get(&lsym)
                    {
                        apply_param_vals(
                            vals.clone(),
                            &mut found_params,
                            &mut active_closures,
                            &mut inner_changed,
                        );
                    }
                }

                // 2. Indirect calls (`(*param)()`, `black_box(param)()`).
                for ic in &facts.indirect_calls {
                    *facts_visited += 1;
                    if !is_live(ic.at, &active_closures) {
                        continue;
                    }
                    let vals = eval_param_expr(
                        DocRef {
                            ctx,
                            doc: body.doc,
                            syn,
                        },
                        &ic.callee,
                        None,
                        &ParamEvalEnv {
                            local_vals,
                            local_tuple_vals,
                            closure_idx_by_at: &body.closure_by_at,
                            passthrough_params: &|f| {
                                snapshot_ws.passthrough_params.get(&f).copied()
                            },
                        },
                        0,
                    );
                    apply_param_vals(
                        vals,
                        &mut found_params,
                        &mut active_closures,
                        &mut inner_changed,
                    );
                }

                // 3. Explicit `Fn`/`FnMut`/`FnOnce` calls and executing API / workspace calls.
                for ca in syn.callable.call_args[ca_start..]
                    .iter()
                    .take_while(|c| body.range.contains(c.at))
                {
                    if ctx.enclosing(body.doc, ca.at) != Some(body.def_idx)
                        || !is_live(ca.at, &active_closures)
                    {
                        continue;
                    }
                    if ca.method
                        && let Some(call) = call_at(syn, ca.at)
                        && matches!(call.name.as_str(), "call" | "call_mut" | "call_once")
                        && let Some(recv) = &ca.recv
                    {
                        let vals = eval_param_expr(
                            DocRef {
                                ctx,
                                doc: body.doc,
                                syn,
                            },
                            recv,
                            None,
                            &ParamEvalEnv {
                                local_vals,
                                local_tuple_vals,
                                closure_idx_by_at: &body.closure_by_at,
                                passthrough_params: &|f| {
                                    snapshot_ws.passthrough_params.get(&f).copied()
                                },
                            },
                            0,
                        );
                        apply_param_vals(
                            vals,
                            &mut found_params,
                            &mut active_closures,
                            &mut inner_changed,
                        );
                    }
                    for (arg_idx, arg_expr) in &ca.args {
                        let exec = matches!(
                            call_executes_arg(
                                DocRef {
                                    ctx,
                                    doc: body.doc,
                                    syn
                                },
                                found,
                                &snapshot_ws,
                                &doc_facts.discarded_lazy,
                                ca,
                                *arg_idx,
                                None,
                            ),
                            ArgExec::Confirmed { .. }
                        );
                        if exec {
                            let vals = eval_param_expr(
                                DocRef {
                                    ctx,
                                    doc: body.doc,
                                    syn,
                                },
                                arg_expr,
                                None,
                                &ParamEvalEnv {
                                    local_vals,
                                    local_tuple_vals,
                                    closure_idx_by_at: &body.closure_by_at,
                                    passthrough_params: &|f| {
                                        snapshot_ws.passthrough_params.get(&f).copied()
                                    },
                                },
                                0,
                            );
                            apply_param_vals(
                                vals,
                                &mut found_params,
                                &mut active_closures,
                                &mut inner_changed,
                            );
                        }
                    }
                }

                // 4. Returned callables when this function's return value is executed by callers.
                if snapshot_ws.return_executed_fns.contains(&body.def_idx) {
                    for (ret_at, ret_expr) in &facts.returns {
                        *facts_visited += 1;
                        if !is_live(*ret_at, &active_closures) {
                            continue;
                        }
                        let vals = eval_returned_param_expr(
                            DocRef {
                                ctx,
                                doc: body.doc,
                                syn,
                            },
                            ret_expr,
                            &ParamEvalEnv {
                                local_vals,
                                local_tuple_vals,
                                closure_idx_by_at: &body.closure_by_at,
                                passthrough_params: &|f| {
                                    snapshot_ws.passthrough_params.get(&f).copied()
                                },
                            },
                            0,
                        );
                        apply_param_vals(
                            vals,
                            &mut found_params,
                            &mut active_closures,
                            &mut inner_changed,
                        );
                    }
                }

                // 5. Writes to struct fields that are executed elsewhere in the workspace.
                if !snapshot_ws.executed_fields.is_empty() {
                    for &(fsym, at, value) in &facts.field_writes {
                        *facts_visited += 1;
                        if !is_live(at, &active_closures) {
                            continue;
                        }
                        if snapshot_ws.executed_fields.contains(fsym) {
                            let vals = eval_param_expr(
                                DocRef {
                                    ctx,
                                    doc: body.doc,
                                    syn,
                                },
                                value,
                                None,
                                &ParamEvalEnv {
                                    local_vals,
                                    local_tuple_vals,
                                    closure_idx_by_at: &body.closure_by_at,
                                    passthrough_params: &|f| {
                                        snapshot_ws.passthrough_params.get(&f).copied()
                                    },
                                },
                                0,
                            );
                            apply_param_vals(
                                vals,
                                &mut found_params,
                                &mut active_closures,
                                &mut inner_changed,
                            );
                        }
                    }
                }

                if !inner_changed {
                    break;
                }
            }

            // A stored field or a factory return becomes live only at an executed use site.
            for (at, usage, origins) in uses.into_iter().flatten() {
                if !is_live(*at, &active_closures) {
                    continue;
                }
                let executed = match usage {
                    OriginUse::Call => true,
                    OriginUse::Field(f) => snapshot_ws.executed_fields.contains(f),
                    OriginUse::Argument(ca, i) => matches!(
                        call_executes_arg(
                            DocRef {
                                ctx,
                                doc: body.doc,
                                syn
                            },
                            found,
                            &snapshot_ws,
                            &doc_facts.discarded_lazy,
                            ca,
                            *i,
                            None
                        ),
                        ArgExec::Confirmed { .. }
                    ),
                };
                if executed {
                    for origin in origins {
                        match origin {
                            OriginTag::Field(f) => changed |= executed_fields.insert(*f),
                            OriginTag::CallRet(f)
                                if !snapshot_ws.passthrough_params.contains_key(f) =>
                            {
                                changed |= return_executed_fns.insert(*f);
                            }
                            OriginTag::CallRet(_) => {}
                        }
                    }
                }
            }

            let mut closure_exec_args: HashMap<usize, HashSet<usize>> = HashMap::new();
            for slot in found_params.extract_if(|p| *p >= first_closure_slot) {
                let (closure, arg) = closure_param_slots[slot - first_closure_slot];
                closure_exec_args.entry(closure).or_default().insert(arg);
            }

            // Use only actual runners supplied at live call sites. Record their callback effects
            // separately, so executing one runner doesn't mark every caller's values as executed.
            for ca in syn.callable.call_args[ca_start..]
                .iter()
                .take_while(|c| body.range.contains(c.at))
            {
                if ctx.enclosing(body.doc, ca.at) != Some(body.def_idx)
                    || !is_live(ca.at, &active_closures)
                {
                    continue;
                }
                if let Some(raw) = ctx.symbol_at(body.doc, ca.at) {
                    let Some(callee) = ctx.resolve(raw, body.doc, ca.at) else {
                        continue;
                    };
                    for (arg_idx, arg_expr) in &ca.args {
                        let idx = call_arg_to_param(ca.method, has_self[callee], *arg_idx);
                        let actuals = eval_param_expr(
                            DocRef {
                                ctx,
                                doc: body.doc,
                                syn,
                            },
                            arg_expr,
                            None,
                            &ParamEvalEnv {
                                local_vals,
                                local_tuple_vals,
                                closure_idx_by_at: &body.closure_by_at,
                                passthrough_params: &|f| {
                                    snapshot_ws.passthrough_params.get(&f).copied()
                                },
                            },
                            0,
                        );
                        for actual in actuals {
                            let executed = match actual {
                                ParamVal::Closure(k) => closure_exec_args.get(&k),
                                ParamVal::Function(f) => snapshot_ws.exec_params.get(&f),
                                ParamVal::Param(p) => runner_exec_args.get(&(body.def_idx, p)),
                            };
                            if let Some(args) = executed.cloned() {
                                let entry = runner_exec_args.entry((callee, idx)).or_default();
                                for arg in args {
                                    changed |= entry.insert(arg);
                                }
                            }
                        }
                    }
                } else if !ca.method
                    && let Some(key) = local_key_at(ctx, body.doc, ca.at)
                    && let Some(runners) = local_vals.get(&key)
                {
                    for runner in runners {
                        if let ParamVal::Param(p) = runner
                            && let Some(args) = runner_exec_args.get(&(body.def_idx, *p))
                        {
                            local_exec_args.extend(args.iter().map(|&arg| (body.doc, ca.at, arg)));
                        }
                    }
                }
            }

            if !found_params.is_empty() {
                // If a function executes its parameter, it is not a dormant passthrough.
                if let Some(&pass_arg) = passthrough_params.get(&body.def_idx) {
                    let pass_p =
                        call_arg_to_param(has_self[body.def_idx], has_self[body.def_idx], pass_arg);
                    if found_params.contains(&pass_p) {
                        passthrough_params.remove(&body.def_idx);
                    }
                }
                let entry = exec_params.entry(body.def_idx).or_default();
                for p in found_params {
                    changed |= entry.insert(p);
                }
            }
        }

        // Propagate impl `exec_params` up to their workspace trait method.
        for (&(tr, m), list) in impls {
            for &imp in list {
                if let Some(ps) = exec_params.get(&imp) {
                    let entry = trait_exec_params.entry((tr, m)).or_default();
                    for &p in ps {
                        changed |= entry.insert(p);
                    }
                }
            }
        }

        if !changed {
            break;
        }
    }

    WorkspaceParamSummary {
        exec_params,
        local_exec_args,
        passthrough_params,
        has_self,
        trait_exec_params,
        executed_fields,
        return_executed_fns,
    }
}
