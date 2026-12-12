use super::*;

impl<'a> ChanOrigins<'a> {
    /// Evaluates the channel origin of expression `sh` inside function `g` (context-insensitively).
    pub(crate) fn eval_expr(
        &self,
        ctx: &Ctx<'a>,
        doc: usize,
        g: Option<usize>,
        sh: &Shape,
    ) -> OriginVal {
        self.eval_expr_with_ctx(ctx, doc, g, sh, &HashMap::new())
    }

    /// Evaluates the channel origin of expression `sh` inside function `g`, using `param_ctx` for
    /// `g`'s own parameters.
    pub(crate) fn eval_expr_with_ctx(
        &self,
        ctx: &Ctx<'a>,
        doc: usize,
        g: Option<usize>,
        sh: &Shape,
        param_ctx: &HashMap<usize, BTreeSet<u32>>,
    ) -> OriginVal {
        if self.ctors.is_empty() {
            return OriginVal::Top;
        }

        OriginEval {
            origins: self,
            ctx,
            doc,
            g,
            param_ctx,
            empty_is_top: true,
        }
        .eval_shape_inner(sh, None, 0)
    }
}

pub(super) struct OriginEval<'s, 'a> {
    pub(super) origins: &'s ChanOrigins<'a>,
    pub(super) ctx: &'s Ctx<'a>,
    pub(super) doc: usize,
    pub(super) g: Option<usize>,
    pub(super) param_ctx: &'s HashMap<usize, BTreeSet<u32>>,
    pub(super) empty_is_top: bool,
}

impl OriginEval<'_, '_> {
    fn unknown(&self) -> OriginVal {
        if self.empty_is_top {
            OriginVal::Top
        } else {
            OriginVal::Empty
        }
    }

    fn known(&self, origin: Option<&OriginVal>) -> OriginVal {
        match origin {
            Some(OriginVal::Exact(s)) if !s.is_empty() => OriginVal::Exact(s.clone()),
            Some(OriginVal::Top) => OriginVal::Top,
            _ => self.unknown(),
        }
    }

    pub(super) fn eval_shape_inner(
        &self,
        sh: &Shape,
        tuple_idx: Option<usize>,
        depth: usize,
    ) -> OriginVal {
        if depth > 10 {
            return OriginVal::Top;
        }

        let eval = |inner: &Shape| self.eval_shape_inner(inner, tuple_idx, depth + 1);
        match sh.without_try() {
            Shape::Local(p) => self.local(p, depth),
            Shape::Field(_, p) => self.known(
                self.ctx
                    .symbol_at(self.doc, *p)
                    .and_then(|sym| self.origins.field_origins.get(sym)),
            ),
            Shape::Ref(inner) | Shape::Deref(inner) | Shape::Cast(inner, _) => eval(inner),
            Shape::Tuple(elems) => {
                if let Some(el) = tuple_idx.and_then(|k| elems.get(k)) {
                    return self.eval_shape_inner(el, None, depth + 1);
                }
                self.join_shapes(elems.iter().map(|s| (s, None)), depth)
            }
            Shape::CallPath(p, arg) => {
                if let Some(&id) = self.origins.ctors.get(&(self.doc, *p)) {
                    return OriginVal::Exact(BTreeSet::from([id]));
                }
                let Some(sym) = self.ctx.symbol_at(self.doc, *p) else {
                    return self.unknown();
                };
                if is_wrapper_call(sym)
                    && let Some(a) = arg.as_deref()
                {
                    return eval(a);
                }
                self.return_origin(sym, *p)
            }
            Shape::MethodCall(recv, name, at) => {
                if ORIGIN_PRESERVING_METHODS.contains(&name.as_str()) {
                    return eval(recv);
                }
                self.ctx
                    .symbol_at(self.doc, *at)
                    .map_or_else(|| self.unknown(), |sym| self.return_origin(sym, *at))
            }
            Shape::Named(_)
            | Shape::Closure(_)
            | Shape::Try(_)
            | Shape::Alternatives(_)
            | Shape::Other => self.unknown(),
        }
    }

    fn return_origin(&self, sym: &str, p: Pos) -> OriginVal {
        self.known(
            self.ctx
                .resolve(sym, self.doc, p)
                .map(|callee| &self.origins.ret_origins[callee]),
        )
    }

    fn local(&self, p: &Pos, depth: usize) -> OriginVal {
        let Self {
            ctx,
            doc,
            g,
            origins,
            param_ctx,
            ..
        } = *self;
        let d = &ctx.ix.documents[doc];
        let i = d.local_occ.partition_point(|(q, _, _)| q < p);
        let Some((_, sym, _)) = d.local_occ.get(i).filter(|(q, _, _)| q == p) else {
            return self.unknown();
        };
        if let Some(&def) = origins.local_defs[doc].get(&**sym)
            && let Some(f) = g
            && let Some(pidx) = origins.fn_params[f].iter().position(|op| *op == Some(def))
        {
            if let Some(bound) = param_ctx.get(&pidx) {
                return OriginVal::Exact(bound.clone());
            }

            return self.known(origins.param_origins.get(&(f, pidx)));
        }
        let Some(inits) = origins.local_inits[doc].get(&**sym) else {
            return self.unknown();
        };
        self.join_shapes(inits.iter().map(|(sh, idx)| (sh, *idx)), depth)
    }

    fn join_shapes<'b>(
        &self,
        shapes: impl Iterator<Item = (&'b Shape, Option<usize>)>,
        depth: usize,
    ) -> OriginVal {
        let mut acc = OriginVal::Empty;
        for (sh, idx) in shapes {
            acc.join(&self.eval_shape_inner(sh, idx, depth + 1));
        }
        if matches!(acc, OriginVal::Empty) {
            self.unknown()
        } else {
            acc
        }
    }
}
