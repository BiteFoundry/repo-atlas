use super::*;

impl ContextEval<'_> {
    /// Evaluates direct call-site bindings from `(u, u_ctx)` to `v` over `calls`.
    pub(super) fn eval_direct_calls(
        &self,
        u: usize,
        v: usize,
        calls: &[(usize, &Call)],
        u_ctx: Option<&FnContext>,
    ) -> Vec<Option<FnContext>> {
        let ContextInput {
            ctx,
            solver,
            chan_origins,
            ..
        } = *self.input;
        let needs_check = solver.has_type_params_or_dyn(v) || !chan_origins.ctors.is_empty();
        if !needs_check || calls.is_empty() {
            return vec![None];
        }
        let (u_chans, u_chan_owners, u_types) = match u_ctx {
            None => (HashMap::new(), HashMap::new(), HashMap::new()),
            Some(fc) => (
                fc.chans
                    .iter()
                    .map(|(&k, s)| (k, s.clone()))
                    .collect::<HashMap<usize, BTreeSet<u32>>>(),
                fc.chan_owners
                    .iter()
                    .map(|(&k, s)| (k, s.clone()))
                    .collect::<HashMap<usize, BTreeSet<Ty>>>(),
                fc.types
                    .iter()
                    .map(|(&k, s)| (k, s.clone()))
                    .collect::<HashMap<ParamSlot, BTreeSet<Ty>>>(),
            ),
        };
        let mut results: Vec<Option<FnContext>> = Vec::new();
        for &(di, call) in calls {
            let ch = chan_origins.call_origin_bindings(ctx, di, Some(u), call, v, &u_chans);

            let owners = OwnerEval {
                origins: chan_origins,
                ctx,
                solver,
                doc: di,
                caller: Some(u),
                caller_types: &u_types,
                caller_chan_owners: &u_chan_owners,
            }
            .call_chan_owner_bindings(call, v);
            let ty = solver.call_type_bindings(di, call.at, Some(u), call, v, &u_types);
            let fc = FnContext {
                closure: None,
                chans: ch.into_iter().collect(),
                chan_owners: owners.into_iter().collect(),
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
    }

    /// Evaluates the call-site context passed from `(u, u_ctx)` along graph edge `ei: u -> v`.
    fn eval_bindings(
        &self,
        u: usize,
        v: usize,
        ei: usize,
        u_ctx: Option<&FnContext>,
    ) -> Vec<Option<FnContext>> {
        let solver = self.input.solver;
        let src = &self.ix.sources[ei];
        if !src.direct_calls.is_empty() {
            return self.eval_direct_calls(u, v, &src.direct_calls, u_ctx);
        }
        // Channel send back into a generic struct's `self.rx`-receiving method: preserve the
        // concrete owner struct's type parameters when every allowed send carries concrete
        // owner types.
        if !src.chan_sites.is_empty()
            && !src.has_unconditional
            && let Some(fc) = u_ctx
            && !fc.chan_owners.is_empty()
            && solver.has_type_params_or_dyn(v)
        {
            let results = self.channel_bindings(u, v, src, fc);
            if !results.is_empty() {
                return results;
            }
        }
        // Default trait method call: forward concrete `Self` receiver type(s) that inherit the
        // default method into `v`'s `self` slot (`DynParam(0)`).
        if !src.trait_sites.is_empty()
            && !src.has_unconditional
            && src.trait_sites.iter().all(|&(_, is_default)| is_default)
        {
            return self.default_bindings(src, u_ctx);
        }
        vec![None]
    }

    fn default_bindings(
        &self,
        src: &EdgeSources<'_>,
        u_ctx: Option<&FnContext>,
    ) -> Vec<Option<FnContext>> {
        let ContextInput {
            solver, dyn_sites, ..
        } = *self.input;
        let u_types: HashMap<ParamSlot, BTreeSet<Ty>> = match u_ctx {
            None => HashMap::new(),
            Some(fc) => fc.types.iter().map(|(&k, s)| (k, s.clone())).collect(),
        };
        let mut results: Vec<Option<FnContext>> = Vec::new();
        for &(ds_idx, _) in &src.trait_sites {
            let Some(tys) = solver.default_receiver_types_for_site(&dyn_sites[ds_idx], &u_types)
            else {
                return vec![None];
            };
            let mut types = BTreeMap::new();
            types.insert(ParamSlot::DynParam(0), tys);
            let target = Some(FnContext {
                closure: None,
                chans: BTreeMap::new(),
                chan_owners: BTreeMap::new(),
                types,
            });
            if !results.contains(&target) {
                results.push(target);
            }
        }
        results
    }

    fn channel_bindings(
        &self,
        u: usize,
        v: usize,
        src: &EdgeSources<'_>,
        fc: &FnContext,
    ) -> Vec<Option<FnContext>> {
        let ContextInput {
            ctx,
            solver,
            chan_origins,
            found,
            ..
        } = *self.input;
        let chan_sites = &found.chan_sites;
        let u_chans: HashMap<usize, BTreeSet<u32>> =
            fc.chans.iter().map(|(&k, s)| (k, s.clone())).collect();
        let u_chan_owners: HashMap<usize, BTreeSet<Ty>> = fc
            .chan_owners
            .iter()
            .map(|(&k, s)| (k, s.clone()))
            .collect();
        let u_types: HashMap<ParamSlot, BTreeSet<Ty>> =
            fc.types.iter().map(|(&k, s)| (k, s.clone())).collect();
        let mut results: Vec<Option<FnContext>> = Vec::new();
        for &ci in &src.chan_sites {
            let cs = &chan_sites[ci];
            let send_recv = ctx.syntax[cs.doc]
                .as_ref()
                .and_then(|syn| {
                    let k = syn.calls.partition_point(|c| c.at < cs.at);
                    syn.calls.get(k).filter(|c| c.at == cs.at)
                })
                .and_then(|c| c.recv.as_ref());
            let send_orig = send_recv.map_or(OriginVal::Top, |recv| {
                chan_origins.eval_expr_with_ctx(ctx, cs.doc, Some(u), recv, &u_chans)
            });
            if !send_orig.matches(&cs.recv_origins) {
                continue;
            }
            if !cs.recv_on_self {
                return vec![None];
            }
            let Some(recv) = send_recv else {
                return vec![None];
            };

            let owner_eval = OwnerEval {
                origins: chan_origins,
                ctx,
                solver,
                doc: cs.doc,
                caller: Some(u),
                caller_types: &u_types,
                caller_chan_owners: &u_chan_owners,
            };
            let Some(owners) = owner_eval.eval_chan_owners(cs.at, recv, 0) else {
                return vec![None];
            };
            let ty = solver.bind_self_type(v, &owners);
            if ty.is_empty() {
                return vec![None];
            }
            let target = Some(FnContext {
                closure: None,
                chans: BTreeMap::new(),
                chan_owners: BTreeMap::new(),
                types: ty.into_iter().collect(),
            });
            if !results.contains(&target) {
                results.push(target);
            }
        }
        results
    }

    /// Contexts `v` is entered in along graph edge `ei: u -> v` from `fc`, carrying the binary
    /// program `v` runs in; empty when `v` lies outside `fc`'s program.
    pub(super) fn eval_call_targets(
        &self,
        edges: &[Edge],
        u: usize,
        v: usize,
        ei: usize,
        fc: Option<&FnContext>,
    ) -> Vec<Option<FnContext>> {
        let defs = self.input.ctx.defs;
        let mut closure = None;
        let current = fc.and_then(|c| c.closure);
        if let Some((programs, linked, reaches, mains)) = &self.binary
            && let Some(pid) = current.or_else(|| mains.get(&u).copied())
        {
            let edge = &edges[ei];
            if !is_process_boundary(edge) {
                let (cid, unmade) = &programs[usize::from(pid)];
                let in_program = cid.is_none_or(|cid| {
                    linked[usize::from(cid)].contains(defs[v].sym.package.as_str())
                }) && !(edge.kind == EdgeKind::Dyn && unmade.contains(&v));
                if current.is_some() && !in_program {
                    return Vec::new();
                }
                closure = (in_program && reaches.contains(&v)).then_some(pid);
            }
        }
        let mut targets = self.eval_bindings(u, v, ei, fc);
        if closure.is_some() {
            for t in &mut targets {
                t.get_or_insert_with(FnContext::default).closure = closure;
            }
        }
        targets
    }

    /// Whether graph edge `ei` out of `u` can be taken in context `fc`.
    pub(super) fn edge_allowed_in(
        &self,
        edges: &[Edge],
        u: usize,
        ei: usize,
        fc: &FnContext,
    ) -> bool {
        let ContextInput {
            ctx,
            solver,
            chan_origins,
            found,
            dyn_sites,
            ..
        } = *self.input;
        let chan_sites = &found.chan_sites;
        let id_to_def = &self.ix.id_to_def;
        let src = &self.ix.sources[ei];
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
    }
}
