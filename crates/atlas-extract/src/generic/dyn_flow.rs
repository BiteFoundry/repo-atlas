use super::*;

type DirectCalls<'s, 'a> = HashMap<(usize, &'a str), Vec<(usize, &'s Call)>>;

type ClosureArg<'a> = (usize, Pos, usize, &'a str, Option<usize>, usize);

impl<'c, 'a> An<'c, 'a> {
    /// Locate dyn writes, returns and arguments once. Their values are evaluated in every round.
    pub(super) fn collect_dyn_flow(
        &self,
        input: &SiteInputs<'_, 'a>,
        holder_writes: &mut Vec<LocatedWrite<'c, 'a>>,
    ) -> Vec<DynFlow<'c, 'a>> {
        let mut flow = Vec::new();
        let variants: HashSet<_> = self
            .local_inits
            .iter()
            .enumerate()
            .flat_map(|(di, inits)| {
                inits.values().flatten().flat_map(move |(_, path)| {
                    path.iter().filter_map(move |p| match *p {
                        BindProjection::Variant(at, idx) => {
                            let sym = self.ctx.symbol_at(di, at)?;
                            self.ctx
                                .ix
                                .kind(sym)
                                .eq(&Kind::Variant)
                                .then_some((sym, idx))
                        }
                        _ => None,
                    })
                })
            })
            .collect();
        let mut direct = HashMap::<(usize, &str), Vec<(usize, &Call)>>::new();
        let mut closure_args = Vec::new();
        for (di, syn) in self.ctx.syntax.iter().enumerate() {
            let Some(syn) = syn else { continue };
            let doc = &self.ctx.ix.documents[di];
            let cfg = site_cfg_context(
                self.ctx.ws.package_of(&doc.path),
                input.resolved,
                input.target_cfg,
                false,
            );
            let owner = |at| {
                self.ctx
                    .enclosing(di, at)
                    .filter(|&g| self.ctx.is_graph(g) && syn.cfg_active_at(at, &cfg))
            };

            for c in &syn.calls {
                self.dyn_call(di, c, &owner, &variants, &mut direct, &mut flow);
                self.closure_args(di, c, &owner, &mut closure_args);
            }
            self.dyn_writes(di, &syn.field_writes, &owner, holder_writes, &mut flow);
            for (at, shape) in &syn.returns {
                if let Some(g) = owner(*at)
                    && let Some(ty) = self.fns[g].as_ref().and_then(|f| f.output.as_ref())
                    && ty.contains_dyn()
                    && !self.empty_return(di, shape, ty)
                {
                    flow.push((DynSlot::Return(g), di, g, *at, shape));
                }
            }

            self.dyn_inputs(di, syn, &owner, &mut flow);
        }
        for (&(di, sym), calls) in &direct {
            if let Some(&[(&Shape::Closure(at), ref path)]) =
                self.local_inits[di].get(sym).map(Vec::as_slice)
                && path.is_empty()
            {
                closure_args.push((di, at, di, sym, None, calls[0].0));
            }
        }

        self.closure_flow(direct, closure_args, &mut flow);
        flow
    }

    fn dyn_call(
        &self,
        di: usize,
        c: &'c Call,
        owner: &impl Fn(Pos) -> Option<usize>,
        variants: &HashSet<(&str, usize)>,
        direct: &mut DirectCalls<'c, 'a>,
        flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        if !c.method
            && let Some(local) = self.local_occ(di, c.at)
            && let Some(g) = owner(c.at)
        {
            direct.entry((di, local)).or_default().push((g, c));
        }
        if let Some(sym) = self.ctx.symbol_at(di, c.at)
            && self.ctx.ix.kind(sym) == Kind::Variant
            && let Some(g) = owner(c.at)
        {
            for (idx, sh) in c.shapes.iter().enumerate() {
                if variants.contains(&(sym, idx)) {
                    flow.push((DynSlot::VariantField(sym, idx), di, g, c.at, sh));
                }
            }
        }
    }

    fn closure_args(
        &self,
        di: usize,
        c: &Call,
        owner: &impl Fn(Pos) -> Option<usize>,
        closure_args: &mut Vec<ClosureArg<'a>>,
    ) {
        if c.shapes.iter().any(|sh| matches!(sh, Shape::Closure(_)))
            && let Some(sym) = self.ctx.symbol_at(di, c.at)
            && let Some(f) = self
                .ctx
                .resolve(sym, di, c.at)
                .filter(|&f| self.ctx.is_graph(f))
            && let Some(g) = owner(c.at)
            && let Some(fi) = self.fns[f].as_ref()
        {
            let skip_self = usize::from(c.method && fi.inputs.first().is_some_and(|i| i.2));
            for (sh, &(pos, _, _)) in c.shapes.iter().zip(fi.inputs.iter().skip(skip_self)) {
                if let (Shape::Closure(at), Some(pos)) = (sh, pos) {
                    let target = self.ctx.defs[f].doc;
                    if let Some(param) = self.local_occ(target, pos) {
                        closure_args.push((di, *at, target, param, Some(f), g));
                    }
                }
            }
        }
    }

    fn dyn_writes(
        &self,
        di: usize,
        writes: &'c [FieldWrite],
        owner: &impl Fn(Pos) -> Option<usize>,
        holder_writes: &mut Vec<LocatedWrite<'c, 'a>>,
        flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        for fw in writes {
            let Some(g) = owner(fw.field_at) else {
                continue;
            };
            let Some(fsym) = self.resolve_field_write(di, fw) else {
                continue;
            };
            if self.instances.tracked_dyn.contains(fsym)
                || self.instances.holder_fields.contains(fsym)
            {
                holder_writes.push((di, g, fsym, fw));
            }
            let Some(info) = self.ctx.ix.symbols.get(fsym) else {
                continue;
            };
            let Some(raw) = info
                .sig
                .as_deref()
                .and_then(|s| s.split_once(": "))
                .and_then(|(_, t)| crate::syntax::parse_type(t))
            else {
                continue;
            };
            let fty = self.resolve(&raw, di, fw.field_at, None, &HashMap::new(), 0);
            if !fty.contains_dyn() {
                continue;
            }
            flow.push((DynSlot::Field(fsym), di, g, fw.field_at, &fw.value));
        }
    }

    fn dyn_inputs(
        &self,
        di: usize,
        syn: &'c crate::syntax::Syntax,
        owner: &impl Fn(Pos) -> Option<usize>,
        flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        let doc = &self.ctx.ix.documents[di];
        for r in &doc.refs {
            let Some(f) = self.ctx.resolve(&r.symbol, di, r.at) else {
                continue;
            };
            let Some(fi) = self.fns[f].as_ref().filter(|fi| {
                fi.inputs.iter().any(|(_, t, _)| t.contains_dyn())
                    && self.ctx.defs[f]
                        .sym
                        .impl_of()
                        .is_none_or(|(_, tr)| tr.is_none())
            }) else {
                continue;
            };
            let Some(g) = owner(r.at) else { continue };
            if syn.use_ranges.iter().any(|u| u.contains(r.at)) {
                continue;
            }
            let call = syn
                .calls
                .binary_search_by_key(&r.at, |c| c.at)
                .ok()
                .map(|i| &syn.calls[i]);
            for (idx, (_, ty, is_self)) in fi.inputs.iter().enumerate() {
                if ty.contains_dyn() {
                    let sh = call.and_then(|c| {
                        if c.method && *is_self {
                            c.recv.as_ref()
                        } else {
                            c.shapes.get(idx - usize::from(c.method && fi.inputs[0].2))
                        }
                    });
                    flow.push((
                        DynSlot::Input(f, idx),
                        di,
                        g,
                        r.at,
                        sh.unwrap_or(&Shape::Other),
                    ));
                }
            }
        }
    }

    fn closure_flow(
        &self,
        direct: DirectCalls<'c, 'a>,
        closure_args: Vec<ClosureArg<'a>>,
        flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        let mut escapes = HashSet::new();
        // Other uses can forward the callable or replace its value with an unknown origin.
        for (di, doc) in self.ctx.ix.documents.iter().enumerate() {
            for &(pos, ref sym, def) in &doc.local_occ {
                if !def
                    && let Some(calls) = direct.get(&(di, &**sym))
                    && calls
                        .binary_search_by_key(&pos, |(_, call)| call.at)
                        .is_err()
                {
                    escapes.insert((di, &**sym));
                }
            }
        }
        for (di, at, target, param, owner, caller) in closure_args {
            let Some(cl) = self.ctx.syntax[di]
                .as_ref()
                .and_then(|syn| syn.callable.closures.iter().find(|cl| cl.at == at))
            else {
                continue;
            };
            let calls = direct
                .get(&(target, param))
                .into_iter()
                .flatten()
                .filter(|(g, _)| owner.is_none_or(|f| f == *g));
            for (idx, _) in cl.params.iter().enumerate().filter(|(_, p)| p.is_some()) {
                let mut seen = false;
                for &(g, call) in calls.clone() {
                    seen = true;
                    flow.push((
                        DynSlot::ClosureParam(di, at, idx),
                        target,
                        g,
                        call.at,
                        call.shapes.get(idx).unwrap_or(&Shape::Other),
                    ));
                }
                if !seen || escapes.contains(&(target, param)) {
                    flow.push((
                        DynSlot::ClosureParam(di, at, idx),
                        di,
                        caller,
                        at,
                        &Shape::Other,
                    ));
                }
            }
        }
    }

    pub(super) fn empty_return(&self, di: usize, shape: &Shape, output: &Ty) -> bool {
        let Ty::Named(name, args) = output else {
            return false;
        };
        let (pos, variant) = match (name.as_str(), shape) {
            ("Option", Shape::Local(pos) | Shape::Named(pos)) => (*pos, "/Option#None#"),
            ("Result", Shape::CallPath(pos, _)) if !args.get(1).is_some_and(Ty::contains_dyn) => {
                (*pos, "/Result#Err#")
            }
            _ => return false,
        };
        self.ctx
            .symbol_at(di, pos)
            .is_some_and(|s| s.starts_with("rust-analyzer cargo core ") && s.ends_with(variant))
    }

    pub(super) fn propagate_dyn_flow(&mut self, flow: &[DynFlow<'_, 'a>]) -> bool {
        let mut changed = false;
        let bindings = HashMap::new();
        for &(slot, di, g, at, sh) in flow {
            let val = self.eval_shape_with_ctx(di, Some(g), sh, at, &bindings, 0);
            if val.as_ref().is_some_and(BTreeSet::is_empty) || (val.is_none() && !self.empty_is_top)
            {
                continue;
            }
            let empty = || Val::Set(BTreeSet::new());
            let entry = match slot {
                DynSlot::Field(sym) => self.field_dyn.entry(sym).or_insert_with(empty),
                DynSlot::InstField(site, sym) => self
                    .instances
                    .dyn_fields
                    .entry((site, sym))
                    .or_insert_with(empty),
                DynSlot::VariantField(sym, i) => {
                    self.variant_dyn.entry((sym, i)).or_insert_with(empty)
                }
                DynSlot::ClosureParam(doc, at, i) => self
                    .closure_param_dyn
                    .entry((doc, at, i))
                    .or_insert_with(empty),
                DynSlot::Return(f) => self.return_dyn.entry(f).or_insert_with(empty),
                DynSlot::Input(f, idx) => self.param_dyn.entry((f, idx)).or_insert_with(empty),
            };
            changed |= entry.join(val, |t| {
                matches!(t, Ty::Top | Ty::Opaque) || t.contains_dyn() || t.depth() > DEPTH_MAX
            });
        }
        changed
    }
}
