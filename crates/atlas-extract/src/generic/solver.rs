use super::*;

impl<'c, 'a> An<'c, 'a> {
    pub(super) fn ctx_of(&self, g: Option<usize>) -> &[Pid] {
        g.and_then(|g| self.fns[g].as_ref())
            .map_or(&[], |f| f.ctx.as_slice())
    }

    /// The concrete types `t` (in the code of `g`) stands for with the types found so far.
    pub(super) fn expand(&self, t: &Ty, g: Option<usize>) -> Vec<Ty> {
        let mut ps = Vec::new();
        t.params(&mut ps);
        if ps.is_empty() {
            return vec![t.clone()];
        }
        let ctx = self.ctx_of(g);
        let mut choices: Vec<(Pid, Vec<Ty>)> = Vec::new();
        let mut n = 1usize;
        for p in ps {
            let vals = match (g, ctx.contains(&p)) {
                (Some(g), true) => match self.inst.get(&(g, p)) {
                    Some(Val::Top) => vec![Ty::Top],
                    Some(Val::Set(s)) if !s.is_empty() => s.iter().cloned().collect(),
                    _ if self.empty_is_top => vec![Ty::Top],
                    _ => return Vec::new(),
                },
                _ => vec![Ty::Top],
            };
            n = n.saturating_mul(vals.len());
            choices.push((p, vals));
        }
        if n > SET_MAX {
            return vec![t.tops()];
        }
        let mut out = vec![HashMap::new()];
        for (p, vals) in &choices {
            let mut next = Vec::new();
            for m in &out {
                for v in vals {
                    let mut m: HashMap<Pid, Ty> = m.clone();
                    m.insert(*p, v.clone());
                    next.push(m);
                }
            }
            out = next;
        }
        out.iter()
            .map(|m| t.subst(&|p| m.get(&p).cloned().unwrap_or(Ty::Top)))
            .collect()
    }

    fn join(&mut self, f: usize, p: Pid, t: Ty) -> bool {
        if !self.fns[f].as_ref().is_some_and(|fi| fi.ctx.contains(&p)) {
            return false;
        }
        let t = if t.has_params() { t.tops() } else { t };
        let e = self
            .inst
            .entry((f, p))
            .or_insert_with(|| Val::Set(BTreeSet::new()));
        match e {
            Val::Top => false,
            Val::Set(s) => {
                if t == Ty::Top || t.depth() > DEPTH_MAX || (s.len() >= SET_MAX && !s.contains(&t))
                {
                    *e = Val::Top;
                    true
                } else {
                    s.insert(t)
                }
            }
        }
    }

    fn top_all(&mut self, f: usize) -> bool {
        let ctx = self.fns[f]
            .as_ref()
            .map(|fi| fi.ctx.clone())
            .unwrap_or_default();
        let mut changed = false;
        for p in ctx {
            changed |= self.join(f, p, Ty::Top);
        }
        changed
    }

    /// Unifies `pat` (callee's) with each type `act` (caller's) can be; a receiver may be
    /// auto-referenced and auto-dereferenced.
    fn bind(&mut self, f: usize, pat: &Ty, act: &Ty, g: Option<usize>, recv: bool) -> bool {
        let mut changed = false;
        for a in self.expand(act, g) {
            let out = unify_argument(pat, &a, recv).unwrap_or_else(|| {
                let mut v = Vec::new();
                pat.params(&mut v);
                v.into_iter().map(|p| (p, Ty::Top)).collect()
            });
            for (p, t) in out {
                changed |= self.join(f, p, t);
            }
        }
        changed
    }

    /// One document's calls of functions with type parameters: what each argument binds, and
    /// the functions named where this cannot see the call (their parameters become `Top`).
    fn doc_contribs(&self, di: usize) -> (Vec<Contrib>, Vec<usize>) {
        let ctx = self.ctx;
        let d = &ctx.ix.documents[di];
        let mut contribs: Vec<Contrib> = Vec::new();
        let mut tops: Vec<usize> = Vec::new();
        let syn = ctx.syntax[di].as_ref();
        let lines: Vec<&str> = ctx.texts[di]
            .as_deref()
            .map(|t| t.lines().collect())
            .unwrap_or_default();
        for r in &d.refs {
            let Some(targets) = ctx.by_symbol.get(&*r.symbol) else {
                continue;
            };
            let targets: Vec<usize> = targets
                .iter()
                .copied()
                .filter(|&f| self.fns[f].as_ref().is_some_and(|fi| !fi.ctx.is_empty()))
                .collect();
            if targets.is_empty() {
                continue;
            }
            // `use` items and doc comments name functions without calling them
            if syn.is_some_and(|s| s.use_ranges.iter().any(|u| u.contains(r.at)))
                || lines
                    .get(r.at.line as usize)
                    .is_some_and(|l| l.trim_start().starts_with("//"))
            {
                continue;
            }
            let call = syn.and_then(|s| {
                let i = s.calls.partition_point(|c| c.at < r.at);
                s.calls.get(i).filter(|c| c.at == r.at)
            });
            let Some(call) = call else {
                tops.extend(&targets);
                continue;
            };
            let g = ctx.enclosing(di, r.at);
            for f in targets {
                self.call_contribs(di, r.at, g, call, f, &mut contribs);
            }
        }
        (contribs, tops)
    }

    /// What one call of `f` (written at `at`, inside `g`) binds: the receiver and arguments
    /// against its parameters, `Q::<A>::f` and `f::<A>`, and `Top` for a parameter it does not show.
    fn call_contribs(
        &self,
        di: usize,
        at: Pos,
        g: Option<usize>,
        call: &Call,
        f: usize,
        contribs: &mut Vec<Contrib>,
    ) {
        let fi = self.fns[f].as_ref().expect("filtered");
        let mut eqs: Vec<(Ty, Ty, bool)> = Vec::new();
        let has_self = fi.inputs.first().is_some_and(|(_, _, s)| *s);
        let mut shapes: Vec<&Shape> = call.shapes.iter().collect();
        if call.method {
            if let (true, Some(recv)) = (has_self, &call.recv) {
                eqs.push((fi.inputs[0].1.clone(), self.type_of(di, g, recv, at), true));
            }
        } else if has_self && !shapes.is_empty() {
            let s0 = shapes.remove(0);
            eqs.push((fi.inputs[0].1.clone(), self.type_of(di, g, s0, at), true));
        }
        let rest = fi.inputs.iter().filter(|(_, _, s)| !*s);
        for ((_, pt, _), s) in rest.zip(shapes) {
            eqs.push((pt.clone(), self.type_of(di, g, s, at), false));
        }
        let self_ty = g
            .and_then(|g| self.fns[g].as_ref())
            .and_then(|x| x.self_ty.clone());
        let none = HashMap::new();
        if let (Some(q), Some(st)) = (&call.qual, &fi.self_ty)
            && !q.args.is_empty()
        {
            let args = q
                .args
                .iter()
                .map(|a| self.resolve(a, di, at, self_ty.as_ref(), &none, 0))
                .collect();
            eqs.push((st.clone(), Ty::Named(q.name.clone(), args), false));
        }
        for (k, t) in call.turbofish.iter().enumerate() {
            if let Some(&p) = fi.own.get(k) {
                let t = self.resolve(t, di, at, self_ty.as_ref(), &none, 0);
                eqs.push((Ty::Param(p), t, false));
            }
        }
        let mut bound = Vec::new();
        for (p, _, _) in &eqs {
            p.params(&mut bound);
        }
        if fi.ctx.iter().any(|p| !bound.contains(p)) {
            // a parameter this call does not show (only in the return type, say)
            for &p in &fi.ctx {
                if !bound.contains(&p) {
                    contribs.push(Contrib {
                        f,
                        g: None,
                        pat: Ty::Param(p),
                        act: Ty::Top,
                        recv: false,
                    });
                }
            }
        }
        for (pat, act, recv) in eqs {
            contribs.push(Contrib {
                f,
                g,
                pat,
                act,
                recv,
            });
        }
    }

    /// One round of a trait call: the implementations it can reach bind their parameters, or,
    /// when this cannot tell which, every implementation's parameters get `Top`.
    fn bind_site(&mut self, s: &DynSite, pre: Option<&DynPre>) -> bool {
        let mut changed = false;
        let sel = match pre {
            Some(pre) => self.select(s, pre),
            None => Sel::All,
        };
        match sel {
            Sel::All => {
                for &f in &s.impls {
                    changed |= self.top_all(f);
                }
            }
            Sel::Some(v) => {
                let pre = pre.expect("selected");
                for (f, x) in v {
                    changed |= self.bind_impl(f, x, pre);
                }
            }
        }
        changed
    }

    /// An implementation `f` a trait call reaches with self type `x`: its self type and
    /// parameters against the call's, `Top` for the parameters the call does not show.
    fn bind_impl(&mut self, f: usize, x: Ty, pre: &DynPre) -> bool {
        let Some(fi) = self.fns[f].as_ref() else {
            return false;
        };
        let mut eqs: Vec<(Ty, Ty, Option<usize>)> = Vec::new();
        if let Some(st) = &fi.self_ty {
            eqs.push((st.clone(), x, None));
        }
        // `args` leave out the receiver (the first argument of `T::m(x, …)`)
        let ins = fi.inputs.iter().filter(|(_, _, s)| !*s);
        for ((_, pt, _), at) in ins.zip(&pre.args) {
            eqs.push((pt.clone(), at.clone(), pre.g));
        }
        let mut bound = Vec::new();
        for (p, _, _) in &eqs {
            p.params(&mut bound);
        }
        let unbound: Vec<Pid> = fi
            .ctx
            .iter()
            .copied()
            .filter(|p| !bound.contains(p))
            .collect();
        let mut changed = false;
        for p in unbound {
            changed |= self.join(f, p, Ty::Top);
        }
        for (pat, act, g) in eqs {
            changed |= self.bind(f, &pat, &act, g, false);
        }
        changed
    }

    fn prepare_calls(
        &mut self,
        sites: &mut [DynSite],
    ) -> (Vec<Contrib>, Vec<usize>, Vec<Option<DynPre>>) {
        let ctx = self.ctx;
        let ix = ctx.ix;
        // call sites of functions with type parameters
        // each document's calls on their own, on several threads; put together in document order
        let per_doc = atlas_common::par::map(
            ix.documents.len(),
            |di| ix.documents[di].refs.len(),
            |di| self.doc_contribs(di),
        );
        let mut contribs: Vec<Contrib> = Vec::new();
        let mut tops: Vec<usize> = Vec::new();
        for (c, t) in per_doc {
            contribs.extend(c);
            tops.extend(t);
        }
        for f in 0..ctx.defs.len() {
            if self.fns[f].as_ref().is_some_and(|fi| fi.foreign_trait) {
                tops.push(f);
            }
        }

        // trait calls
        for site in sites.iter_mut() {
            self.narrow_trait_args(site);
            if let Some(&(doc, at)) = ctx
                .symbol_at(site.doc, site.at)
                .and_then(|sym| self.def_loc.get(sym))
                && let Some(sig) = ctx.syntax[doc].as_ref().and_then(|syn| syn.fn_sig_at(at))
                && sig.inputs.first().is_some_and(|i| i.is_self)
                && let Some(raw) = &sig.output
            {
                let ty = self.resolve(raw, doc, at, None, &HashMap::new(), 0);
                if ty.contains_dyn() {
                    self.dyn_return_sites
                        .insert((site.doc, site.at), (site.clone(), ty));
                }
            }
        }
        let pres: Vec<Option<DynPre>> = sites.iter().map(|s| self.dyn_pre(s)).collect();
        (contribs, tops, pres)
    }

    fn converge(
        &mut self,
        contribs: &[Contrib],
        tops: &[usize],
        sites: &[DynSite],
        pres: &[Option<DynPre>],
        flow: &[DynFlow<'_, 'a>],
    ) -> bool {
        // the fixed point: types only grow. What `tops` and an argument type without type parameters
        // bind is the same every round, so after the first round they change nothing.
        let fixed: Vec<bool> = contribs.iter().map(|c| !c.act.has_params()).collect();
        let mut converged = false;
        for round in 0..200 {
            let mut changed = false;
            if round == 0 {
                for &f in tops {
                    changed |= self.top_all(f);
                }
            }
            for (c, &fixed) in contribs.iter().zip(&fixed) {
                if round == 0 || !fixed {
                    changed |= self.bind(c.f, &c.pat, &c.act, c.g, c.recv);
                }
            }
            for (s, pre) in sites.iter().zip(pres) {
                changed |= self.bind_site(s, pre.as_ref());
            }
            changed |= self.propagate_dyn_flow(flow);
            if !changed {
                if self.empty_is_top {
                    converged = true;
                    break;
                }
                self.empty_is_top = true;
            }
        }
        converged
    }
}

impl<'c, 'a> Solver<'c, 'a> {
    /// Solves generic type instantiations and returns `(solver, narrowed_per_site)`.
    pub(crate) fn solve(
        input: &SiteInputs<'c, 'a>,
        sites: &mut [DynSite],
    ) -> (Self, Vec<Option<HashSet<usize>>>) {
        let SiteInputs { ctx, members, .. } = *input;
        let mut an = An::new(ctx, members);
        let holders = an.collect_holder_fields();
        let mut holder_writes = Vec::new();
        let mut flow = an.collect_dyn_flow(input, &mut holder_writes);
        an.collect_instance_flow(input, &holders, &holder_writes, &mut flow);

        let (contribs, tops, pres) = an.prepare_calls(sites);

        let converged = an.converge(&contribs, &tops, sites, &pres, &flow);
        // Keep direct parameter dispatch on the existing call-context path. Whole-graph input
        // facts extend it for values flowing across an already-erased argument.
        let erased_inputs: HashSet<_> = flow
            .iter()
            .filter_map(|&(ref slot, di, g, at, sh)| match *slot {
                DynSlot::Input(f, idx) if an.type_of(di, Some(g), sh, at).contains_dyn() => {
                    Some((f, idx))
                }
                _ => None,
            })
            .collect();
        an.param_dyn.retain(|slot, _| erased_inputs.contains(slot));
        let solved = Self { an, converged };
        let narrowed = if !converged {
            vec![None; sites.len()]
        } else {
            sites
                .iter()
                .zip(&pres)
                .map(
                    |(s, pre)| match pre.as_ref().map(|p| solved.an.select(s, p)) {
                        Some(Sel::Some(v)) => Some(v.into_iter().map(|(f, _)| f).collect()),
                        _ if pre.as_ref().is_some_and(|p| {
                            !p.exact
                                && (p.self_ty.contains_dyn() || p.self_ty == Ty::Top)
                                && p.g.is_some_and(|g| ctx.is_graph(g))
                        }) =>
                        {
                            solved
                                .select_for_site(s, &HashMap::new())
                                .map(|(allowed, _)| allowed)
                        }
                        _ => None,
                    },
                )
                .collect()
        };
        (solved, narrowed)
    }
}
