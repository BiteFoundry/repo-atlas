use super::*;

type Writes<'s, 'a> = HashMap<Site, Vec<LiteralWrite<'s, 'a>>>;

impl<'c, 'a> An<'c, 'a> {
    pub(super) fn collect_holder_fields(&mut self) -> HashSet<String> {
        let none = HashMap::new();
        let mut structs = Vec::new();
        for (di, syn) in self.ctx.syntax.iter().enumerate() {
            let Some(syn) = syn.as_ref().filter(|s| !s.type_items.is_empty()) else {
                continue;
            };
            let definitions: HashMap<_, _> = self.ctx.ix.documents[di]
                .defs
                .iter()
                .filter(|d| matches!(self.ctx.ix.kind(&d.symbol), Kind::Type | Kind::Field))
                .map(|d| (d.at, &*d.symbol))
                .collect();
            for item in &syn.type_items {
                if item.kind != TypeItemKind::Struct {
                    continue;
                }
                let Some(&sym) = definitions.get(&item.at) else {
                    continue;
                };
                let Ty::Named(name, _) = self.named_of(sym) else {
                    continue;
                };
                let fields: Vec<_> = item
                    .fields
                    .iter()
                    .zip(&item.field_ats)
                    .map(|(t, &at)| {
                        (
                            definitions.get(&at).copied(),
                            self.resolve(t, di, at, None, &none, 0),
                        )
                    })
                    .collect();
                structs.push((name, fields));
            }
        }
        let mut holders: HashSet<_> = structs
            .iter()
            .filter(|(_, fs)| fs.iter().any(|(_, ty)| ty.contains_dyn()))
            .map(|(name, _)| name.clone())
            .collect();
        for _ in 0..3 {
            let enclosing: Vec<_> = structs
                .iter()
                .filter(|(_, fs)| {
                    fs.iter()
                        .any(|(_, t)| t.holder_name().is_some_and(|n| holders.contains(n)))
                })
                .map(|(name, _)| name.clone())
                .collect();
            holders.extend(enclosing);
        }
        for (name, fields) in structs {
            if holders.contains(&name) {
                for (sym, ty) in fields {
                    if let Some(sym) = sym.filter(|sym| self.ctx.ix.kind(sym) == Kind::Field) {
                        if ty.contains_dyn() {
                            self.instances.tracked_dyn.insert(sym);
                        } else if ty.holder_name().is_some_and(|n| holders.contains(n)) {
                            self.instances.holder_fields.insert(sym);
                        }
                    }
                }
            }
        }
        holders
    }

    pub(super) fn collect_instance_flow(
        &mut self,
        input: &SiteInputs<'_, 'a>,
        holders: &HashSet<String>,
        field_writes: &[LocatedWrite<'c, 'a>],
        dyn_flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        if holders.is_empty() {
            return;
        }
        let mut flow = Vec::new();
        let mut writes = HashMap::<Site, Vec<LiteralWrite<'c, 'a>>>::new();

        self.instance_writes(field_writes, &mut writes, &mut flow, dyn_flow);
        let returns = self.instance_returns(input, holders, &mut flow);
        self.instances.literals.extend(writes.keys().copied());
        self.index_accessors(returns, holders, &writes);
        self.instance_calls(input, holders, &writes, &mut flow, dyn_flow);
        for &(slot, ..) in &flow {
            self.instances
                .sites
                .entry(slot)
                .or_insert_with(|| Val::Set(BTreeSet::new()));
        }
        for &(slot, ..) in dyn_flow.iter() {
            if let DynSlot::InstField(site, field) = slot {
                self.instances
                    .dyn_fields
                    .entry((site, field))
                    .or_insert_with(|| Val::Set(BTreeSet::new()));
            }
        }
        self.solve_instance_flow(&flow);
    }

    fn instance_writes(
        &mut self,
        field_writes: &[LocatedWrite<'c, 'a>],
        writes: &mut Writes<'c, 'a>,
        flow: &mut Vec<DynFlow<'c, 'a>>,
        dyn_flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        for &(di, g, field, fw) in field_writes {
            let dyn_field = self.instances.tracked_dyn.contains(field);
            if !dyn_field {
                flow.push((DynSlot::Field(field), di, g, fw.field_at, &fw.value));
            }
            if let Some(at) = fw.struct_at {
                let site = (di, at);
                writes
                    .entry(site)
                    .or_default()
                    .push((field, fw.field_at, &fw.value));
                let dest = if dyn_field {
                    &mut *dyn_flow
                } else {
                    &mut *flow
                };
                dest.push((
                    DynSlot::InstField(site, field),
                    di,
                    g,
                    fw.field_at,
                    &fw.value,
                ));
            } else {
                self.instances.reassigned.insert(field);
            }
        }
    }

    fn instance_returns(
        &self,
        input: &SiteInputs<'_, 'a>,
        holders: &HashSet<String>,
        flow: &mut Vec<DynFlow<'c, 'a>>,
    ) -> HashMap<usize, Vec<&'c Shape>> {
        let is_holder = |ty: &Ty| ty.holder_name().is_some_and(|n| holders.contains(n));
        let mut returns = HashMap::<usize, Vec<&Shape>>::new();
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
            for (at, shape) in &syn.returns {
                if let Some(g) = owner(*at)
                    && let Some(ty) = self.fns[g].as_ref().and_then(|f| f.output.as_ref())
                    && (is_holder(ty) || ty.contains_dyn())
                    && !self.empty_return(di, shape, ty)
                {
                    returns.entry(g).or_default().push(shape);
                    if is_holder(ty) {
                        flow.push((DynSlot::Return(g), di, g, *at, shape));
                    }
                }
            }
        }
        returns
    }

    fn index_accessors(
        &mut self,
        returns: HashMap<usize, Vec<&Shape>>,
        holders: &HashSet<String>,
        writes: &Writes<'_, '_>,
    ) {
        let is_holder = |ty: &Ty| ty.holder_name().is_some_and(|n| holders.contains(n));
        for (g, shapes) in returns {
            let &[mut shape] = shapes.as_slice() else {
                continue;
            };
            let di = self.ctx.defs[g].doc;
            let fi = self.fns[g].as_ref().unwrap();
            if fi.inputs.first().is_some_and(|i| i.2) {
                let mut path = Vec::new();
                if self.getter_path(di, g, shape, &mut path).is_some()
                    && let Some((&last, prefix)) = path.split_last()
                    && (self.instances.holder_fields.contains(last)
                        || self.instances.tracked_dyn.contains(last))
                    && prefix
                        .iter()
                        .all(|field| self.instances.holder_fields.contains(field))
                {
                    self.instances.getters.insert(g, path);
                }
            }
            if fi.output.as_ref().is_some_and(is_holder) {
                while let Some(inner) = self.site_inner(di, shape) {
                    shape = inner;
                }
                if let Shape::Named(at) = *shape
                    && writes.contains_key(&(di, at))
                {
                    self.instances.constructors.insert(g, (di, at));
                }
            }
        }
    }

    fn instance_calls(
        &self,
        input: &SiteInputs<'_, 'a>,
        holders: &HashSet<String>,
        writes: &Writes<'c, 'a>,
        flow: &mut Vec<DynFlow<'c, 'a>>,
        dyn_flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        let is_holder = |ty: &Ty| ty.holder_name().is_some_and(|n| holders.contains(n));
        let callers: HashSet<_> = self
            .ctx
            .defs
            .iter()
            .enumerate()
            .filter_map(|(g, def)| {
                let fi = self.fns[g].as_ref()?;
                (self.instances.constructors.contains_key(&g)
                    || fi.inputs.iter().any(|(_, ty, _)| is_holder(ty)))
                .then_some(&*def.symbol)
            })
            .collect();
        for (di, doc) in self.ctx.ix.documents.iter().enumerate() {
            let Some(syn) = &self.ctx.syntax[di] else {
                continue;
            };
            let cfg = site_cfg_context(
                self.ctx.ws.package_of(&doc.path),
                input.resolved,
                input.target_cfg,
                false,
            );
            for r in &doc.refs {
                if !callers.contains(&*r.symbol) {
                    continue;
                }
                let Some(callee) = self.ctx.resolve(&r.symbol, di, r.at) else {
                    continue;
                };
                let Some(fi) = self.fns[callee].as_ref() else {
                    continue;
                };
                let ctor = self.instances.constructors.get(&callee);
                if (ctor.is_none() && !fi.inputs.iter().any(|(_, ty, _)| is_holder(ty)))
                    || !syn.cfg_active_at(r.at, &cfg)
                    || syn.use_ranges.iter().any(|u| u.contains(r.at))
                {
                    continue;
                }
                let Some(g) = self
                    .ctx
                    .enclosing(di, r.at)
                    .filter(|&g| self.ctx.is_graph(g))
                else {
                    continue;
                };
                let call = syn
                    .calls
                    .binary_search_by_key(&r.at, |c| c.at)
                    .ok()
                    .map(|i| &syn.calls[i]);

                let invocation = InstanceCall {
                    doc: di,
                    at: r.at,
                    caller: g,
                    callee,
                    call,
                    fi,
                };
                invocation.record_args(holders, flow);
                if let Some(site) = ctor.filter(|_| call.is_some()) {
                    self.constructor_fields(&invocation, *site, &writes[site], flow, dyn_flow);
                }
            }
        }
    }

    fn constructor_fields(
        &self,
        invocation: &InstanceCall<'_, 'c>,
        site: Site,
        writes: &[LiteralWrite<'c, 'a>],
        flow: &mut Vec<DynFlow<'c, 'a>>,
        dyn_flow: &mut Vec<DynFlow<'c, 'a>>,
    ) {
        let InstanceCall {
            doc: di,
            at: call_at,
            caller: g,
            callee,
            fi,
            call,
        } = *invocation;
        for &(field, at, sh) in writes {
            let (origin_doc, origin_fn, origin_at, origin) = match sh {
                Shape::Local(pos) if let Some(idx) = self.input_at(site.0, callee, *pos) => (
                    di,
                    g,
                    call_at,
                    argument(fi, call, idx).unwrap_or(&Shape::Other),
                ),
                _ => (site.0, callee, at, sh),
            };
            let dest = if self.instances.tracked_dyn.contains(field) {
                &mut *dyn_flow
            } else {
                &mut *flow
            };
            dest.push((
                DynSlot::InstField((di, call_at), field),
                origin_doc,
                origin_fn,
                origin_at,
                origin,
            ));
        }
    }

    fn solve_instance_flow(&mut self, flow: &[DynFlow<'_, 'a>]) {
        // Every tracked slot starts empty. An unresolved expression is already unknown,
        // so field reads can use their field-wide facts while origins are still propagating.
        loop {
            let mut changed = false;
            for &(slot, di, g, _, shape) in flow {
                if matches!(self.instances.sites[&slot], Val::Top) {
                    continue;
                }
                let sites = self.shape_sites(di, Some(g), shape, 0);
                changed |= self
                    .instances
                    .sites
                    .get_mut(&slot)
                    .unwrap()
                    .join(sites, |_| false);
            }
            if !changed {
                break;
            }
        }
        for value in self.instances.sites.values_mut() {
            if matches!(value, Val::Set(sites) if sites.is_empty()) {
                *value = Val::Top;
            }
        }
    }
}

struct InstanceCall<'f, 's> {
    doc: usize,
    at: Pos,
    caller: usize,
    callee: usize,
    call: Option<&'s Call>,
    fi: &'f FnInfo,
}

impl<'s> InstanceCall<'_, 's> {
    fn record_args(&self, holders: &HashSet<String>, flow: &mut Vec<DynFlow<'s, '_>>) {
        let Self {
            doc: di,
            at,
            caller: g,
            callee,
            fi,
            call,
        } = *self;
        let is_holder = |ty: &Ty| ty.holder_name().is_some_and(|n| holders.contains(n));
        for (idx, (_, ty, _)) in fi.inputs.iter().enumerate() {
            if is_holder(ty) {
                flow.push((
                    DynSlot::Input(callee, idx),
                    di,
                    g,
                    at,
                    argument(fi, call, idx).unwrap_or(&Shape::Other),
                ));
            }
        }
    }
}

fn argument<'s>(fi: &FnInfo, call: Option<&'s Call>, idx: usize) -> Option<&'s Shape> {
    let c = call?;
    if c.method && fi.inputs.first().is_some_and(|i| i.2) {
        idx.checked_sub(1)
            .map_or(c.recv.as_ref(), |i| c.shapes.get(i))
    } else {
        c.shapes.get(idx)
    }
}
