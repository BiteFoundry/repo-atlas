use super::*;

impl<'c, 'a> An<'c, 'a> {
    fn impl_receiver(&self, site: &DynSite, raw: Ty, exact: bool) -> Option<Ty> {
        if exact {
            return (!matches!(raw, Ty::Top | Ty::Dyn | Ty::Opaque)
                && self.trait_has_impl_for(site, &raw))
            .then_some(raw);
        }
        let mut cur = raw;
        loop {
            if let Ty::Ref(t) = cur {
                cur = *t;
            }
            if matches!(cur, Ty::Top | Ty::Dyn | Ty::Opaque) {
                return None;
            }
            if self.trait_has_impl_for(site, &cur.tops()) {
                return Some(cur);
            }
            cur = cur.peel()?.clone();
        }
    }

    pub(super) fn select_concrete(
        &self,
        site: &DynSite,
        types: BTreeSet<Ty>,
        exact: bool,
    ) -> Option<(HashSet<usize>, bool)> {
        let mut allowed = HashSet::new();
        let mut needs_default = false;
        for raw in types {
            let cur = self.impl_receiver(site, raw, exact)?;
            let mut matched = false;
            for &f in &site.impls {
                if self.fns[f]
                    .as_ref()
                    .and_then(|fi| fi.self_ty.as_ref())
                    .is_none_or(|p| matches(p, &cur))
                {
                    allowed.insert(f);
                    matched = true;
                }
            }
            needs_default |= !matched;
        }
        Some((allowed, needs_default))
    }

    /// Whether the trait (several traits can share a name) has an implementation for `t`.
    fn trait_has_impl_for(&self, s: &DynSite, t: &Ty) -> bool {
        let any = |m: &HashMap<String, Vec<Ty>>, k: &str| {
            m.get(k).is_some_and(|v| v.iter().any(|p| matches(p, t)))
        };
        any(&self.trait_pats, &s.trait_sym) || any(&self.trait_pats_unnamed, &s.trait_)
    }

    fn selection_receiver(&self, s: &DynSite, pre: &DynPre) -> Option<Ty> {
        let mut st = pre.self_ty.clone();
        if !pre.exact {
            // method call: `&self` methods take the receiver's referent, then auto-deref
            loop {
                let c = match &st {
                    Ty::Ref(t) => (**t).clone(),
                    t => t.clone(),
                };
                match &c {
                    Ty::Param(_) => {
                        st = c;
                        break;
                    }
                    Ty::Top | Ty::Dyn | Ty::Opaque => return None,
                    _ if self.trait_has_impl_for(s, &c.tops()) => {
                        st = c;
                        break;
                    }
                    _ => st = c.peel()?.clone(),
                }
            }
        }
        Some(st)
    }

    pub(super) fn select(&self, s: &DynSite, pre: &DynPre) -> Sel {
        let Some(st) = self.selection_receiver(s, pre) else {
            return Sel::All;
        };
        let mut out = Vec::new();
        for x in self.expand(&st, pre.g) {
            if matches!(x, Ty::Top | Ty::Dyn | Ty::Opaque) || !self.trait_has_impl_for(s, &x) {
                return Sel::All;
            }
            for &f in &s.impls {
                let pat = self.fns[f].as_ref().and_then(|fi| fi.self_ty.as_ref());
                if pat.is_none_or(|p| matches(p, &x)) {
                    out.push((f, x.clone()));
                }
            }
        }
        Sel::Some(out)
    }

    fn trait_args_at(&self, site: &DynSite) -> Option<&[TyRaw]> {
        let syn = self.ctx.syntax[site.doc].as_ref()?;
        let i = syn.calls.partition_point(|c| c.at < site.at);
        let call = syn.calls.get(i).filter(|c| c.at == site.at)?;
        let matches_trait = |at| self.ctx.symbol_at(site.doc, at) == Some(site.trait_sym.as_str());
        let by_generic = |name: &str| {
            syn.generics
                .iter()
                .filter(|g| g.range.contains(site.at))
                .flat_map(|g| &g.trait_bounds)
                .find(|(n, b)| n == name && matches_trait(b.at))
                .map(|(_, b)| b.args.as_slice())
        };
        if let Some(q) = &call.qual {
            if matches_trait(q.at) {
                return Some(&q.args);
            }
            if let Some(args) = by_generic(&q.name) {
                return Some(args);
            }
        }
        let mut ty = self.receiver_type(site, call)?;
        loop {
            match ty {
                TyRaw::Ref(inner) => ty = inner,
                TyRaw::Path { name, args, .. } if matches!(name.as_str(), "Box" | "Arc" | "Rc") => {
                    ty = args.first()?
                }
                TyRaw::Dyn(bounds) => {
                    return bounds
                        .iter()
                        .find(|b| matches_trait(b.at))
                        .map(|b| b.args.as_slice());
                }
                TyRaw::Path { name, segs: 1, .. } => return by_generic(name),
                _ => return None,
            }
        }
    }

    fn receiver_type<'s>(&'s self, site: &DynSite, call: &'s Call) -> Option<&'s TyRaw> {
        let syn = self.ctx.syntax[site.doc].as_ref()?;
        let mut recv = if call.method {
            call.recv.as_ref()?
        } else {
            call.shapes.first()?
        };
        Some(loop {
            match recv {
                Shape::Ref(inner) | Shape::Deref(inner) => recv = inner,
                Shape::Cast(_, raw) => break raw.as_ref(),
                Shape::Local(at) => {
                    let doc = &self.ctx.ix.documents[site.doc];
                    let i = doc.local_occ.partition_point(|(p, _, _)| p < at);
                    let (_, sym, _) = doc.local_occ.get(i).filter(|(p, _, _)| p == at)?;
                    let pos = *self.local_defs[site.doc].get(sym.as_ref())?;
                    let f = &self.ctx.defs[self.ctx.enclosing(site.doc, site.at)?];
                    break &syn
                        .fn_sig_at(f.at)?
                        .inputs
                        .iter()
                        .find(|inp| inp.at == Some(pos))?
                        .ty;
                }
                _ => return None,
            }
        })
    }

    pub(super) fn narrow_trait_args(&self, site: &mut DynSite) {
        let Some(args) = self.trait_args_at(site).filter(|args| !args.is_empty()) else {
            return;
        };
        let resolve = |raw, doc, at| self.resolve(raw, doc, at, None, &HashMap::new(), 0).tops();
        let args: Vec<_> = args
            .iter()
            .map(|raw| resolve(raw, site.doc, site.at))
            .collect();
        site.impls.retain(|&i| {
            let d = &self.ctx.defs[i];
            crate::implicit_drop::innermost_impl(self.ctx, d.doc, d.at).is_none_or(|(_, im)| {
                im.trait_args
                    .iter()
                    .zip(&args)
                    .all(|(raw, given)| matches(&resolve(raw, d.doc, d.at), given))
            })
        });
    }

    /// A trait call's receiver (or the type it names) and argument types, read once before the
    /// fixed point; `None` when the call cannot be read.
    pub(super) fn dyn_pre(&self, s: &DynSite) -> Option<DynPre> {
        let ctx = self.ctx;
        let syn = ctx.syntax[s.doc].as_ref()?;
        let i = syn.calls.partition_point(|c| c.at < s.at);
        let call = syn.calls.get(i).filter(|c| c.at == s.at)?;
        let g = ctx.enclosing(s.doc, s.at);
        let ty = |sh: &Shape| self.type_of(s.doc, g, sh, s.at);
        let self_ty = g
            .and_then(|g| self.fns[g].as_ref())
            .and_then(|x| x.self_ty.clone());
        let (st, exact, args) = if call.method {
            (
                ty(call.recv.as_ref()?),
                false,
                call.shapes.iter().map(ty).collect(),
            )
        } else {
            let q = call.qual.as_ref()?;
            let rest: Vec<Ty> = call.shapes.iter().skip(1).map(ty).collect();
            if let Some(t) = &q.qself {
                (
                    self.resolve(t, s.doc, s.at, self_ty.as_ref(), &HashMap::new(), 0),
                    true,
                    rest,
                )
            } else if q.name == "Self" {
                (self_ty.clone().unwrap_or(Ty::Top), true, rest)
            } else if let Some(p) = self.lookup(s.doc, q.at, &q.name) {
                (Ty::Param(p), true, rest)
            } else if ctx
                .symbol_at(s.doc, q.at)
                .is_some_and(|x| ctx.ix.kind(x) == Kind::Trait)
            {
                (ty(call.shapes.first()?), false, rest)
            } else {
                return None;
            }
        };
        Some(DynPre {
            g,
            self_ty: st,
            exact,
            args,
        })
    }
}

impl<'c, 'a> Solver<'c, 'a> {
    /// Evaluates a trait call site `site` under the enclosing function's active type bindings
    /// `param_ctx`. Returns `None` when the receiver cannot be narrowed (conservative: allow all
    /// overrides and default method), or `Some((allowed_overrides, needs_default))`.
    pub(crate) fn select_for_site(
        &self,
        site: &DynSite,
        param_ctx: &HashMap<ParamSlot, BTreeSet<Ty>>,
    ) -> Option<(HashSet<usize>, bool)> {
        if !self.converged {
            return None;
        }
        let syn = self.an.ctx.syntax[site.doc].as_ref()?;
        let i = syn.calls.partition_point(|c| c.at < site.at);
        let call = syn.calls.get(i).filter(|c| c.at == site.at)?;
        let g = self.an.ctx.enclosing(site.doc, site.at);
        let self_ty = g
            .and_then(|g| self.an.fns[g].as_ref())
            .and_then(|x| x.self_ty.clone());

        let (concrete_tys, exact): (BTreeSet<Ty>, bool) = if call.method {
            let recv = call.recv.as_ref()?;
            (
                self.an
                    .eval_shape_with_ctx(site.doc, g, recv, site.at, param_ctx, 0)?,
                false,
            )
        } else {
            let q = call.qual.as_ref()?;
            if let Some(t) = &q.qself {
                let rt =
                    self.an
                        .resolve(t, site.doc, site.at, self_ty.as_ref(), &HashMap::new(), 0);
                (
                    self.an
                        .expand_with_ctx(&rt, g, param_ctx)?
                        .into_iter()
                        .collect(),
                    true,
                )
            } else if q.name == "Self" {
                let st = self_ty?;
                (
                    self.an
                        .expand_with_ctx(&st, g, param_ctx)?
                        .into_iter()
                        .collect(),
                    true,
                )
            } else if let Some(p) = self.an.lookup(site.doc, q.at, &q.name) {
                (
                    self.an
                        .expand_with_ctx(&Ty::Param(p), g, param_ctx)?
                        .into_iter()
                        .collect(),
                    true,
                )
            } else if self
                .an
                .ctx
                .symbol_at(site.doc, q.at)
                .is_some_and(|x| self.an.ctx.ix.kind(x) == Kind::Trait)
            {
                let s0 = call.shapes.first()?;
                (
                    self.an
                        .eval_shape_with_ctx(site.doc, g, s0, site.at, param_ctx, 0)?,
                    false,
                )
            } else {
                return None;
            }
        };

        if concrete_tys.is_empty() {
            return None;
        }
        self.an.select_concrete(site, concrete_tys, exact)
    }

    /// Evaluates the concrete receiver types at default-method `site` that actually inherit the
    /// default implementation (i.e. do not match any override in `site.impls`), so context
    /// specialization can forward `Self` (`DynParam(0)`) into the default method body.
    pub(crate) fn default_receiver_types_for_site(
        &self,
        site: &DynSite,
        param_ctx: &HashMap<ParamSlot, BTreeSet<Ty>>,
    ) -> Option<BTreeSet<Ty>> {
        if !self.converged {
            return None;
        }
        let syn = self.an.ctx.syntax[site.doc].as_ref()?;
        let i = syn.calls.partition_point(|c| c.at < site.at);
        let call = syn.calls.get(i).filter(|c| c.at == site.at)?;
        let g = self.an.ctx.enclosing(site.doc, site.at);
        let recv = if call.method {
            call.recv.as_ref()?
        } else {
            call.shapes.first()?
        };
        let concrete_tys = self
            .an
            .eval_shape_with_ctx(site.doc, g, recv, site.at, param_ctx, 0)?;
        if concrete_tys.is_empty() {
            return None;
        }
        let mut out = BTreeSet::new();
        for raw_ty in concrete_tys {
            let mut cur = raw_ty;
            loop {
                let c = match &cur {
                    Ty::Ref(t) => (**t).clone(),
                    t => t.clone(),
                };
                if matches!(c, Ty::Top | Ty::Dyn | Ty::Opaque) {
                    return None;
                }
                if self.an.trait_has_impl_for(site, &c.tops()) {
                    cur = c;
                    break;
                }
                cur = c.peel()?.clone();
            }
            let overridden = site.impls.iter().any(|&f| {
                self.an.fns[f]
                    .as_ref()
                    .and_then(|fi| fi.self_ty.as_ref())
                    .is_none_or(|p| matches(p, &cur))
            });
            if !overridden {
                out.insert(cur);
            }
        }
        (!out.is_empty() && out.len() <= SET_MAX).then_some(out)
    }
}
