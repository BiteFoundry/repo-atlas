use super::*;

impl<'c, 'a> An<'c, 'a> {
    /// With bindings, expand leaves and follow dynamic local and field origins to concrete types.
    pub(super) fn eval_shape(
        &self,
        doc: usize,
        g: Option<usize>,
        s: &Shape,
        site: Pos,
        bindings: Option<&HashMap<ParamSlot, BTreeSet<Ty>>>,
        depth: usize,
    ) -> Option<ShapeType> {
        if bindings.is_some() && depth > 8 {
            return None;
        }

        ShapeEval {
            an: self,
            doc,
            g,
            site,
            bindings,
            depth,
        }
        .shape(s)
    }

    fn project_local(
        &self,
        doc: usize,
        init: &Shape,
        projections: &[BindProjection],
        eval: impl Fn(&Shape) -> Option<ShapeType>,
    ) -> Option<ShapeType> {
        let mut projections = projections;
        let mut value = None;
        while let Some((&step, rest)) = projections.split_first() {
            projections = rest;
            value = Some(match step {
                BindProjection::Field(at) => {
                    self.dyn_value(self.field_dyn.get(self.ctx.symbol_at(doc, at)?))?
                }
                BindProjection::Variant(at, idx) => {
                    let sym = self.ctx.symbol_at(doc, at)?;
                    if idx == 0
                        && (core_variant(sym, "/Option#Some#") || core_variant(sym, "/Result#Ok#"))
                    {
                        value
                            .or_else(|| eval(init))?
                            .project(|t| receiver_output(t, "unwrap"))?
                    } else if self.ctx.ix.kind(sym) == Kind::Variant {
                        self.dyn_value(self.variant_dyn.get(&(sym, idx)))?
                    } else {
                        return None;
                    }
                }
                BindProjection::Tuple(idx) => value.or_else(|| eval(init))?.project(|t| match t
                    .strip_refs()
                {
                    Ty::Tuple(elems) => elems.get(idx).cloned(),
                    _ => None,
                })?,
            });
        }
        value.or_else(|| eval(init))
    }

    pub(super) fn dyn_value(&self, value: Option<&Val>) -> Option<ShapeType> {
        match value {
            Some(Val::Set(types)) => Some(ShapeType::Concrete(types.clone())),
            None if !self.empty_is_top => Some(ShapeType::Concrete(BTreeSet::new())),
            _ => None,
        }
    }

    pub(super) fn instance_dyn(
        &self,
        field: &str,
        sites: Option<BTreeSet<Site>>,
    ) -> Option<ShapeType> {
        if !self.instances.reassigned.contains(field)
            && let Some(sites) = sites
            && let Some(types) = site_union(sites, |site| {
                match self.instances.dyn_fields.get(&(site, field))? {
                    Val::Set(types) if !types.is_empty() || !self.empty_is_top => {
                        Some(types.clone())
                    }
                    _ => None,
                }
            })
        {
            return Some(ShapeType::Concrete(types));
        }
        self.dyn_value(self.field_dyn.get(field))
    }

    pub(super) fn eval_shape_with_ctx(
        &self,
        doc: usize,
        g: Option<usize>,
        s: &Shape,
        site: Pos,
        bindings: &HashMap<ParamSlot, BTreeSet<Ty>>,
        depth: usize,
    ) -> Option<BTreeSet<Ty>> {
        match self.eval_shape(doc, g, s, site, Some(bindings), depth)? {
            ShapeType::Concrete(ts) => Some(ts),
            ShapeType::Symbolic(_) => unreachable!("evaluated with bindings"),
        }
    }

    pub(super) fn expand_with_ctx(
        &self,
        t: &Ty,
        g: Option<usize>,
        param_ctx: &HashMap<ParamSlot, BTreeSet<Ty>>,
    ) -> Option<Vec<Ty>> {
        let mut ps = Vec::new();
        t.params(&mut ps);
        if ps.is_empty() {
            return Some(vec![t.clone()]);
        }
        let ctx = self.ctx_of(g);
        let mut choices: Vec<(Pid, Vec<Ty>)> = Vec::new();
        let mut n = 1usize;
        for p in ps {
            let vals = if let Some(bound) = param_ctx.get(&ParamSlot::TypeParam(p)) {
                bound.iter().cloned().collect::<Vec<_>>()
            } else {
                match (g, ctx.contains(&p)) {
                    (Some(g), true) => match self.inst.get(&(g, p)) {
                        Some(Val::Set(s)) if !s.is_empty() => s.iter().cloned().collect(),
                        _ => return None,
                    },
                    _ => return None,
                }
            };
            n = n.saturating_mul(vals.len());
            if n > SET_MAX {
                return None;
            }
            choices.push((p, vals));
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
        Some(
            out.iter()
                .map(|m| t.subst(&|p| m.get(&p).cloned().unwrap_or(Ty::Top)))
                .collect(),
        )
    }
}

pub(super) struct ShapeEval<'s, 'c, 'a> {
    pub(super) an: &'s An<'c, 'a>,
    pub(super) doc: usize,
    pub(super) g: Option<usize>,
    site: Pos,
    pub(super) bindings: Option<&'s HashMap<ParamSlot, BTreeSet<Ty>>>,
    depth: usize,
}

impl ShapeEval<'_, '_, '_> {
    pub(super) fn eval(&self, shape: &Shape) -> Option<ShapeType> {
        self.an.eval_shape(
            self.doc,
            self.g,
            shape,
            self.site,
            self.bindings,
            self.depth + 1,
        )
    }

    pub(super) fn leaf(&self, ty: Ty) -> Option<ShapeType> {
        let Some(bindings) = self.bindings else {
            return Some(ShapeType::Symbolic(ty));
        };
        let expanded = self.an.expand_with_ctx(&ty, self.g, bindings)?;
        if expanded.is_empty()
            || expanded
                .iter()
                .any(|t| matches!(t, Ty::Top | Ty::Opaque) || t.contains_dyn())
        {
            return None;
        }
        Some(ShapeType::Concrete(expanded.into_iter().collect()))
    }

    fn named(&self, p: Pos) -> Option<ShapeType> {
        let Self {
            an, doc, bindings, ..
        } = *self;
        let sym = an.ctx.symbol_at(doc, p);
        if bindings.is_some() && sym.is_some_and(|sym| core_variant(sym, "/Option#None#")) {
            return Some(ShapeType::Concrete(BTreeSet::new()));
        }
        self.leaf(sym.map_or(Ty::Top, |x| an.named_of(x)))
    }

    fn shape(&self, s: &Shape) -> Option<ShapeType> {
        match s {
            Shape::Local(p) => self.local(*p),
            Shape::Field(base, p) => self.field(base, *p),
            Shape::Ref(inner) => Some(self.eval(inner)?.map(|t| Ty::Ref(Box::new(t)))),
            Shape::Deref(inner) => Some(self.eval(inner)?.map(|t| t.peel().cloned().unwrap_or(t))),
            Shape::Try(inner) => {
                let value = self.eval(inner)?;
                if self.bindings.is_none() {
                    return Some(value);
                }
                value.project(|t| receiver_output(t, "unwrap"))
            }
            Shape::Named(p) => self.named(*p),
            Shape::CallPath(p, arg) => self.call_path(*p, arg.as_deref()),
            Shape::MethodCall(recv, name, at) => self.method(recv, name, *at),
            Shape::Cast(inner, t) => self.cast(inner, t),
            Shape::Tuple(elems) => self.tuple(elems),
            Shape::Alternatives(arms) if self.bindings.is_some() => self.alternatives(arms),
            Shape::Alternatives(_) | Shape::Closure(_) | Shape::Other => self.leaf(Ty::Top),
        }
    }

    fn local(&self, p: Pos) -> Option<ShapeType> {
        let Self {
            an,
            doc,
            g,
            bindings,
            ..
        } = *self;
        let Some(sym) = an.local_occ(doc, p) else {
            return self.named(p);
        };
        if let Some(param_ctx) = bindings
            && let Some(&def) = an.local_defs[doc].get(sym)
            && let Some(fi) = g.and_then(|g| an.fns[g].as_ref())
            && let Some(idx) = fi.inputs.iter().position(|(ip, _, _)| *ip == Some(def))
        {
            if fi.inputs[idx].1.contains_dyn() && an.local_inits[doc].contains_key(sym) {
                return None;
            }
            if let Some(bound) = param_ctx.get(&ParamSlot::DynParam(idx)) {
                return Some(ShapeType::Concrete(bound.clone()));
            }
            if fi.inputs[idx].1.contains_dyn() {
                return an.dyn_value(an.param_dyn.get(&(g?, idx)));
            }
            return self.leaf(fi.inputs[idx].1.clone());
        }

        self.local_value(sym)
    }

    fn local_value(&self, sym: &str) -> Option<ShapeType> {
        let Self {
            an,
            doc,
            g,
            bindings,
            ..
        } = *self;
        let ty = an.local_type(doc, g, sym);
        if bindings.is_some()
            && (ty.contains_dyn() || ty == Ty::Top)
            && !an.local_inits[doc].contains_key(sym)
            && let Some(def) = an.local_defs[doc].get(sym)
            && let Some(&(closure, idx)) = an.closure_params.get(&(doc, *def))
        {
            return an.dyn_value(an.closure_param_dyn.get(&(doc, closure, idx)));
        }
        if bindings.is_none() || (!ty.contains_dyn() && ty != Ty::Top) {
            return self.leaf(ty);
        }
        let mut out = BTreeSet::new();
        for (init, projections) in an.local_inits[doc].get(sym)? {
            let ShapeType::Concrete(vals) =
                an.project_local(doc, init, projections, |sh| self.eval(sh))?
            else {
                unreachable!("evaluated with bindings");
            };
            out.extend(vals);
            if out.len() > SET_MAX {
                return None;
            }
        }
        Some(ShapeType::Concrete(out))
    }

    fn field(&self, base: &Shape, p: Pos) -> Option<ShapeType> {
        let Self {
            an,
            doc,
            g,
            bindings,
            site,
            ..
        } = *self;
        let ty = an.field_type(doc, g, base, p, site);
        if bindings.is_some() && ty.contains_dyn() {
            let field = an.ctx.symbol_at(doc, p)?;
            let sites = an
                .instances
                .tracked_dyn
                .contains(field)
                .then(|| an.shape_sites(doc, g, base, 0))
                .flatten();
            return an.instance_dyn(field, sites);
        }
        self.leaf(ty)
    }

    fn cast(&self, inner: &Shape, t: &TyRaw) -> Option<ShapeType> {
        let Self {
            an,
            g,
            doc,
            site,
            bindings,
            ..
        } = *self;
        let self_ty = g
            .and_then(|g| an.fns[g].as_ref())
            .and_then(|f| f.self_ty.as_ref());
        let cast_ty = an.resolve(t, doc, site, self_ty, &HashMap::new(), 0);
        if cast_ty.contains_dyn() {
            if bindings.is_some() {
                return self.eval(inner);
            }
            let it = an.type_of(doc, g, inner, site);
            if it != Ty::Top && !it.contains_dyn() {
                return self.leaf(it);
            }
        }
        self.leaf(cast_ty)
    }

    fn tuple(&self, elems: &[Shape]) -> Option<ShapeType> {
        let Self {
            an, doc, g, site, ..
        } = *self;
        if self.bindings.is_none() {
            return self.leaf(Ty::Tuple(
                elems.iter().map(|e| an.type_of(doc, g, e, site)).collect(),
            ));
        }
        // An unknown sibling must not erase the types of other tuple elements.
        let mut tuples = vec![Vec::new()];
        for elem in elems {
            let ts = match self.eval(elem) {
                Some(ShapeType::Concrete(ts)) => ts,
                None if an.empty_is_top || matches!(elem, Shape::Other) => {
                    BTreeSet::from([Ty::Top])
                }
                _ => return None,
            };
            if tuples.len() * ts.len() > SET_MAX {
                return None;
            }
            tuples = tuples
                .into_iter()
                .flat_map(|prefix| {
                    ts.iter().map(move |t| {
                        let mut tuple = prefix.clone();
                        tuple.push(t.clone());
                        tuple
                    })
                })
                .collect();
        }
        Some(ShapeType::Concrete(
            tuples.into_iter().map(Ty::Tuple).collect(),
        ))
    }

    fn alternatives(&self, arms: &[Shape]) -> Option<ShapeType> {
        let mut out = BTreeSet::new();
        for arm in arms {
            let ShapeType::Concrete(ts) = self.eval(arm)? else {
                unreachable!()
            };
            out.extend(ts);
            if out.len() > SET_MAX {
                return None;
            }
        }
        Some(ShapeType::Concrete(out))
    }
}
