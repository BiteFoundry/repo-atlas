use super::*;

#[derive(Default)]
pub(super) struct DocumentEvidence {
    pub(super) facts_visited: usize,
    pub(super) active_refs: HashSet<Pos>,
    pub(super) spawn_refs: HashSet<Pos>,
    pub(super) inferred_refs: HashMap<Pos, String>,
    pub(super) closures: Vec<(usize, Range, ClosureExecution)>,
    pub(super) hof_fn_args: HashSet<(usize, usize, usize)>,
}

/// Runs per-function execution evidence analysis for one document.
pub(super) fn analyze_document(
    ctx: &Ctx<'_>,
    members: &HashSet<&str>,
    doc: usize,
    impls: &crate::TraitImpls<'_>,
    found: &adapters::Found,
    ws: &WorkspaceParamSummary<'_>,
    doc_facts: &DocumentFacts<'_>,
) -> DocumentEvidence {
    let mut evidence = DocumentEvidence::default();
    let Some(syn) = ctx.syntax[doc].as_ref() else {
        return evidence;
    };
    let empty = FnFacts::default();
    let discarded_lazy = &doc_facts.discarded_lazy;
    let dref = DocRef { ctx, doc, syn };
    for &from in &ctx.per_doc[doc] {
        let range = ctx.defs[from].range;
        let facts = doc_facts.by_fn.get(&from).unwrap_or(&empty);
        let closures = &facts.closures;
        let macro_closures = &facts.macro_closures;
        evidence.facts_visited += closures.len() + macro_closures.len();
        let closure_by_at: HashMap<Pos, usize> = closures
            .iter()
            .enumerate()
            .map(|(k, cl)| (cl.at, k))
            .collect();

        // 1. Local callable value propagation within `from`.
        let (local_vals, local_field_vals) = propagate_local_callables(
            dref,
            from,
            facts,
            &closure_by_at,
            &ws.passthrough_params,
            &mut evidence.facts_visited,
        );
        let env = CallableEvalEnv {
            local_vals: &local_vals,
            local_field_vals: &local_field_vals,
            closure_by_at: &closure_by_at,
            passthrough_params: &ws.passthrough_params,
        };

        let call_start = syn.calls.partition_point(|c| c.at < range.start);
        let ca_start = syn
            .callable
            .call_args
            .partition_point(|c| c.at < range.start);
        let body = BodyEvidence {
            dref,
            from,
            range,
            facts,
            env,
            members,
            found,
            ws,
            discarded_lazy,
            impls,
            call_start,
            ca_start,
        };
        let st = body.activate(&mut evidence);
        body.record_closures(&st, &mut evidence);
        body.record_refs(&st, &mut evidence);
    }

    evidence
}

#[derive(Default)]
struct ActState {
    active_closures: HashSet<usize>,
    spawned_closures: HashSet<usize>,
    inferred_closures: HashMap<usize, String>,
    active_macro_closures: HashSet<usize>,
    spawned_macro_closures: HashSet<usize>,
    inferred_macro_closures: HashMap<usize, String>,
    active_fn_refs: HashSet<Pos>,
    spawned_fn_refs: HashSet<Pos>,
    inferred_fn_refs: HashMap<Pos, String>,
}
fn apply_callable_vals(
    vals: BTreeSet<CallableVal>,
    spawned: bool,
    inferred_via: Option<&str>,
    st: &mut ActState,
    changed: &mut bool,
) {
    for v in vals {
        if let Some(via) = inferred_via {
            match v {
                CallableVal::FnRef(pos) => {
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        st.inferred_fn_refs.entry(pos)
                    {
                        e.insert(via.to_string());
                        *changed = true;
                    }
                }
                CallableVal::Closure(k) => {
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        st.inferred_closures.entry(k)
                    {
                        e.insert(via.to_string());
                        *changed = true;
                    }
                }
            }
        } else {
            match v {
                CallableVal::FnRef(pos) => {
                    *changed |= st.active_fn_refs.insert(pos);
                    if spawned {
                        *changed |= st.spawned_fn_refs.insert(pos);
                    }
                }
                CallableVal::Closure(k) => {
                    *changed |= st.active_closures.insert(k);
                    if spawned {
                        *changed |= st.spawned_closures.insert(k);
                    }
                }
            }
        }
    }
}

struct BodyEvidence<'e, 'a> {
    dref: DocRef<'a>,
    from: usize,
    range: Range,
    facts: &'e FnFacts<'e>,
    env: CallableEvalEnv<'e, 'a>,
    members: &'e HashSet<&'e str>,
    found: &'e adapters::Found,
    ws: &'e WorkspaceParamSummary<'e>,
    discarded_lazy: &'e HashSet<Pos>,
    impls: &'e crate::TraitImpls<'e>,
    call_start: usize,
    ca_start: usize,
}

impl BodyEvidence<'_, '_> {
    fn is_live(&self, pos: Pos, st: &ActState) -> bool {
        let closures = &self.facts.closures;
        let macro_closures = &self.facts.macro_closures;
        closures.iter().enumerate().all(|(k, cl)| {
            !cl.body.contains(pos)
                || st.active_closures.contains(&k)
                || st.inferred_closures.contains_key(&k)
        }) && macro_closures.iter().enumerate().all(|(k, mc)| {
            !mc.range.contains(pos)
                || st.active_macro_closures.contains(&k)
                || st.inferred_macro_closures.contains_key(&k)
        })
    }

    fn inferred_ctx(&self, pos: Pos, st: &ActState) -> Option<String> {
        let closures = &self.facts.closures;
        let macro_closures = &self.facts.macro_closures;
        closures
            .iter()
            .enumerate()
            .rfind(|(k, cl)| cl.body.contains(pos) && !st.active_closures.contains(k))
            .and_then(|(k, _)| st.inferred_closures.get(&k).cloned())
            .or_else(|| {
                macro_closures
                    .iter()
                    .enumerate()
                    .rfind(|(k, mc)| {
                        mc.range.contains(pos) && !st.active_macro_closures.contains(k)
                    })
                    .and_then(|(k, _)| st.inferred_macro_closures.get(&k).cloned())
            })
    }

    fn is_spawn_ctx(&self, pos: Pos, st: &ActState) -> bool {
        let closures = &self.facts.closures;
        let macro_closures = &self.facts.macro_closures;
        self.found.spawn[self.dref.doc]
            .iter()
            .any(|r| r.contains(pos))
            || closures
                .iter()
                .enumerate()
                .any(|(k, cl)| cl.body.contains(pos) && st.spawned_closures.contains(&k))
            || macro_closures
                .iter()
                .enumerate()
                .any(|(k, mc)| mc.range.contains(pos) && st.spawned_macro_closures.contains(&k))
    }

    fn activate(&self, evidence: &mut DocumentEvidence) -> ActState {
        // 2. Top-down activation fixed point for closures and callable values inside `from`.
        let mut st = ActState::default();
        for _ in 0..32 {
            let mut changed = self.direct_calls(&mut st);
            changed |= self.indirect_calls(&mut st, evidence);
            changed |= self.call_arguments(&mut st, evidence);
            changed |= self.macro_closures(&mut st, evidence);
            changed |= self.macro_callbacks(&mut st, evidence);
            changed |= self.returns_and_fields(&mut st, evidence);
            if !changed {
                break;
            }
        }
        st
    }

    fn direct_calls(&self, st: &mut ActState) -> bool {
        let DocRef { ctx, doc, syn } = self.dref;
        let mut changed = false;
        // 2a. Local variable direct calls (`f()`), including calls inside macro invocations
        // (`vec![row_val_style(...)]`).
        let calls = syn.calls[self.call_start..]
            .iter()
            .take_while(|c| self.range.contains(c.at))
            .filter(|c| {
                ctx.enclosing(doc, c.at) == Some(self.from) && !c.method && c.qual.is_none()
            })
            .map(|c| c.at);
        for at in calls.chain(self.facts.local_calls.iter().copied()) {
            if !self.is_live(at, st) {
                continue;
            }
            if ctx.symbol_at(doc, at).is_none()
                && let Some(lsym) = local_key_at(ctx, doc, at)
                && let Some(vals) = self.env.local_vals.get(&lsym)
            {
                let sp = self.is_spawn_ctx(at, st);
                let inf = self.inferred_ctx(at, st);
                apply_callable_vals(vals.clone(), sp, inf.as_deref(), st, &mut changed);
            }
        }
        changed
    }

    fn indirect_calls(&self, st: &mut ActState, evidence: &mut DocumentEvidence) -> bool {
        let mut changed = false;

        // 2b. Indirect calls (`(|| body())()`, `black_box(f)()`, `(*f)()`, `(s.cb)()`).
        for ic in &self.facts.indirect_calls {
            evidence.facts_visited += 1;
            if !self.is_live(ic.at, st) {
                continue;
            }
            let vals = eval_callable_expr(self.dref, &ic.callee, None, &self.env, 0);
            let sp = self.is_spawn_ctx(ic.at, st);
            let inf = self.inferred_ctx(ic.at, st);
            apply_callable_vals(vals, sp, inf.as_deref(), st, &mut changed);
        }
        changed
    }

    fn call_arguments(&self, st: &mut ActState, evidence: &mut DocumentEvidence) -> bool {
        let DocRef { ctx, doc, syn } = self.dref;
        let mut changed = false;
        // 2c. Explicit `Fn`/`FnMut`/`FnOnce` calls, external receiver methods, and executing
        // API / workspace / spawn calls.
        for ca in syn.callable.call_args[self.ca_start..]
            .iter()
            .take_while(|c| self.range.contains(c.at))
        {
            if ctx.enclosing(doc, ca.at) != Some(self.from) || !self.is_live(ca.at, st) {
                continue;
            }
            let base_spawn = self.is_spawn_ctx(ca.at, st);
            let base_inf = self.inferred_ctx(ca.at, st);
            changed |= self.receiver(ca, st, base_spawn, base_inf.as_deref());
            changed |= self.arguments(ca, st, evidence, base_spawn, base_inf.as_deref());
        }
        changed
    }

    fn receiver(
        &self,
        ca: &CallArgs,
        st: &mut ActState,
        base_spawn: bool,
        base_inf: Option<&str>,
    ) -> bool {
        let DocRef { ctx, doc, syn } = self.dref;
        let mut changed = false;
        if ca.method
            && let Some(recv) = &ca.recv
        {
            let confirmed_recv = call_at(syn, ca.at)
                .is_some_and(|c| matches!(c.name.as_str(), "call" | "call_mut" | "call_once"));
            let inferred_recv = if confirmed_recv {
                None
            } else {
                ctx.symbol_at(doc, ca.at)
                    .filter(|raw| {
                        ctx.resolve(raw, doc, ca.at).is_none() && !ctx.ix.is_trait_method(raw)
                    })
                    .and_then(|raw| external_inferred_callback_via(raw, self.members))
            };
            if confirmed_recv || inferred_recv.is_some() {
                let vals = eval_callable_expr(self.dref, recv, None, &self.env, 0);
                let via = inferred_recv.as_deref().or(base_inf);
                apply_callable_vals(vals, base_spawn, via, st, &mut changed);
            }
        }
        changed
    }

    fn arguments(
        &self,
        ca: &CallArgs,
        st: &mut ActState,
        evidence: &mut DocumentEvidence,
        base_spawn: bool,
        base_inf: Option<&str>,
    ) -> bool {
        let DocRef { ctx, doc, .. } = self.dref;
        let mut changed = false;
        for (arg_idx, arg_expr) in &ca.args {
            let arg_exec = call_executes_arg(
                self.dref,
                self.found,
                self.ws,
                self.discarded_lazy,
                ca,
                *arg_idx,
                Some(self.members),
            );
            let confirmed = matches!(arg_exec, ArgExec::Confirmed { .. });
            let (arg_spawn, arg_inf) = match arg_exec {
                ArgExec::None if self.ws.local_exec_args.contains(&(doc, ca.at, *arg_idx)) => {
                    (false, None)
                }
                ArgExec::None => continue,
                ArgExec::Confirmed { spawn } => (spawn, None),
                ArgExec::Inferred(via) => (false, Some(via)),
            };
            let vals = eval_callable_expr(self.dref, arg_expr, None, &self.env, 0);
            if confirmed {
                self.record_hof(ca, &vals, evidence);
            }
            let via = arg_inf.as_deref().or(base_inf);
            // Mark `spawn_refs` only for direct spawn calls or already-spawned
            // contexts so we preserve `adapters::spawn_wrappers` boundaries cleanly.
            let sp = base_spawn || arg_spawn || is_direct_spawn_call(ctx, doc, ca.at);
            apply_callable_vals(vals, sp, via, st, &mut changed);
        }
        changed
    }

    fn record_hof(
        &self,
        ca: &CallArgs,
        vals: &BTreeSet<CallableVal>,
        evidence: &mut DocumentEvidence,
    ) {
        let DocRef { ctx, doc, .. } = self.dref;
        if let Some(hof) = ctx
            .symbol_at(doc, ca.at)
            .and_then(|raw| ctx.resolve(raw, doc, ca.at))
        {
            for val in vals {
                if let CallableVal::FnRef(pos) = *val
                    && let Some(target) = ctx
                        .symbol_at(doc, pos)
                        .and_then(|raw| ctx.resolve(raw, doc, pos))
                {
                    evidence.hof_fn_args.insert((self.from, hof, target));
                }
            }
        }
    }

    fn outer_live(&self, k: usize, mc: &MacroClosure, st: &ActState) -> bool {
        let closures = &self.facts.closures;
        let macro_closures = &self.facts.macro_closures;
        // Check enclosing AST closures (and strictly enclosing macro closures).
        closures.iter().enumerate().all(|(ci, cl)| {
            !cl.body.contains(mc.range.start)
                || st.active_closures.contains(&ci)
                || st.inferred_closures.contains_key(&ci)
        }) && macro_closures.iter().enumerate().all(|(mk, omc)| {
            mk == k
                || !(omc.range.start <= mc.range.start && mc.range.end <= omc.range.end)
                || st.active_macro_closures.contains(&mk)
                || st.inferred_macro_closures.contains_key(&mk)
        })
    }

    fn macro_closures(&self, st: &mut ActState, evidence: &mut DocumentEvidence) -> bool {
        let DocRef { ctx, doc, .. } = self.dref;
        let macro_closures = &self.facts.macro_closures;
        let mut changed = false;
        // 2d. Closures inside macro invocations.
        for (k, mc) in macro_closures.iter().enumerate() {
            evidence.facts_visited += 1;
            if st.active_macro_closures.contains(&k) {
                continue;
            }
            if !self.outer_live(k, mc, st) {
                continue;
            }
            let outer_inf = self.inferred_ctx(mc.range.start, st);
            let (exec, sp) = if mc.immediately_called {
                (true, false)
            } else if let Some(callee_at) = mc.arg_of {
                macro_callee_executes(ctx, doc, callee_at, self.impls, self.ws)
            } else {
                (false, false)
            };
            if exec {
                if let Some(via) = outer_inf {
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        st.inferred_macro_closures.entry(k)
                    {
                        e.insert(via);
                        changed = true;
                    }
                } else {
                    changed |= st.active_macro_closures.insert(k);
                    if sp || self.is_spawn_ctx(mc.range.start, st) {
                        changed |= st.spawned_macro_closures.insert(k);
                    }
                }
            }
        }
        changed
    }

    fn macro_callbacks(&self, st: &mut ActState, evidence: &mut DocumentEvidence) -> bool {
        let mut changed = false;
        let DocRef { ctx, doc, .. } = self.dref;
        // 2e. Callback function refs passed to executing calls inside macros.
        for &&(callee_at, arg_pos) in &self.facts.macro_callbacks {
            evidence.facts_visited += 1;
            if !self.is_live(callee_at, st) {
                continue;
            }
            let (exec, sp) = macro_callee_executes(ctx, doc, callee_at, self.impls, self.ws);
            if exec {
                let sp = sp || self.is_spawn_ctx(callee_at, st);
                let inf = self.inferred_ctx(callee_at, st);
                if let Some(lsym) = local_key_at(ctx, doc, arg_pos)
                    && let Some(vals) = self.env.local_vals.get(&lsym)
                {
                    apply_callable_vals(vals.clone(), sp, inf.as_deref(), st, &mut changed);
                } else if is_fn_ref(ctx, doc, arg_pos) {
                    apply_callable_vals(
                        BTreeSet::from([CallableVal::FnRef(arg_pos)]),
                        sp,
                        inf.as_deref(),
                        st,
                        &mut changed,
                    );
                }
            }
        }
        changed
    }

    fn returns_and_fields(&self, st: &mut ActState, evidence: &mut DocumentEvidence) -> bool {
        let mut changed = false;

        // 2f. Returned callables when `from`'s return value is executed by callers.
        if self.ws.return_executed_fns.contains(&self.from) {
            for (ret_at, ret_expr) in &self.facts.returns {
                evidence.facts_visited += 1;
                if !self.is_live(*ret_at, st) {
                    continue;
                }
                let vals = eval_returned_callable_expr(self.dref, ret_expr, &self.env, 0);
                let sp = self.is_spawn_ctx(*ret_at, st);
                let inf = self.inferred_ctx(*ret_at, st);
                apply_callable_vals(vals, sp, inf.as_deref(), st, &mut changed);
            }
        }

        // 2g. Struct field writes / assignments to fields executed elsewhere in the workspace.
        if !self.ws.executed_fields.is_empty() {
            for &(fsym, at, value) in &self.facts.field_writes {
                evidence.facts_visited += 1;
                if !self.is_live(at, st) {
                    continue;
                }
                if self.ws.executed_fields.contains(fsym) {
                    let vals = eval_callable_expr(self.dref, value, None, &self.env, 0);
                    let sp = self.is_spawn_ctx(at, st);
                    let inf = self.inferred_ctx(at, st);
                    apply_callable_vals(vals, sp, inf.as_deref(), st, &mut changed);
                }
            }
        }
        changed
    }

    fn record_closures(&self, st: &ActState, evidence: &mut DocumentEvidence) {
        let DocRef { ctx, doc, syn } = self.dref;
        let closures = &self.facts.closures;
        let macro_closures = &self.facts.macro_closures;
        // Track closures passed to discarded adapters even inside dormant bodies.
        let mut discarded_closures = HashSet::new();
        for ca in syn.callable.call_args[self.ca_start..]
            .iter()
            .take_while(|c| self.range.contains(c.at))
            .filter(|ca| {
                self.discarded_lazy.contains(&ca.at) && ctx.enclosing(doc, ca.at) == Some(self.from)
            })
        {
            for (_, arg) in &ca.args {
                let vals = eval_callable_expr(self.dref, arg, None, &self.env, 0);
                discarded_closures.extend(vals.into_iter().filter_map(|val| match val {
                    CallableVal::Closure(k) => Some(k),
                    CallableVal::FnRef(_) => None,
                }));
            }
        }

        // Like is_live and inferred_ctx, skip active closures and consider enclosing ones.
        let closures = closures.iter().enumerate().map(|(k, cl)| {
            (
                cl.range,
                st.active_closures.contains(&k),
                st.inferred_closures.contains_key(&k),
                discarded_closures.contains(&k),
            )
        });
        let macro_closures = macro_closures.iter().enumerate().map(|(k, cl)| {
            (
                cl.range,
                st.active_macro_closures.contains(&k),
                st.inferred_macro_closures.contains_key(&k),
                false,
            )
        });
        for (range, active, inferred, discarded) in closures.chain(macro_closures) {
            if !active {
                let execution = if inferred {
                    ClosureExecution::Inferred
                } else if discarded {
                    ClosureExecution::Discarded
                } else {
                    ClosureExecution::Dormant
                };
                evidence.closures.push((self.from, range, execution));
            }
        }
    }
    fn record_refs(&self, st: &ActState, evidence: &mut DocumentEvidence) {
        let DocRef { ctx, doc, syn } = self.dref;
        let d = &ctx.ix.documents[doc];
        // 3. Record all executed references inside `from`.
        let ref_start = d.refs.partition_point(|r| r.at < self.range.start);
        for r in d.refs[ref_start..]
            .iter()
            .take_while(|r| self.range.contains(r.at))
        {
            if ctx.enclosing(doc, r.at) != Some(self.from) || !self.is_live(r.at, st) {
                continue;
            }
            let is_direct_head = is_direct_call_head(syn, r.at, &r.symbol);
            let ctx_via = self.inferred_ctx(r.at, st);
            let confirmed_fn = is_direct_head || st.active_fn_refs.contains(&r.at);
            if confirmed_fn && ctx_via.is_none() {
                evidence.active_refs.insert(r.at);
                if st.spawned_fn_refs.contains(&r.at) || self.is_spawn_ctx(r.at, st) {
                    evidence.spawn_refs.insert(r.at);
                }
            } else if let Some(via) = if confirmed_fn {
                ctx_via
            } else {
                ctx_via.or_else(|| st.inferred_fn_refs.get(&r.at).cloned())
            } {
                evidence.active_refs.insert(r.at);
                evidence.inferred_refs.insert(r.at, via);
            }
        }
    }
}
