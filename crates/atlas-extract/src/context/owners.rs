use super::*;

pub(super) struct OwnerEval<'s, 'a> {
    pub(super) origins: &'s ChanOrigins<'a>,
    pub(super) ctx: &'s Ctx<'a>,
    pub(super) solver: &'s Solver<'s, 'a>,
    pub(super) doc: usize,
    pub(super) caller: Option<usize>,
    pub(super) caller_types: &'s HashMap<ParamSlot, BTreeSet<Ty>>,
    pub(super) caller_chan_owners: &'s HashMap<usize, BTreeSet<Ty>>,
}

impl OwnerEval<'_, '_> {
    /// Evaluates concrete generic owner struct types of a channel handle expression `sh` inside
    /// `caller` (e.g. `&self.tx` on `Driver<Inline>` -> `{ Driver<Inline> }`), tracing local
    /// bindings, clones/wrappers, and `caller_chan_owners`.
    pub(super) fn eval_chan_owners(
        &self,
        at: Pos,
        sh: &Shape,
        depth: usize,
    ) -> Option<BTreeSet<Ty>> {
        if depth > 10 || self.origins.ctors.is_empty() {
            return None;
        }
        let eval = |shape| self.eval_chan_owners(at, shape, depth + 1);
        match sh.without_try() {
            Shape::Ref(inner) | Shape::Deref(inner) | Shape::Cast(inner, _) => eval(inner.as_ref()),
            Shape::MethodCall(recv, name, _)
                if ORIGIN_PRESERVING_METHODS.contains(&name.as_str()) =>
            {
                eval(recv.as_ref())
            }
            Shape::CallPath(p, Some(arg))
                if self
                    .ctx
                    .symbol_at(self.doc, *p)
                    .is_some_and(is_wrapper_call) =>
            {
                eval(arg.as_ref())
            }
            Shape::Field(base, _) => self.field_owners(at, base),
            Shape::Local(p) => self.local_owners(at, p, depth),
            _ => None,
        }
    }

    fn field_owners(&self, at: Pos, base: &Shape) -> Option<BTreeSet<Ty>> {
        let Self {
            solver,
            doc,
            caller,
            caller_types,
            ..
        } = *self;
        let raw = solver.eval_expr_types(doc, at, caller, base, caller_types)?;
        let mut owners = BTreeSet::new();
        for t in raw {
            let mut cur = t.strip_refs();
            while let Some(next) = cur.peel() {
                cur = next.strip_refs();
            }
            if let Ty::Named(_, args) = cur
                && !args.is_empty()
            {
                owners.insert(cur.clone());
            } else {
                return None;
            }
        }
        (!owners.is_empty() && owners.len() <= ORIGIN_MAX).then_some(owners)
    }

    fn local_owners(&self, at: Pos, p: &Pos, depth: usize) -> Option<BTreeSet<Ty>> {
        let Self {
            ctx,
            origins,
            doc,
            caller,
            caller_chan_owners,
            ..
        } = *self;
        let d = &ctx.ix.documents[doc];
        let i = d.local_occ.partition_point(|(q, _, _)| q < p);
        let (_, sym, _) = d.local_occ.get(i).filter(|(q, _, _)| q == p)?;
        if let Some(&def) = origins.local_defs[doc].get(&**sym)
            && let Some(f) = caller
            && let Some(pidx) = origins.fn_params[f].iter().position(|op| *op == Some(def))
        {
            return caller_chan_owners.get(&pidx).cloned();
        }
        let inits = origins.local_inits[doc].get(&**sym)?;
        if inits.is_empty() {
            return None;
        }
        let mut out = BTreeSet::new();
        for (init_sh, _) in inits {
            let vals = self.eval_chan_owners(at, init_sh, depth + 1)?;
            out.extend(vals);
            if out.len() > ORIGIN_MAX {
                return None;
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Evaluates channel owner struct bindings passed into `callee`'s channel parameters at `call`.
    pub(super) fn call_chan_owner_bindings(
        &self,
        call: &Call,
        callee: usize,
    ) -> HashMap<usize, BTreeSet<Ty>> {
        let mut out = HashMap::new();
        if self.origins.ctors.is_empty() {
            return out;
        }

        for (pidx, sh) in self.origins.channel_arguments(self.ctx, call, callee) {
            if let Some(owners) = self.eval_chan_owners(call.at, sh, 0)
                && !owners.is_empty()
            {
                out.insert(pidx, owners);
            }
        }
        out
    }
}
