use super::*;

/// The keys read from the round-start snapshot. A factory return and a runner slot
/// are consumed only by their owning body, so they can wake that definition directly.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SummaryRead<'a> {
    Function(usize),
    Trait(usize),
    Field(&'a str),
    Passthrough(usize),
}

#[derive(Default)]
struct Consumers<'a>(HashMap<SummaryRead<'a>, HashSet<usize>>);

impl<'a> Consumers<'a> {
    fn record(&mut self, key: SummaryRead<'a>, body: usize) {
        self.0.entry(key).or_default().insert(body);
    }

    fn wake(&self, key: SummaryRead<'a>, pending: &mut [bool]) {
        if let Some(bodies) = self.0.get(&key) {
            for &body in bodies {
                pending[body] = true;
            }
        }
    }
}

struct Propagation<'a, 'u> {
    summary: WorkspaceParamSummary<'a>,
    runner_exec_args: HashMap<(usize, usize), HashSet<usize>>,
    trait_ids: HashMap<(&'a str, &'a str), usize>,
    consumers: Consumers<'u>,
    pending: Vec<bool>,
    next: Vec<bool>,
    changed: bool,
    changed_keys: HashSet<SummaryRead<'u>>,
}

impl<'a: 'u, 'u> Propagation<'a, 'u> {
    fn new(seed: WorkspaceParamSummary<'a>, impls: &crate::TraitImpls<'a>) -> Self {
        Self {
            pending: vec![true; seed.has_self.len()],
            next: vec![false; seed.has_self.len()],
            summary: seed,
            runner_exec_args: HashMap::new(),
            trait_ids: impls.keys().copied().zip(0..).collect(),
            consumers: Consumers::default(),
            changed: false,
            changed_keys: HashSet::new(),
        }
    }

    fn snapshot(&self) -> WorkspaceParamSummary<'a> {
        WorkspaceParamSummary {
            exec_params: self.summary.exec_params.clone(),
            local_exec_args: HashSet::new(),
            passthrough_params: self.summary.passthrough_params.clone(),
            has_self: self.summary.has_self.clone(),
            trait_exec_params: self.summary.trait_exec_params.clone(),
            executed_fields: self.summary.executed_fields.clone(),
            return_executed_fns: self.summary.return_executed_fns.clone(),
        }
    }

    fn advance(&mut self, impls: &crate::TraitImpls<'a>) -> bool {
        // Propagate impl `exec_params` up to their workspace trait method.
        for (&(tr, m), list) in impls {
            for &imp in list {
                if let Some(ps) = self.summary.exec_params.get(&imp) {
                    let entry = self.summary.trait_exec_params.entry((tr, m)).or_default();
                    for &p in ps {
                        if entry.insert(p) {
                            self.changed = true;
                            self.changed_keys
                                .insert(SummaryRead::Trait(self.trait_ids[&(tr, m)]));
                        }
                    }
                }
            }
        }

        if !self.changed {
            return false;
        }
        for key in self.changed_keys.drain() {
            self.consumers.wake(key, &mut self.next);
        }
        std::mem::swap(&mut self.pending, &mut self.next);
        self.next.fill(false);
        self.changed = false;
        true
    }

    fn record_params(&mut self, body: &FnBody<'_>, found_params: HashSet<usize>) {
        if !found_params.is_empty() {
            // If a function executes its parameter, it is not a dormant passthrough.
            if let Some(&pass_arg) = self.summary.passthrough_params.get(&body.def_idx) {
                let pass_p = call_arg_to_param(
                    self.summary.has_self[body.def_idx],
                    self.summary.has_self[body.def_idx],
                    pass_arg,
                );
                if found_params.contains(&pass_p) {
                    self.summary.passthrough_params.remove(&body.def_idx);
                    self.changed_keys
                        .insert(SummaryRead::Passthrough(body.def_idx));
                }
            }
            let entry = self.summary.exec_params.entry(body.def_idx).or_default();
            for p in found_params {
                if entry.insert(p) {
                    self.changed = true;
                    self.changed_keys
                        .insert(SummaryRead::Function(body.def_idx));
                }
            }
        }
    }

    fn record_origin(&mut self, origin: &OriginTag<'a>, snapshot_ws: &WorkspaceParamSummary<'a>) {
        match origin {
            OriginTag::Field(f) => {
                if self.summary.executed_fields.insert(*f) {
                    self.changed = true;
                    self.changed_keys.insert(SummaryRead::Field(f));
                }
            }
            OriginTag::CallRet(f) if !snapshot_ws.passthrough_params.contains_key(f) => {
                if self.summary.return_executed_fns.insert(*f) {
                    self.changed = true;
                    self.next[*f] = true;
                }
            }
            OriginTag::CallRet(_) => {}
        }
    }

    fn record_callee(
        &mut self,
        ctx: &Ctx<'_>,
        body: &FnBody<'_>,
        raw: Option<&str>,
        callee: Option<usize>,
    ) {
        if let Some(callee) = callee {
            self.consumers
                .record(SummaryRead::Function(callee), body.def_idx);
        }
        if let Some(raw) = raw
            && ctx.ix.is_trait_method(raw)
            && let Some(sym) = Symbol::parse(raw)
            && let Some(key) = trait_key(raw, &sym)
            && let Some(&id) = self.trait_ids.get(&key)
        {
            self.consumers.record(SummaryRead::Trait(id), body.def_idx);
        }
    }

    fn forward_runner(
        &mut self,
        body: &FnBody<'_>,
        callee: usize,
        idx: usize,
        actual: ParamVal,
        closure_exec_args: &HashMap<usize, HashSet<usize>>,
        snapshot_ws: &WorkspaceParamSummary<'a>,
    ) {
        let executed = match actual {
            ParamVal::Closure(k) => closure_exec_args.get(&k),
            ParamVal::Function(f) => {
                self.consumers
                    .record(SummaryRead::Function(f), body.def_idx);
                snapshot_ws.exec_params.get(&f)
            }
            ParamVal::Param(p) => self.runner_exec_args.get(&(body.def_idx, p)),
        };
        if let Some(args) = executed.cloned() {
            let entry = self.runner_exec_args.entry((callee, idx)).or_default();
            for arg in args {
                if entry.insert(arg) {
                    self.changed = true;
                    // Runner effects are visible immediately, in definition order.
                    if callee > body.def_idx {
                        self.pending[callee] = true;
                    } else {
                        self.next[callee] = true;
                    }
                }
            }
        }
    }

    fn local_runner(&mut self, body: &FnBody<'_>, at: Pos, runners: &BTreeSet<ParamVal>) {
        for runner in runners {
            if let ParamVal::Param(p) = runner
                && let Some(args) = self.runner_exec_args.get(&(body.def_idx, *p))
            {
                self.summary
                    .local_exec_args
                    .extend(args.iter().map(|&arg| (body.doc, at, arg)));
            }
        }
    }
}

/// Computes which parameters of workspace functions and workspace trait methods are executed or
/// returned unchanged.
pub(super) fn analyze_workspace_params<'a>(
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    impls: &crate::TraitImpls<'a>,
    found: &adapters::Found,
    facts: &[DocumentFacts<'_>],
    facts_visited: &mut usize,
) -> WorkspaceParamSummary<'a> {
    let (bodies, seed) = seed_workspace_params(ctx, skip_doc, impls, facts, facts_visited);
    let mut state = Propagation::new(seed, impls);
    let empty = FnFacts::default();
    // Fixed-point propagation of `exec_params` and `trait_exec_params` across workspace calls
    // (capped at 32 iterations to cover deep chains like RTT's 8-hop `make_source` forwarding).
    let mut origin_version = None;
    let mut origin_uses = HashMap::<usize, Vec<_>>::new();
    let mut param_values = HashMap::new();
    for round in 0..32 {
        let snapshot_ws = state.snapshot();
        // Origins depend on passthrough mappings, which only shrink after seeding.
        let origins_changed = origin_version != Some(snapshot_ws.passthrough_params.len());
        if origins_changed {
            origin_version = Some(snapshot_ws.passthrough_params.len());
            origin_uses.clear();
            param_values.clear();
            collect_passthrough_origins(
                ctx,
                skip_doc,
                facts,
                &snapshot_ws.passthrough_params,
                facts_visited,
                &mut origin_uses,
            );
        }
        for body in &bodies {
            if !state.pending[body.def_idx] {
                continue;
            }
            let uses = origin_uses.get(&body.def_idx);
            if !body.analyze_params && uses.is_none() {
                continue;
            }
            let doc_facts = &facts[body.doc];
            let facts = doc_facts.by_fn.get(&body.def_idx).unwrap_or(&empty);
            let Some(syn) = ctx.syntax[body.doc].as_ref() else {
                continue;
            };
            let d = DocRef {
                ctx,
                doc: body.doc,
                syn,
            };
            // A removed passthrough can affect a nested argument or cached local binding.
            let pass_reads = std::cell::RefCell::new(Vec::new());
            let lookup_pass = |callee| {
                let arg = snapshot_ws.passthrough_params.get(&callee).copied()?;
                pass_reads.borrow_mut().push(callee);
                Some(arg)
            };
            if round == 0 {
                for &(field, _, _) in &facts.field_writes {
                    state
                        .consumers
                        .record(SummaryRead::Field(field), body.def_idx);
                }
            }
            let (local_vals, local_tuple_vals, closure_param_slots) =
                &*param_values.entry(body.def_idx).or_insert_with(|| {
                    seed_body_param_locals(d, body, facts, &lookup_pass, facts_visited)
                });
            let env = ParamEvalEnv {
                local_vals,
                local_tuple_vals,
                closure_idx_by_at: &body.closure_by_at,
                passthrough_params: &lookup_pass,
            };
            let call_start = syn.calls.partition_point(|c| c.at < body.range.start);
            let ca_start = syn
                .callable
                .call_args
                .partition_point(|c| c.at < body.range.start);
            let mut flow = BodyFlow {
                d,
                body,
                facts,
                env,
                found,
                snapshot: &snapshot_ws,
                discarded_lazy: &doc_facts.discarded_lazy,
                call_start,
                ca_start,
                active_closures: HashSet::new(),
                found_params: HashSet::new(),
            };
            flow.activate(facts_visited);
            if let Some(uses) = uses {
                flow.propagate_origins(&mut state, uses, origins_changed);
            }
            flow.propagate_runners(&mut state, closure_param_slots, round == 0);
            let found_params = flow.found_params;
            for callee in pass_reads.into_inner() {
                state
                    .consumers
                    .record(SummaryRead::Passthrough(callee), body.def_idx);
            }
            state.record_params(body, found_params);
        }
        if !state.advance(impls) {
            break;
        }
    }
    state.summary
}

struct BodyFlow<'e, 'a, F: Fn(usize) -> Option<usize>> {
    d: DocRef<'a>,
    body: &'e FnBody<'a>,
    facts: &'e FnFacts<'e>,
    env: ParamEvalEnv<'e, 'a, F>,
    found: &'e adapters::Found,
    snapshot: &'e WorkspaceParamSummary<'a>,
    discarded_lazy: &'e HashSet<Pos>,
    call_start: usize,
    ca_start: usize,
    active_closures: HashSet<usize>,
    found_params: HashSet<usize>,
}

impl<'a, F: Fn(usize) -> Option<usize>> BodyFlow<'_, 'a, F> {
    fn is_live(&self, pos: Pos) -> bool {
        self.body
            .closures
            .iter()
            .enumerate()
            .all(|(k, cl)| !cl.body.contains(pos) || self.active_closures.contains(&k))
    }

    fn executes(&self, ca: &CallArgs, arg_idx: usize) -> bool {
        matches!(
            call_executes_arg(
                self.d,
                self.found,
                self.snapshot,
                self.discarded_lazy,
                ca,
                arg_idx,
                None
            ),
            ArgExec::Confirmed { .. }
        )
    }

    fn apply(&mut self, vals: BTreeSet<ParamVal>) {
        for v in vals {
            match v {
                ParamVal::Param(p) => {
                    self.found_params.insert(p);
                }
                ParamVal::Closure(k) => {
                    self.active_closures.insert(k);
                }
                ParamVal::Function(_) => {}
            }
        }
    }

    fn activate(&mut self, facts_visited: &mut usize) {
        // Activated closures can in turn execute parameters.
        for _ in 0..16 {
            let active = self.active_closures.len();
            self.direct_calls();
            self.indirect_calls(facts_visited);
            self.call_arguments();
            self.returns_and_fields(facts_visited);
            if self.active_closures.len() == active {
                break;
            }
        }
    }

    fn direct_calls(&mut self) {
        let DocRef { ctx, syn, .. } = self.d;
        let body = self.body;
        let facts = self.facts;
        // 1. Direct calls to local/parameter variables (`param()`).
        let calls = syn.calls[self.call_start..]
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
                && self.is_live(at)
                && ctx.symbol_at(body.doc, at).is_none()
                && let Some(lsym) = local_key_at(ctx, body.doc, at)
                && let Some(vals) = self.env.local_vals.get(&lsym)
            {
                self.apply(vals.clone());
            }
        }
    }

    fn indirect_calls(&mut self, facts_visited: &mut usize) {
        let d = self.d;
        let facts = self.facts;
        // 2. Indirect calls (`(*param)()`, `black_box(param)()`).
        for ic in &facts.indirect_calls {
            *facts_visited += 1;
            if !self.is_live(ic.at) {
                continue;
            }
            let vals = eval_param_expr(d, &ic.callee, None, &self.env, 0);
            self.apply(vals);
        }
    }

    fn call_arguments(&mut self) {
        let d = self.d;
        let DocRef { ctx, syn, .. } = d;
        let body = self.body;
        // 3. Explicit `Fn`/`FnMut`/`FnOnce` calls and executing API / workspace calls.
        for ca in syn.callable.call_args[self.ca_start..]
            .iter()
            .take_while(|c| body.range.contains(c.at))
        {
            if ctx.enclosing(body.doc, ca.at) != Some(body.def_idx) || !self.is_live(ca.at) {
                continue;
            }
            if ca.method
                && let Some(call) = call_at(syn, ca.at)
                && matches!(call.name.as_str(), "call" | "call_mut" | "call_once")
                && let Some(recv) = &ca.recv
            {
                let vals = eval_param_expr(d, recv, None, &self.env, 0);
                self.apply(vals);
            }
            for (arg_idx, arg_expr) in &ca.args {
                let exec = self.executes(ca, *arg_idx);
                if exec {
                    let vals = eval_param_expr(d, arg_expr, None, &self.env, 0);
                    self.apply(vals);
                }
            }
        }
    }

    fn returns_and_fields(&mut self, facts_visited: &mut usize) {
        let d = self.d;
        let body = self.body;
        let facts = self.facts;
        // 4. Returned callables when this function's return value is executed by callers.
        if self.snapshot.return_executed_fns.contains(&body.def_idx) {
            for (ret_at, ret_expr) in &facts.returns {
                *facts_visited += 1;
                if !self.is_live(*ret_at) {
                    continue;
                }
                let vals = eval_returned_param_expr(d, ret_expr, &self.env, 0);
                self.apply(vals);
            }
        }

        // 5. Writes to struct fields that are executed elsewhere in the workspace.
        if !self.snapshot.executed_fields.is_empty() {
            for &(fsym, at, value) in &facts.field_writes {
                *facts_visited += 1;
                if !self.is_live(at) {
                    continue;
                }
                if self.snapshot.executed_fields.contains(fsym) {
                    let vals = eval_param_expr(d, value, None, &self.env, 0);
                    self.apply(vals);
                }
            }
        }
    }

    fn propagate_origins<'u>(
        &self,
        state: &mut Propagation<'a, 'u>,
        uses: &[(Pos, OriginUse<'_>, BTreeSet<OriginTag<'a>>)],
        origins_changed: bool,
    ) where
        'a: 'u,
    {
        let body = self.body;
        let snapshot_ws = self.snapshot;
        // A stored field or a factory return becomes live only at an executed use site.
        for (at, usage, origins) in uses {
            // Origin propagation is document-wide. A local can depend on a passthrough
            // in another body; eval_origin_expr carries its CallRet tag with the payload.
            if origins_changed {
                for origin in origins {
                    if let OriginTag::CallRet(f) = origin
                        && snapshot_ws.passthrough_params.contains_key(f)
                    {
                        state
                            .consumers
                            .record(SummaryRead::Passthrough(*f), body.def_idx);
                    }
                }
            }
            if !self.is_live(*at) {
                continue;
            }
            let executed = match usage {
                OriginUse::Call => true,
                OriginUse::Field(f) => snapshot_ws.executed_fields.contains(f),
                OriginUse::Argument(ca, i) => self.executes(ca, *i),
            };
            if executed {
                for origin in origins {
                    state.record_origin(origin, snapshot_ws);
                }
            }
        }
    }

    fn propagate_runners<'u>(
        &mut self,
        state: &mut Propagation<'a, 'u>,
        closure_param_slots: &[(usize, usize)],
        first_round: bool,
    ) where
        'a: 'u,
    {
        let body = self.body;
        let d = self.d;
        let DocRef { ctx, syn, .. } = d;
        let first_closure_slot = body.param_count;
        let mut closure_exec_args: HashMap<usize, HashSet<usize>> = HashMap::new();
        for slot in self.found_params.extract_if(|p| *p >= first_closure_slot) {
            let (closure, arg) = closure_param_slots[slot - first_closure_slot];
            closure_exec_args.entry(closure).or_default().insert(arg);
        }

        // Use only actual runners supplied at live call sites. Record their callback effects
        // separately, so executing one runner doesn't mark every caller's values as executed.
        for ca in syn.callable.call_args[self.ca_start..]
            .iter()
            .take_while(|c| body.range.contains(c.at))
        {
            if ctx.enclosing(body.doc, ca.at) != Some(body.def_idx) {
                continue;
            }
            let raw = ctx.symbol_at(body.doc, ca.at);
            let callee = raw.and_then(|raw| ctx.resolve(raw, body.doc, ca.at));
            if first_round {
                state.record_callee(ctx, body, raw, callee);
            }
            if !self.is_live(ca.at) {
                continue;
            }
            if let Some(callee) = callee {
                for (arg_idx, arg_expr) in &ca.args {
                    let idx =
                        call_arg_to_param(ca.method, self.snapshot.has_self[callee], *arg_idx);
                    let actuals = eval_param_expr(d, arg_expr, None, &self.env, 0);
                    for actual in actuals {
                        state.forward_runner(
                            body,
                            callee,
                            idx,
                            actual,
                            &closure_exec_args,
                            self.snapshot,
                        );
                    }
                }
            } else if raw.is_none()
                && !ca.method
                && let Some(key) = local_key_at(ctx, body.doc, ca.at)
                && let Some(runners) = self.env.local_vals.get(&key)
            {
                state.local_runner(body, ca.at, runners);
            }
        }
    }
}
