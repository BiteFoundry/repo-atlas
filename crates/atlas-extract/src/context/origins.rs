use super::*;

fn is_channel_ctor(raw: &str, sym: &Symbol, name: &str) -> bool {
    adapters::is_channel(raw, sym) && CHAN_CTOR_NAMES.contains(&name)
}

/// Resolves a field write's target SCIP field symbol (either directly from SCIP at `field_at`,
/// or via the struct type symbol + field name for shorthand initializers like `Self { tx, rx }`).
pub(crate) fn resolve_field_write<'a>(
    ctx: &Ctx<'a>,
    di: usize,
    fw: &FieldWrite,
) -> Option<&'a str> {
    if let Some(sym) = ctx.symbol_at(di, fw.field_at)
        && ctx.ix.kind(sym) == Kind::Field
    {
        return Some(sym);
    }
    let struct_sym = if fw.struct_name.as_deref() == Some("Self") {
        let g = ctx.enclosing(di, fw.field_at)?;
        let impl_ty = ctx.defs[g].sym.impl_of().map(|(ty, _)| ty)?;
        let short = crate::symbol::short_type(impl_ty);
        let name = short.split('<').next().unwrap_or(short);
        let name = name.rsplit("::").next().unwrap_or(name);
        let pkg = ctx.defs[g].sym.package.as_str();
        let suffix = format!("/{name}#");
        ctx.ix
            .symbols
            .keys()
            .find(|s| {
                s.ends_with(&suffix)
                    && ctx.ix.kind(s) == Kind::Type
                    && Symbol::parse(s).is_some_and(|p| p.package == pkg)
            })
            .map(|s| &**s)
    } else if let Some(sat) = fw.struct_at {
        ctx.symbol_at(di, sat)
            .filter(|sym| ctx.ix.kind(sym) == Kind::Type)
    } else {
        None
    }?;
    let candidate = format!("{struct_sym}{}.", fw.field_name);
    ctx.ix
        .symbols
        .get_key_value(candidate.as_str())
        .filter(|(_, info)| info.kind == Kind::Field)
        .map(|(k, _)| &**k)
}

/// Whether a SCIP field/parameter signature looks like a channel sender or receiver type.
fn sig_looks_like_channel(sig: &str) -> bool {
    sig.contains("Sender") || sig.contains("Receiver")
}

impl<'a> ChanOrigins<'a> {
    /// Analyzes channel creation sites and propagates their origins across locals, struct fields,
    /// function parameters, and return values.
    pub(crate) fn analyze(ctx: &Ctx<'a>, skip_doc: &[bool]) -> Self {
        let mut ctors: HashMap<(usize, Pos), u32> = HashMap::new();
        let mut local_defs: Vec<HashMap<&'a str, Pos>> = Vec::with_capacity(ctx.ix.documents.len());
        let mut local_inits: Vec<LocalWrites<'a>> = Vec::with_capacity(ctx.ix.documents.len());

        for (di, d) in ctx.ix.documents.iter().enumerate() {
            local_defs.push(
                d.local_occ
                    .iter()
                    .filter(|(_, _, is_def)| *is_def)
                    .map(|(p, s, _)| (&**s, *p))
                    .collect(),
            );
            let mut inits: HashMap<&'a str, Vec<(Shape, Option<usize>)>> = HashMap::new();
            if !skip_doc[di]
                && let Some(syn) = ctx.syntax[di].as_ref()
            {
                for c in &syn.calls {
                    if let Some(raw) = ctx.symbol_at(di, c.at)
                        && let Some(sym) = Symbol::parse(raw)
                        && is_channel_ctor(raw, &sym, &c.name)
                    {
                        let next_id = ctors.len() as u32;
                        ctors.entry((di, c.at)).or_insert(next_id);
                    }
                }
                record_locals(d, syn, &mut inits);
            }
            local_inits.push(inits);
        }

        let mut fn_params = vec![Vec::new(); ctx.defs.len()];
        let mut fn_has_self = vec![false; ctx.defs.len()];
        for (i, def) in ctx.defs.iter().enumerate() {
            if let Some(syn) = ctx.syntax[def.doc].as_ref()
                && let Some(sig) = syn.fn_sigs.iter().find(|s| s.at == def.at)
            {
                fn_has_self[i] = sig.inputs.first().is_some_and(|inp| inp.is_self);
                fn_params[i] = sig.inputs.iter().map(|inp| inp.at).collect();
            }
        }

        let mut origins = Self {
            ctors,
            local_defs,
            local_inits,
            fn_params,
            fn_has_self,
            field_origins: HashMap::new(),
            param_origins: HashMap::new(),
            ret_origins: vec![OriginVal::Empty; ctx.defs.len()],
        };

        if origins.ctors.is_empty() {
            return origins;
        }

        origins.propagate(ctx, skip_doc);
        origins
    }

    fn propagate(&mut self, ctx: &Ctx<'a>, skip_doc: &[bool]) {
        // Pre-collect channel-typed field writes, workspace calls passing channel args, and returns.
        let mut flow = ChannelFlow::default();
        let ChannelFlow {
            field_writes,
            param_calls,
            fn_rets,
        } = &mut flow;
        for (di, syn) in ctx.syntax.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let Some(syn) = syn.as_ref() else { continue };
            for fw in &syn.field_writes {
                if let Some(fsym) = resolve_field_write(ctx, di, fw)
                    && ctx
                        .ix
                        .symbols
                        .get(fsym)
                        .and_then(|info| info.sig.as_deref())
                        .is_some_and(sig_looks_like_channel)
                {
                    let g = ctx.enclosing(di, fw.field_at);
                    field_writes.push((di, g, fsym, &fw.value));
                }
            }
            for c in &syn.calls {
                let Some(raw) = ctx.symbol_at(di, c.at) else {
                    continue;
                };
                let Some(callee) = ctx.resolve(raw, di, c.at) else {
                    continue;
                };
                let caller = ctx.enclosing(di, c.at);

                for (pidx, sh) in self.channel_arguments(ctx, c, callee) {
                    param_calls.push((di, caller, callee, pidx, sh));
                }
            }
            for (pos, sh) in &syn.returns {
                if let Some(f) = ctx.enclosing(di, *pos) {
                    fn_rets.push((di, f, sh));
                }
            }
        }

        self.solve_origins(ctx, flow);
    }

    fn solve_origins(&mut self, ctx: &Ctx<'a>, flow: ChannelFlow<'_, 'a>) {
        let ChannelFlow {
            field_writes,
            param_calls,
            fn_rets,
        } = flow;
        // First discover known origins, then widen missing inputs to unknown. Each join
        // grows a finite set or widens it to Top, including for recursive wrappers.
        let empty_ctx = HashMap::new();
        for empty_is_top in [false, true] {
            loop {
                let mut changed = false;

                for &(doc, g, fsym, sh) in &field_writes {
                    let v = OriginEval {
                        origins: self,
                        ctx,
                        doc,
                        g,
                        param_ctx: &empty_ctx,
                        empty_is_top,
                    }
                    .eval_shape_inner(sh, None, 0);
                    changed |= self
                        .field_origins
                        .entry(fsym)
                        .or_insert(OriginVal::Empty)
                        .join(&v);
                }

                for &(doc, g, callee, pidx, sh) in &param_calls {
                    let v = OriginEval {
                        origins: self,
                        ctx,
                        doc,
                        g,
                        param_ctx: &empty_ctx,
                        empty_is_top,
                    }
                    .eval_shape_inner(sh, None, 0);
                    changed |= self
                        .param_origins
                        .entry((callee, pidx))
                        .or_insert(OriginVal::Empty)
                        .join(&v);
                }

                for &(doc, f, sh) in &fn_rets {
                    let v = OriginEval {
                        origins: self,
                        ctx,
                        doc,
                        g: Some(f),
                        param_ctx: &empty_ctx,
                        empty_is_top,
                    }
                    .eval_shape_inner(sh, None, 0);
                    changed |= self.ret_origins[f].join(&v);
                }
                if !changed {
                    break;
                }
            }
        }
    }

    pub(super) fn channel_arguments<'s>(
        &self,
        ctx: &Ctx<'a>,
        call: &'s Call,
        callee: usize,
    ) -> Vec<(usize, &'s Shape)> {
        let has_self = self.fn_has_self[callee];
        let params = &self.fn_params[callee];
        let mut shapes: Vec<&Shape> = call.shapes.iter().collect();
        let mut pairs: Vec<(usize, &Shape)> = Vec::new();
        if call.method {
            if has_self && let Some(recv) = &call.recv {
                pairs.push((0, recv));
            }
        } else if has_self && !shapes.is_empty() {
            let s0 = shapes.remove(0);
            pairs.push((0, s0));
        }
        let start_idx = usize::from(has_self);
        for (offset, sh) in shapes.into_iter().enumerate() {
            let pidx = start_idx + offset;
            if pidx < params.len() {
                pairs.push((pidx, sh));
            }
        }
        let callee_doc = ctx.defs[callee].doc;
        let callee_d = &ctx.ix.documents[callee_doc];

        pairs.retain(|&(pidx, _)| {
            params.get(pidx).copied().flatten().is_some_and(|pp| {
                let k = callee_d.local_occ.partition_point(|(q, _, _)| q < &pp);
                callee_d
                    .local_occ
                    .get(k)
                    .filter(|(q, _, _)| *q == pp)
                    .and_then(|(_, sym, _)| callee_d.local_info.get(sym))
                    .and_then(|info| info.sig.as_deref())
                    .is_some_and(sig_looks_like_channel)
            })
        });
        pairs
    }

    /// Evaluates channel origin bindings passed into `callee`'s parameters at call site `(di, at)`.
    pub(crate) fn call_origin_bindings(
        &self,
        ctx: &Ctx<'a>,
        di: usize,
        caller: Option<usize>,
        call: &Call,
        callee: usize,
        caller_ctx: &HashMap<usize, BTreeSet<u32>>,
    ) -> HashMap<usize, BTreeSet<u32>> {
        let mut out = HashMap::new();
        if self.ctors.is_empty() {
            return out;
        }

        for (pidx, sh) in self.channel_arguments(ctx, call, callee) {
            if let OriginVal::Exact(set) = self.eval_expr_with_ctx(ctx, di, caller, sh, caller_ctx)
                && !set.is_empty()
            {
                out.insert(pidx, set);
            }
        }
        out
    }
}

fn record_locals<'a>(
    d: &'a crate::index::Document,
    syn: &crate::syntax::Syntax,
    inits: &mut LocalWrites<'a>,
) {
    for lb in &syn.locals {
        let mut record = |pos: &Pos, idx: Option<usize>| {
            let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
            if let Some((_, sym, _)) = d.local_occ.get(i).filter(|(q, _, _)| q == pos) {
                inits
                    .entry(&**sym)
                    .or_default()
                    .push((lb.init.clone(), idx));
            }
        };
        match &lb.pat {
            BindPat::Single(pos) => record(pos, None),
            BindPat::Destructure(parts) => {
                for (part, pat) in parts {
                    if let (BindProjection::Tuple(idx), BindPat::Single(pos)) = (part, pat) {
                        record(pos, Some(*idx));
                    }
                }
            }
            BindPat::Tuple(_) => {}
        }
    }
}

#[derive(Default)]
struct ChannelFlow<'s, 'a> {
    field_writes: Vec<(usize, Option<usize>, &'a str, &'s Shape)>,
    param_calls: Vec<(usize, Option<usize>, usize, usize, &'s Shape)>,
    fn_rets: Vec<(usize, usize, &'s Shape)>,
}
