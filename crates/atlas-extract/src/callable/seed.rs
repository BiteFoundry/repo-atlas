use super::*;

pub(super) struct FnBody<'a> {
    pub(super) def_idx: usize,
    pub(super) doc: usize,
    pub(super) range: Range,
    pub(super) closures: Vec<ClosureInfo>,
    pub(super) closure_by_at: HashMap<Pos, usize>,
    pub(super) analyze_params: bool,
    pub(super) param_count: usize,
    pub(super) param_syms: Vec<(usize, LocalKey<'a>)>,
}

pub(super) fn seed_workspace_params<'a>(
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    impls: &crate::TraitImpls<'a>,
    facts: &[DocumentFacts<'_>],
    facts_visited: &mut usize,
) -> (Vec<FnBody<'a>>, WorkspaceParamSummary<'a>) {
    let (bodies, has_self) = workspace_bodies(ctx, skip_doc, facts, facts_visited);
    let return_executed_fns = called_factories(ctx, skip_doc);
    let passthrough_params = seed_passthroughs(ctx, &bodies, &has_self, facts, facts_visited);
    let trait_exec_params = trait_callbacks(ctx, impls);
    (
        bodies,
        WorkspaceParamSummary {
            exec_params: HashMap::new(),
            local_exec_args: HashSet::new(),
            passthrough_params,
            has_self,
            trait_exec_params,
            executed_fields: HashSet::new(),
            return_executed_fns,
        },
    )
}

fn workspace_bodies<'a>(
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    facts: &[DocumentFacts<'_>],
    facts_visited: &mut usize,
) -> (Vec<FnBody<'a>>, Vec<bool>) {
    let empty = FnFacts::default();
    let mut has_self = vec![false; ctx.defs.len()];
    let mut bodies: Vec<FnBody<'_>> = Vec::new();

    for (i, def) in ctx.defs.iter().enumerate() {
        let doc = def.doc;
        if skip_doc[doc] {
            continue;
        }
        let Some(syn) = ctx.syntax[doc].as_ref() else {
            continue;
        };
        let Some(sig) = syn.fn_sig_at(def.at) else {
            continue;
        };
        has_self[i] = sig.inputs.first().is_some_and(|inp| inp.is_self);
        let param_syms = sig
            .inputs
            .iter()
            .enumerate()
            .filter_map(|(p_idx, inp)| {
                if inp.is_self {
                    return None;
                }
                Some((p_idx, local_key_at(ctx, doc, inp.at?)?))
            })
            .collect::<Vec<_>>();
        let range = def.range;
        let calls = &syn.callable.call_args;
        let call_start = calls.partition_point(|c| c.at < range.start);
        let facts = facts[doc].by_fn.get(&i).unwrap_or(&empty);
        let analyze_params = !param_syms.is_empty()
            || calls[call_start..]
                .iter()
                .take_while(|c| range.contains(c.at))
                .any(|c| {
                    ctx.symbol_at(doc, c.at)
                        .is_some_and(|raw| ctx.resolve(raw, doc, c.at).is_some())
                });
        *facts_visited += facts.closures.len();
        let closures = facts
            .closures
            .iter()
            .map(|&cl| cl.clone())
            .collect::<Vec<_>>();
        let closure_by_at: HashMap<Pos, usize> = closures
            .iter()
            .enumerate()
            .map(|(k, cl)| (cl.at, k))
            .collect();
        bodies.push(FnBody {
            def_idx: i,
            doc,
            range,
            closures,
            closure_by_at,
            analyze_params,
            param_count: sig.inputs.len(),
            param_syms,
        });
    }
    (bodies, has_self)
}

fn called_factories(ctx: &Ctx<'_>, skip_doc: &[bool]) -> HashSet<usize> {
    let mut return_executed_fns: HashSet<usize> = HashSet::new();

    // Seed `return_executed_fns` for workspace functions that explicitly return a callback
    // factory type (`Box<dyn Fn...>`, `*Sink`, `fn(...)`) and are called somewhere in the
    // workspace (e.g. `AssembledRuntime::start_gated_inner`, `AppRuntime::start`).
    let mut called_workspace_fns: HashSet<usize> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
        for r in &d.refs {
            if let Some(callee) = ctx.resolve(&r.symbol, di, r.at)
                && is_direct_call_head(syn, r.at, &r.symbol)
            {
                called_workspace_fns.insert(callee);
            }
        }
    }
    for i in called_workspace_fns {
        let def = &ctx.defs[i];
        if let Some(sig) = ctx
            .ix
            .symbols
            .get(&def.symbol)
            .and_then(|info| info.sig.as_deref())
            && sig_returns_callback_factory(sig)
        {
            return_executed_fns.insert(i);
        }
    }
    return_executed_fns
}

fn seed_passthroughs<'a>(
    ctx: &'a Ctx<'a>,
    bodies: &[FnBody<'a>],
    has_self: &[bool],
    facts: &[DocumentFacts<'_>],
    facts_visited: &mut usize,
) -> HashMap<usize, usize> {
    let empty = FnFacts::default();
    let mut passthrough_params: HashMap<usize, usize> = HashMap::new();
    // Seed passthrough functions (`fn pass_only<F>(job: F) -> F { job }`).
    for body in bodies.iter().filter(|b| !b.param_syms.is_empty()) {
        let doc_facts = &facts[body.doc];
        let facts = doc_facts.by_fn.get(&body.def_idx).unwrap_or(&empty);
        let Some(syn) = ctx.syntax[body.doc].as_ref() else {
            continue;
        };
        let local_vals = passthrough_aliases(
            DocRef {
                ctx,
                doc: body.doc,
                syn,
            },
            body,
            facts,
            &passthrough_params,
            facts_visited,
        );
        let returned_params = returned_parameters(ctx, syn, body, &local_vals);
        if returned_params.len() == 1 {
            let p_idx = *returned_params.iter().next().expect("one");
            let arg_idx = if has_self[body.def_idx] {
                p_idx.checked_sub(1)
            } else {
                Some(p_idx)
            };
            if let Some(arg_idx) = arg_idx {
                passthrough_params.insert(body.def_idx, arg_idx);
            }
        }
    }
    passthrough_params
}

fn passthrough_aliases<'a>(
    d: DocRef<'a>,
    body: &FnBody<'a>,
    facts: &FnFacts<'_>,
    passthrough_params: &HashMap<usize, usize>,
    facts_visited: &mut usize,
) -> HashMap<LocalKey<'a>, BTreeSet<ParamVal>> {
    let ctx = d.ctx;
    let mut local_vals: HashMap<LocalKey<'_>, BTreeSet<ParamVal>> = HashMap::new();
    for (p_idx, sym) in &body.param_syms {
        local_vals
            .entry(sym.clone())
            .or_default()
            .insert(ParamVal::Param(*p_idx));
    }
    // Simple local aliases for passthrough return detection.
    for _ in 0..4 {
        let mut changed = false;
        for b in &facts.binds {
            *facts_visited += 1;
            if let BindPat::Single(p) = &b.pat
                && let Some(lsym) = local_key_at(ctx, body.doc, *p)
            {
                let empty_tuples = HashMap::new();
                let vals = eval_param_expr(
                    d,
                    &b.init,
                    None,
                    &ParamEvalEnv {
                        local_vals: &local_vals,
                        local_tuple_vals: &empty_tuples,
                        closure_idx_by_at: &body.closure_by_at,
                        passthrough_params: &|f| passthrough_params.get(&f).copied(),
                    },
                    0,
                );
                if !vals.is_empty() {
                    let entry = local_vals.entry(lsym).or_default();
                    for v in vals {
                        changed |= entry.insert(v);
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    local_vals
}

fn returned_parameters<'a>(
    ctx: &'a Ctx<'a>,
    syn: &Syntax,
    body: &FnBody<'a>,
    local_vals: &HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
) -> BTreeSet<usize> {
    let mut returned_params = BTreeSet::new();
    for (ret_at, ret_shape) in &syn.returns {
        if !body.range.contains(*ret_at) || ctx.enclosing(body.doc, *ret_at) != Some(body.def_idx) {
            continue;
        }
        if let crate::syntax::Shape::Local(p) = ret_shape
            && let Some(lsym) = local_key_at(ctx, body.doc, *p)
            && let Some(vals) = local_vals.get(&lsym)
        {
            for v in vals {
                if let ParamVal::Param(p_idx) = v {
                    returned_params.insert(*p_idx);
                }
            }
        }
    }
    returned_params
}

fn trait_callbacks<'a>(
    ctx: &Ctx<'a>,
    impls: &crate::TraitImpls<'a>,
) -> HashMap<(&'a str, &'a str), HashSet<usize>> {
    let mut trait_exec_params: HashMap<(&'a str, &'a str), HashSet<usize>> = HashMap::new();
    // Seed trait_exec_params from trait method SCIP signatures (for traits with dyn/Fn params
    // whose impls may not all be in scope).
    for (&(tr, m), list) in impls {
        for &imp in list {
            let doc = ctx.defs[imp].doc;
            if let Some(syn) = ctx.syntax[doc].as_ref()
                && let Some(sig) = syn.fn_sig_at(ctx.defs[imp].at)
                && let Some(raw_sig) = ctx
                    .ix
                    .symbols
                    .get(&ctx.defs[imp].symbol)
                    .and_then(|info| info.sig.as_deref())
            {
                let imp_has_self = sig.inputs.first().is_some_and(|i| i.is_self);
                let non_self = sig.inputs.len().saturating_sub(usize::from(imp_has_self));
                for arg_idx in 0..non_self {
                    if sig_param_is_callable(raw_sig, imp_has_self, arg_idx) {
                        let p_idx = call_arg_to_param(imp_has_self, imp_has_self, arg_idx);
                        trait_exec_params.entry((tr, m)).or_default().insert(p_idx);
                    }
                }
            }
        }
    }
    trait_exec_params
}
