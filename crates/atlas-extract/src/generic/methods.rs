use super::shape::ShapeEval;
use super::*;

fn constructor_wrapper(sym: &str) -> Option<&'static str> {
    sym.strip_suffix("]new().")?;
    ["Box", "Arc", "Rc", "Mutex", "RwLock", "RefCell"]
        .into_iter()
        .find(|w| sym.contains(&format!("impl#[`{w}<T")))
}

impl ShapeEval<'_, '_, '_> {
    pub(super) fn call_path(&self, p: Pos, arg: Option<&Shape>) -> Option<ShapeType> {
        let Self {
            an, doc, bindings, ..
        } = *self;
        let Some(sym) = an.ctx.symbol_at(doc, p) else {
            return self.leaf(Ty::Top);
        };
        if bindings.is_some() {
            for (variant, wrapper) in [("/Option#Some#", "Option"), ("/Result#Ok#", "Result")] {
                if core_variant(sym, variant) {
                    return Some(self.eval(arg?)?.map(|t| Ty::Named(wrapper.into(), vec![t])));
                }
            }
        }
        if let Some(wrapper) = constructor_wrapper(sym) {
            let inner = match arg {
                Some(a) => self.eval(a),
                None => self.leaf(Ty::Top),
            }?;
            return Some(inner.map(|t| Ty::Named(wrapper.into(), vec![t])));
        }
        if sym.ends_with("]clone().")
            && let Some(a) = arg
        {
            return Some(self.eval(a)?.map(|t| t.strip_refs().clone()));
        }
        if let Some((site, ty)) = an.dyn_return_sites.get(&(doc, p)) {
            return if bindings.is_some() {
                an.trait_return(site, self.eval(arg?)?)
            } else {
                self.leaf(ty.clone())
            };
        }
        if let Some(c) = an.ctx.resolve(sym, doc, p) {
            return an.call_output(c, bindings.is_some(), |t| self.leaf(t));
        }

        self.leaf(default_type(sym).unwrap_or_else(|| an.named_of(sym)))
    }

    pub(super) fn method(&self, recv: &Shape, name: &str, at: Pos) -> Option<ShapeType> {
        let Self {
            an, doc, bindings, ..
        } = *self;
        if let Some((site, ty)) = an.dyn_return_sites.get(&(doc, at)) {
            return if bindings.is_some() {
                an.trait_return(site, self.eval(recv)?)
            } else {
                self.leaf(ty.clone())
            };
        }

        if name == "map_err"
            && an.ctx.symbol_at(doc, at).is_some_and(|sym| {
                sym.starts_with("rust-analyzer cargo core ")
                    && sym.ends_with("result/impl#[`Result<T, E>`]map_err().")
            })
        {
            return Some(self.eval(recv)?.map(|t| match t.strip_refs() {
                Ty::Named(name, args) if name == "Result" => {
                    Ty::Named(name.clone(), args.iter().take(1).cloned().collect())
                }
                _ => Ty::Top,
            }));
        }
        let transform: fn(Ty) -> Ty = match name {
            "clone" => |t: Ty| t.strip_refs().clone(),
            "as_ref" | "as_mut"
                if bindings.is_some()
                    && an.ctx.symbol_at(doc, at).is_some_and(|sym| {
                        sym.starts_with("rust-analyzer cargo core ")
                            && sym.contains("option/impl#[`Option<T>`]")
                    }) =>
            {
                return self.eval(recv)?.project(|t| match t.strip_refs() {
                    Ty::Named(name, args) if name == "Option" => Some(Ty::Named(
                        name.clone(),
                        vec![Ty::Ref(Box::new(args.first()?.clone()))],
                    )),
                    _ => None,
                });
            }
            "as_ref" | "as_mut" | "deref" | "deref_mut" => |t: Ty| {
                let t = t.strip_refs();
                Ty::Ref(Box::new(t.peel_smart().unwrap_or(t).clone()))
            },
            "lock" | "read" | "write" | "try_lock" | "try_read" | "try_write" | "borrow"
            | "borrow_mut" | "unwrap" | "expect" => {
                return match self.eval(recv)? {
                    ShapeType::Symbolic(t) => {
                        self.leaf(receiver_output(t, name).unwrap_or(Ty::Top))
                    }
                    ShapeType::Concrete(ts) if ts.is_empty() => None,
                    ShapeType::Concrete(ts) => ts
                        .into_iter()
                        .map(|t| receiver_output(t, name))
                        .collect::<Option<_>>()
                        .map(ShapeType::Concrete),
                };
            }

            _ => return self.resolved_method(recv, at),
        };
        Some(self.eval(recv)?.map(transform))
    }

    fn resolved_method(&self, recv: &Shape, at: Pos) -> Option<ShapeType> {
        let Self {
            an,
            doc,
            g,
            bindings,
            ..
        } = *self;
        let callee = an
            .ctx
            .symbol_at(doc, at)
            .and_then(|sym| an.ctx.resolve(sym, doc, at));
        match callee {
            Some(c)
                if bindings.is_some()
                    && let Some(path) = an.instances.getters.get(&c)
                    && an.fns[c]
                        .as_ref()
                        .and_then(|f| f.output.as_ref())
                        .is_some_and(Ty::contains_dyn) =>
            {
                let (&field, prefix) = path.split_last()?;
                let sites = prefix
                    .iter()
                    .fold(an.shape_sites(doc, g, recv, 0), |sites, &field| {
                        an.field_sites(field, sites)
                    });
                an.instance_dyn(field, sites)
            }
            Some(c) => an.call_output(c, bindings.is_some(), |t| self.leaf(t)),
            None => self.leaf(Ty::Top),
        }
    }
}

fn default_type(sym: &str) -> Option<Ty> {
    if sym.ends_with("]default().")
        && let Some(parsed) = Symbol::parse(sym)
        && let Some((ty, _)) = parsed.impl_of()
    {
        let short = crate::symbol::short_type(ty);
        let name = short.split('<').next().unwrap_or(short);
        let name = name.rsplit("::").next().unwrap_or(name);
        if !name.is_empty() {
            return Some(Ty::Named(name.to_string(), Vec::new()));
        }
    }
    None
}

impl<'c, 'a> An<'c, 'a> {
    fn call_output(
        &self,
        callee: usize,
        concrete: bool,
        leaf: impl FnOnce(Ty) -> Option<ShapeType>,
    ) -> Option<ShapeType> {
        let Some(info) = &self.fns[callee] else {
            return leaf(Ty::Top);
        };
        match &info.output {
            Some(ty)
                if concrete
                    && ty.contains_dyn()
                    && self.ctx.is_graph(callee)
                    && !self.ctx.ix.is_trait_method(&self.ctx.defs[callee].symbol) =>
            {
                self.dyn_value(self.return_dyn.get(&callee))
            }
            Some(ty) => leaf(ty.tops()),
            None => leaf(Ty::Tuple(Vec::new())),
        }
    }

    fn trait_return(&self, site: &DynSite, receiver: ShapeType) -> Option<ShapeType> {
        let ShapeType::Concrete(types) = receiver else {
            unreachable!("evaluated with bindings")
        };
        let mut out = BTreeSet::new();
        let (impls, needs_default) = self.select_concrete(site, types, false)?;
        if needs_default {
            return None;
        }
        for f in impls {
            let ShapeType::Concrete(ts) = self.dyn_value(self.return_dyn.get(&f))? else {
                unreachable!("dynamic slot")
            };
            out.extend(ts);
            if out.len() > SET_MAX {
                return None;
            }
        }
        Some(ShapeType::Concrete(out))
    }
}
