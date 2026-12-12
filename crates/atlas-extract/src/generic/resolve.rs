use super::*;

impl<'c, 'a> An<'c, 'a> {
    fn pid(&mut self, doc: usize, at: Pos) -> Pid {
        let n = self.pids.len() as Pid;
        *self.pids.entry((doc, at)).or_insert(n)
    }

    /// Owners whose item holds `at`, innermost first.
    fn owners_at(&self, doc: usize, at: Pos) -> impl Iterator<Item = &(Range, Vec<(String, Pid)>)> {
        let v = &self.owners[doc];
        let n = v.partition_point(|(r, _)| r.start <= at);
        v[..n].iter().rev().filter(move |(r, _)| r.contains(at))
    }

    pub(super) fn lookup(&self, doc: usize, at: Pos, name: &str) -> Option<Pid> {
        self.owners_at(doc, at)
            .find_map(|(_, ps)| ps.iter().find(|(n, _)| n == name).map(|(_, p)| *p))
    }

    pub(super) fn resolve(
        &self,
        t: &TyRaw,
        doc: usize,
        at: Pos,
        self_ty: Option<&Ty>,
        anon: &HashMap<Pos, Pid>,
        depth: usize,
    ) -> Ty {
        if depth > DEPTH_MAX {
            return Ty::Top;
        }
        let r = |t: &TyRaw| self.resolve(t, doc, at, self_ty, anon, depth + 1);
        match t {
            TyRaw::Path {
                first,
                name,
                segs,
                args,
                qself,
                at: type_at,
            } => {
                if *qself || self.is_projection(doc, at, first, *segs) {
                    return Ty::Top;
                }
                if args.is_empty() {
                    if *segs == 1
                        && let Some(ty) = self.parameter_type(doc, at, name, self_ty)
                    {
                        return ty;
                    }
                    if let Some(ty) = self.alias_type(doc, *type_at, anon, depth) {
                        return ty;
                    }
                }

                Ty::Named(name.clone(), args.iter().map(r).collect())
            }

            TyRaw::Ref(t) => Ty::Ref(Box::new(r(t))),
            TyRaw::Slice(t) | TyRaw::Array(t, _) => Ty::Slice(Box::new(r(t))),
            TyRaw::Tuple(v) => Ty::Tuple(v.iter().map(r).collect()),
            TyRaw::Dyn(_) => Ty::Dyn,
            TyRaw::Impl(p) => anon.get(p).map_or(Ty::Top, |&x| Ty::Param(x)),
            TyRaw::Other => Ty::Opaque,
        }
    }

    // Projections such as T::Output and Self::Item are not followed.
    fn is_projection(&self, doc: usize, at: Pos, first: &str, segs: usize) -> bool {
        segs > 1 && (first == "Self" || self.lookup(doc, at, first).is_some())
    }

    fn parameter_type(&self, doc: usize, at: Pos, name: &str, self_ty: Option<&Ty>) -> Option<Ty> {
        if name == "Self" {
            return Some(self_ty.cloned().unwrap_or(Ty::Top));
        }
        self.lookup(doc, at, name).map(Ty::Param)
    }
    fn alias_type(
        &self,
        doc: usize,
        at: Pos,
        anon: &HashMap<Pos, Pid>,
        depth: usize,
    ) -> Option<Ty> {
        let sym = self.ctx.symbol_at(doc, at)?;
        let &(alias_doc, alias_at) = self.def_loc.get(sym)?;
        let alias = self.ctx.syntax[alias_doc]
            .as_ref()?
            .type_items
            .iter()
            .find(|item| item.at == alias_at)?;
        if !alias.type_params.is_empty() {
            return None;
        }
        Some(self.resolve(
            alias.alias_target.as_ref()?,
            alias_doc,
            alias_at,
            None,
            anon,
            depth + 1,
        ))
    }

    fn fn_info(&mut self, i: usize) -> Option<FnInfo> {
        let ctx = self.ctx;
        let d = &ctx.defs[i];
        let (doc, at) = (d.doc, d.at);
        let syn = ctx.syntax[doc].as_ref()?;
        let sig = syn.fn_sigs.iter().find(|s| s.at == at)?.clone();
        let imp = syn
            .impls
            .iter()
            .filter(|im| im.range.contains(at))
            .max_by_key(|im| im.range.start)
            .cloned();
        let none = HashMap::new();
        let self_ty = imp
            .as_ref()
            .map(|im| self.resolve(&im.self_ty, doc, at, None, &none, 0));
        let mut anon = HashMap::new();
        fn impls_in(t: &TyRaw, out: &mut Vec<Pos>) {
            match t {
                TyRaw::Impl(p) => out.push(*p),
                TyRaw::Path { args, .. } | TyRaw::Tuple(args) => {
                    args.iter().for_each(|a| impls_in(a, out))
                }
                TyRaw::Ref(t) | TyRaw::Slice(t) | TyRaw::Array(t, _) => impls_in(t, out),
                TyRaw::Dyn(_) | TyRaw::Other => {}
            }
        }
        let mut at_impl = Vec::new();
        for inp in &sig.inputs {
            impls_in(&inp.ty, &mut at_impl);
        }
        for p in at_impl {
            let x = self.pid(doc, p);
            anon.insert(p, x);
        }
        let inputs = sig
            .inputs
            .iter()
            .map(|inp| {
                (
                    inp.at,
                    self.resolve(&inp.ty, doc, at, self_ty.as_ref(), &anon, 0),
                    inp.is_self,
                )
            })
            .collect();
        let output = sig
            .output
            .as_ref()
            .map(|o| self.resolve(o, doc, at, self_ty.as_ref(), &anon, 0));
        let own = sig
            .generics
            .iter()
            .filter_map(|(_, p)| self.pids.get(&(doc, *p)).copied())
            .collect();
        let mut scope: Vec<Pid> = self
            .owners_at(doc, at)
            .flat_map(|(_, ps)| ps.iter().map(|(_, p)| *p))
            .collect();
        scope.extend(anon.values().copied());
        scope.sort_unstable();
        scope.dedup();
        let foreign_trait =
            imp.as_ref()
                .and_then(|im| im.trait_.as_ref())
                .is_some_and(|(_, tp)| {
                    !ctx.symbol_at(doc, *tp)
                        .and_then(Symbol::parse)
                        .is_some_and(|s| self.members.contains(s.package.as_str()))
                });
        Some(FnInfo {
            self_ty,
            inputs,
            output,
            own,
            ctx: scope,
            foreign_trait,
        })
    }

    /// The type a symbol names as a value: a unit or tuple struct, an enum variant.
    pub(super) fn named_of(&self, sym: &str) -> Ty {
        let Some(s) = Symbol::parse(sym) else {
            return Ty::Top;
        };
        let types: Vec<&str> = s
            .descriptors
            .iter()
            .filter_map(|d| match d {
                Desc::Type(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let name = match self.ctx.ix.kind(sym) {
            Kind::Type => types.last(),
            Kind::Variant => types.len().checked_sub(2).and_then(|i| types.get(i)),
            _ => None,
        };
        name.map_or(Ty::Top, |n| Ty::Named((*n).to_string(), Vec::new()))
    }

    pub(super) fn local_type(&self, doc: usize, g: Option<usize>, sym: &str) -> Ty {
        let Some(&def) = self.local_defs[doc].get(sym) else {
            return Ty::Top;
        };
        let gi = g.and_then(|g| self.fns[g].as_ref());
        if let Some(fi) = gi
            && let Some((_, t, _)) = fi.inputs.iter().find(|(p, _, _)| *p == Some(def))
        {
            return t.clone();
        }
        let info = self.ctx.ix.documents[doc].local_info.get(sym);
        let Some(sig) = info
            .filter(|i| i.kind != LocalKind::TypeParam)
            .and_then(|i| i.sig.as_deref())
        else {
            return Ty::Top;
        };
        let s = sig.strip_prefix("let ").unwrap_or(sig);
        let s = s.strip_prefix("mut ").unwrap_or(s);
        let Some((_, text)) = s.split_once(": ") else {
            return Ty::Top;
        };
        let Some(raw) = crate::syntax::parse_type(text) else {
            return Ty::Top;
        };
        let self_ty = gi.and_then(|f| f.self_ty.as_ref());
        self.resolve(&raw, doc, def, self_ty, &HashMap::new(), 0)
    }

    pub(super) fn field_type(
        &self,
        doc: usize,
        g: Option<usize>,
        base: &Shape,
        at: Pos,
        site: Pos,
    ) -> Ty {
        let Some(sym) = self.ctx.symbol_at(doc, at) else {
            return Ty::Top;
        };
        let (Some(info), Some(&(fdoc, fpos))) =
            (self.ctx.ix.symbols.get(sym), self.def_loc.get(sym))
        else {
            return Ty::Top;
        };
        let Some(raw) = info
            .sig
            .as_deref()
            .and_then(|s| s.split_once(": "))
            .and_then(|(_, t)| crate::syntax::parse_type(t))
        else {
            return Ty::Top;
        };
        let fty = self.resolve(&raw, fdoc, fpos, None, &HashMap::new(), 0);
        if !fty.has_params() {
            return fty;
        }
        // the struct's own parameters take the receiver's type arguments
        let Some((_, params)) = self.owners_at(fdoc, fpos).next() else {
            return fty.tops();
        };
        let owner = Symbol::parse(sym).and_then(|s| {
            s.descriptors.iter().rev().find_map(|d| match d {
                Desc::Type(t) => Some(t.clone()),
                _ => None,
            })
        });
        let base_ty = self.type_of(doc, g, base, site);
        let mut b = base_ty.strip_refs();
        let args = loop {
            match b {
                Ty::Named(n, a) if Some(n) == owner.as_ref() => break Some(a.clone()),
                _ => match b.peel() {
                    Some(n) => b = n.strip_refs(),
                    None => break None,
                },
            }
        };
        let params: Vec<Pid> = params.iter().map(|(_, p)| *p).collect();
        fty.subst(&|p| match (&args, params.iter().position(|&q| q == p)) {
            (Some(a), Some(k)) => a.get(k).cloned().unwrap_or(Ty::Top),
            _ => Ty::Top,
        })
    }

    /// An expression's type in the code of `g`, with `g`'s type parameters in it.
    pub(super) fn type_of(&self, doc: usize, g: Option<usize>, s: &Shape, site: Pos) -> Ty {
        self.eval_shape(doc, g, s, site, None, 0)
            .map_or(Ty::Top, ShapeType::symbolic)
    }

    pub(super) fn local_occ(&self, doc: usize, at: Pos) -> Option<&'a str> {
        let occs = &self.ctx.ix.documents[doc].local_occ;
        let i = occs.partition_point(|(p, _, _)| *p < at);
        occs.get(i)
            .filter(|(p, _, _)| *p == at)
            .map(|(_, sym, _)| &**sym)
    }

    /// The state before any call is read: each document's type parameters and definitions, what
    /// every function takes, and the self types of each trait's implementations.
    pub(super) fn new(ctx: &'c Ctx<'a>, members: &'c HashSet<&'c str>) -> Self {
        let ix = ctx.ix;
        let mut an = An {
            ctx,
            members,
            pids: HashMap::new(),
            owners: Vec::new(),
            local_defs: Vec::new(),
            local_inits: Vec::new(),
            def_loc: HashMap::new(),
            fns: Vec::new(),
            trait_pats: HashMap::new(),
            trait_pats_unnamed: HashMap::new(),
            inst: HashMap::new(),
            field_dyn: HashMap::new(),
            instances: Instances::default(),
            variant_dyn: HashMap::new(),
            closure_param_dyn: HashMap::new(),
            closure_params: HashMap::new(),
            dyn_return_sites: HashMap::new(),
            return_dyn: HashMap::new(),
            param_dyn: HashMap::new(),
            empty_is_top: false,
        };
        for (di, d) in ix.documents.iter().enumerate() {
            let mut v = Vec::new();
            if let Some(s) = ctx.syntax[di].as_ref() {
                for o in &s.generics {
                    let ps = o
                        .params
                        .iter()
                        .map(|(n, p)| (n.clone(), an.pid(di, *p)))
                        .collect();
                    v.push((o.range, ps));
                }
                for cl in &s.callable.closures {
                    for (idx, &pos) in cl.params.iter().enumerate() {
                        if let Some(pos) = pos {
                            an.closure_params.insert((di, pos), (cl.at, idx));
                        }
                    }
                }
            }
            an.owners.push(v);
            an.local_inits.push(HashMap::new());
            if let Some(s) = ctx.syntax[di].as_ref() {
                for lb in &s.locals {
                    an.record_binding(di, &lb.pat, &lb.init, &mut Vec::new());
                }
            }
            an.local_defs.push(
                d.local_occ
                    .iter()
                    .filter(|(_, _, def)| *def)
                    .map(|(p, s, _)| (&**s, *p))
                    .collect(),
            );
            for def in &d.defs {
                an.def_loc.entry(&*def.symbol).or_insert((di, def.at));
            }
        }
        an.fns = (0..ctx.defs.len()).map(|i| an.fn_info(i)).collect();

        an.index_traits();
        an
    }

    fn index_traits(&mut self) {
        let ctx = self.ctx;
        for (di, s) in ctx.syntax.iter().enumerate() {
            let Some(s) = s else { continue };
            for im in &s.impls {
                if let Some((name, at)) = &im.trait_ {
                    let t = self.resolve(&im.self_ty, di, im.range.start, None, &HashMap::new(), 0);
                    match ctx.symbol_at(di, *at) {
                        Some(sym) => self.trait_pats.entry(sym.to_string()).or_default().push(t),
                        None => self
                            .trait_pats_unnamed
                            .entry(name.clone())
                            .or_default()
                            .push(t),
                    }
                }
            }
        }
    }

    fn record_binding(
        &mut self,
        doc: usize,
        pat: &BindPat,
        init: &'c Shape,
        path: &mut Vec<BindProjection>,
    ) {
        let mut bind = |at, path: &[BindProjection]| {
            if let Some(sym) = self.local_occ(doc, at) {
                self.local_inits[doc]
                    .entry(sym)
                    .or_default()
                    .push((init, path.to_vec()));
            }
        };
        match pat {
            BindPat::Single(at) => bind(*at, path),
            BindPat::Tuple(_) => {}
            BindPat::Destructure(parts) => {
                for (step, pat) in parts {
                    path.push(*step);
                    self.record_binding(doc, pat, init, path);
                    path.pop();
                }
            }
        }
    }

    /// Resolves a field write's target SCIP field symbol (either directly from SCIP at `field_at`,
    /// or via the struct type symbol + field name for shorthand initializers like `Self { spawner }`).
    pub(super) fn resolve_field_write(&self, di: usize, fw: &FieldWrite) -> Option<&'a str> {
        if let Some(sym) = self.ctx.symbol_at(di, fw.field_at)
            && self.ctx.ix.kind(sym) == Kind::Field
        {
            return Some(sym);
        }
        let struct_sym = if fw.struct_name.as_deref() == Some("Self") {
            let g = self.ctx.enclosing(di, fw.field_at)?;
            let impl_ty = self.ctx.defs[g].sym.impl_of().map(|(ty, _)| ty)?;
            let short = crate::symbol::short_type(impl_ty);
            let name = short.split('<').next().unwrap_or(short);
            let name = name.rsplit("::").next().unwrap_or(name);
            let pkg = self.ctx.defs[g].sym.package.as_str();
            let suffix = format!("/{name}#");
            self.ctx
                .ix
                .symbols
                .keys()
                .find(|s| {
                    s.ends_with(&suffix)
                        && self.ctx.ix.kind(s) == Kind::Type
                        && Symbol::parse(s).is_some_and(|p| p.package == pkg)
                })
                .map(|s| &**s)
        } else if let Some(sat) = fw.struct_at {
            self.ctx
                .symbol_at(di, sat)
                .filter(|sym| self.ctx.ix.kind(sym) == Kind::Type)
        } else {
            None
        }?;
        let candidate = format!("{struct_sym}{}.", fw.field_name);
        self.ctx
            .ix
            .symbols
            .get_key_value(candidate.as_str())
            .filter(|(_, info)| info.kind == Kind::Field)
            .map(|(k, _)| &**k)
    }
}
