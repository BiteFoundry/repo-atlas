use super::*;

impl<'c, 'a> An<'c, 'a> {
    fn site_fact(&self, slot: DynSlot<'a>) -> Option<BTreeSet<Site>> {
        match self.instances.sites.get(&slot)? {
            Val::Set(sites) => Some(sites.clone()),
            Val::Top => None,
        }
    }

    pub(super) fn field_sites(
        &self,
        field: &'a str,
        base: Option<BTreeSet<Site>>,
    ) -> Option<BTreeSet<Site>> {
        if !self.instances.holder_fields.contains(field) {
            return None;
        }
        if !self.instances.reassigned.contains(field)
            && let Some(base) = base
            && let Some(sites) =
                site_union(base, |site| self.site_fact(DynSlot::InstField(site, field)))
        {
            return Some(sites);
        }
        self.site_fact(DynSlot::Field(field))
    }

    /// Wrappers that keep the origin of their payload in the instance analysis.
    pub(super) fn site_inner<'s>(&self, doc: usize, shape: &'s Shape) -> Option<&'s Shape> {
        match shape {
            Shape::Ref(inner) | Shape::Deref(inner) | Shape::Try(inner) => Some(inner),
            Shape::CallPath(at, Some(inner)) => {
                let sym = self.ctx.symbol_at(doc, *at)?;
                let wrapper = ["Box", "Arc", "Rc"]
                    .iter()
                    .any(|w| sym.ends_with("]new().") && sym.contains(&format!("impl#[`{w}<T")));
                (wrapper
                    || core_variant(sym, "/Option#Some#")
                    || core_variant(sym, "/Result#Ok#")
                    || sym.ends_with("]clone()."))
                .then_some(inner)
            }
            Shape::MethodCall(recv, name, at) => {
                let sym = self.ctx.symbol_at(doc, *at)?;
                preserves_site(sym, name).then_some(recv)
            }
            _ => None,
        }
    }

    pub(super) fn shape_sites(
        &self,
        doc: usize,
        g: Option<usize>,
        shape: &Shape,
        depth: usize,
    ) -> Option<BTreeSet<Site>> {
        if depth > 8 {
            return None;
        }
        let eval = |shape: &Shape| self.shape_sites(doc, g, shape, depth + 1);
        if let Some(inner) = self.site_inner(doc, shape) {
            return eval(inner);
        }
        match shape {
            Shape::Named(at) if self.instances.literals.contains(&(doc, *at)) => {
                Some(BTreeSet::from([(doc, *at)]))
            }
            Shape::Local(at) => self.local_sites(doc, g, *at, eval),
            Shape::Field(base, at) => self.field_sites(self.ctx.symbol_at(doc, *at)?, eval(base)),
            Shape::CallPath(at, arg) => self.site_call(doc, *at, arg.as_deref(), eval),
            Shape::MethodCall(recv, _, at) => self.site_call(doc, *at, Some(recv), eval),
            Shape::Alternatives(arms) => site_union(arms, eval),
            _ => None,
        }
    }

    fn local_sites(
        &self,
        doc: usize,
        g: Option<usize>,
        at: Pos,
        eval: impl Fn(&Shape) -> Option<BTreeSet<Site>>,
    ) -> Option<BTreeSet<Site>> {
        let sym = self.local_occ(doc, at)?;
        if let Some(origins) = self.local_inits[doc].get(sym) {
            return site_union(origins, |(shape, path)| {
                path.iter().try_fold(eval(shape), |sites, p| match *p {
                    BindProjection::Field(at) => {
                        Some(self.field_sites(self.ctx.symbol_at(doc, at)?, sites))
                    }
                    BindProjection::Variant(at, 0)
                        if self.ctx.symbol_at(doc, at).is_some_and(|sym| {
                            core_variant(sym, "/Option#Some#") || core_variant(sym, "/Result#Ok#")
                        }) =>
                    {
                        Some(sites)
                    }
                    _ => None,
                })?
            });
        }
        let g = g?;
        let idx = self.input_at(doc, g, at)?;
        self.site_fact(DynSlot::Input(g, idx))
    }

    fn site_call<'s>(
        &self,
        doc: usize,
        at: Pos,
        recv: Option<&'s Shape>,
        eval: impl FnOnce(&'s Shape) -> Option<BTreeSet<Site>>,
    ) -> Option<BTreeSet<Site>> {
        let callee = self.ctx.resolve(self.ctx.symbol_at(doc, at)?, doc, at)?;
        if self.instances.constructors.contains_key(&callee) {
            return Some(BTreeSet::from([(doc, at)]));
        }
        if let Some(path) = self.instances.getters.get(&callee) {
            return path
                .iter()
                .fold(eval(recv?), |sites, &field| self.field_sites(field, sites));
        }
        self.site_fact(DynSlot::Return(callee))
    }

    pub(super) fn input_at(&self, doc: usize, g: usize, at: Pos) -> Option<usize> {
        let sym = self.local_occ(doc, at)?;
        if self.local_inits[doc].contains_key(sym) {
            return None;
        }
        let def = self.local_defs[doc].get(sym)?;
        self.fns[g]
            .as_ref()?
            .inputs
            .iter()
            .position(|(pos, _, _)| pos.as_ref() == Some(def))
    }

    pub(super) fn getter_path(
        &self,
        doc: usize,
        g: usize,
        shape: &Shape,
        path: &mut Vec<&'a str>,
    ) -> Option<()> {
        match shape {
            Shape::Local(at) if self.input_at(doc, g, *at) == Some(0) => Some(()),
            Shape::Field(base, at) => {
                self.getter_path(doc, g, base, path)?;
                path.push(self.ctx.symbol_at(doc, *at)?);
                Some(())
            }
            _ => self.getter_path(doc, g, self.site_inner(doc, shape)?, path),
        }
    }
}

fn preserves_site(sym: &str, name: &str) -> bool {
    let core = sym.starts_with("rust-analyzer cargo core ");
    sym.ends_with("/Clone#clone().")
        || (name == "clone"
            && sym.starts_with("rust-analyzer cargo alloc ")
            && sym.ends_with("]clone()."))
        || (core
            && (sym.contains("`Result<T, E>`") || sym.contains("`Option<T>`"))
            && matches!(name, "unwrap" | "expect" | "map_err" | "as_ref"))
}
