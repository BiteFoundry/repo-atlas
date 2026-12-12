use super::*;

type Bindings = HashMap<ParamSlot, BTreeSet<Ty>>;

fn add_equations(
    fi: &FnInfo,
    eqs: Vec<(Pid, Ty)>,
    out: &mut Bindings,
    poisoned: &mut HashSet<Pid>,
) {
    for (p, t) in eqs {
        if !fi.ctx.contains(&p) {
            continue;
        }
        if t == Ty::Top || t.contains_dyn() || t.has_params() || t.depth() > DEPTH_MAX {
            poisoned.insert(p);
        } else {
            let set = out.entry(ParamSlot::TypeParam(p)).or_default();
            if set.len() < SET_MAX || set.contains(&t) {
                set.insert(t);
            } else {
                poisoned.insert(p);
            }
        }
    }
}

fn bind_param(
    fi: &FnInfo,
    pat: &Ty,
    acts: &BTreeSet<Ty>,
    recv: bool,
    out: &mut Bindings,
    poisoned: &mut HashSet<Pid>,
) {
    for a in acts {
        if let Some(eqs) = unify_argument(pat, a, recv) {
            add_equations(fi, eqs, out, poisoned);
        } else {
            let mut ps = Vec::new();
            pat.params(&mut ps);
            poisoned.extend(ps);
        }
    }
}

fn argument_pairs<'s>(fi: &'s FnInfo, call: &'s Call) -> Vec<(usize, &'s Ty, &'s Shape, bool)> {
    let has_self = fi.inputs.first().is_some_and(|(_, _, s)| *s);
    let mut arg_shapes: Vec<&Shape> = call.shapes.iter().collect();
    let mut pairs: Vec<(usize, &Ty, &Shape, bool)> = Vec::new();
    if call.method {
        if let (true, Some(recv)) = (has_self, &call.recv) {
            pairs.push((0, &fi.inputs[0].1, recv, true));
        }
    } else if has_self && !arg_shapes.is_empty() {
        let s0 = arg_shapes.remove(0);
        pairs.push((0, &fi.inputs[0].1, s0, true));
    }
    let non_self = fi
        .inputs
        .iter()
        .enumerate()
        .filter(|(_, (_, _, is_self))| !*is_self);
    for ((idx, (_, pt, _)), sh) in non_self.zip(arg_shapes) {
        pairs.push((idx, pt, sh, false));
    }
    pairs
}

fn bind_dyn(idx: usize, vals: BTreeSet<Ty>, out: &mut Bindings) {
    let stripped: BTreeSet<Ty> = vals
        .into_iter()
        .map(|t| {
            let mut cur = t.strip_refs();
            while let Some(next) = cur.peel() {
                cur = next.strip_refs();
            }
            cur.clone()
        })
        .filter(|t| !matches!(t, Ty::Top | Ty::Dyn | Ty::Opaque))
        .collect();
    if !stripped.is_empty() && stripped.len() <= SET_MAX {
        out.insert(ParamSlot::DynParam(idx), stripped);
    }
}

impl<'c, 'a> Solver<'c, 'a> {
    /// Whether `callee` has any parameter that can carry a concrete `dyn Trait` or generic type.
    pub(crate) fn has_type_params_or_dyn(&self, callee: usize) -> bool {
        self.an.fns[callee].as_ref().is_some_and(|fi| {
            !fi.ctx.is_empty() || fi.inputs.iter().any(|(_, t, _)| t.contains_dyn())
        })
    }

    /// Evaluates concrete types of `sh` inside `caller` under `caller_ctx`.
    pub(crate) fn eval_expr_types(
        &self,
        di: usize,
        at: Pos,
        caller: Option<usize>,
        sh: &Shape,
        caller_ctx: &HashMap<ParamSlot, BTreeSet<Ty>>,
    ) -> Option<BTreeSet<Ty>> {
        if !self.converged {
            return None;
        }
        self.an
            .eval_shape_with_ctx(di, caller, sh, at, caller_ctx, 0)
    }

    /// Binds `callee`'s generic type parameters by unifying its `impl` `self_ty` against concrete
    /// owner struct types (used when propagating a generic struct's concrete type across an
    /// internal channel back to one of its `self`-receiving methods).
    pub(crate) fn bind_self_type(
        &self,
        callee: usize,
        owners: &BTreeSet<Ty>,
    ) -> HashMap<ParamSlot, BTreeSet<Ty>> {
        let mut out: HashMap<ParamSlot, BTreeSet<Ty>> = HashMap::new();
        if !self.converged || owners.is_empty() {
            return out;
        }
        let Some(fi) = self.an.fns[callee].as_ref() else {
            return out;
        };
        let Some(self_ty) = fi.self_ty.as_ref() else {
            return out;
        };
        if !self_ty.has_params() {
            return out;
        }
        let mut poisoned: HashSet<Pid> = HashSet::new();
        for owner in owners {
            let mut eqs = Vec::new();
            if !unify(self_ty.strip_refs(), owner.strip_refs(), &mut eqs) {
                let mut ps = Vec::new();
                self_ty.params(&mut ps);
                poisoned.extend(ps);
                continue;
            }
            add_equations(fi, eqs, &mut out, &mut poisoned);
        }
        for p in poisoned {
            out.remove(&ParamSlot::TypeParam(p));
        }
        out
    }

    /// Computes concrete receiver type bindings for `callee` at call site `(di, at)` inside `caller`,
    /// given `caller`'s active type bindings (`caller_ctx`).
    pub(crate) fn call_type_bindings(
        &self,
        di: usize,
        at: Pos,
        caller: Option<usize>,
        call: &Call,
        callee: usize,
        caller_ctx: &HashMap<ParamSlot, BTreeSet<Ty>>,
    ) -> HashMap<ParamSlot, BTreeSet<Ty>> {
        let mut out: HashMap<ParamSlot, BTreeSet<Ty>> = HashMap::new();
        if !self.converged {
            return out;
        }
        let Some(fi) = self.an.fns[callee].as_ref() else {
            return out;
        };
        let mut poisoned_pids: HashSet<Pid> = HashSet::new();

        for (idx, pt, sh, recv) in argument_pairs(fi, call) {
            if pt.contains_dyn() {
                if let Some(vals) = self
                    .an
                    .eval_shape_with_ctx(di, caller, sh, at, caller_ctx, 0)
                {
                    bind_dyn(idx, vals, &mut out);
                }
            } else if pt.has_params() {
                if let Some(vals) = self
                    .an
                    .eval_shape_with_ctx(di, caller, sh, at, caller_ctx, 0)
                {
                    bind_param(fi, pt, &vals, recv, &mut out, &mut poisoned_pids);
                } else {
                    let mut ps = Vec::new();
                    pt.params(&mut ps);
                    for p in ps {
                        poisoned_pids.insert(p);
                    }
                }
            }
        }

        self.bind_explicit_types(
            (di, at),
            caller,
            call,
            fi,
            caller_ctx,
            (&mut out, &mut poisoned_pids),
        );
        for p in poisoned_pids {
            out.remove(&ParamSlot::TypeParam(p));
        }
        out
    }

    fn bind_explicit_types(
        &self,
        (di, at): Site,
        caller: Option<usize>,
        call: &Call,
        fi: &FnInfo,
        caller_ctx: &Bindings,
        (out, poisoned_pids): (&mut Bindings, &mut HashSet<Pid>),
    ) {
        let caller_self = caller
            .and_then(|g| self.an.fns[g].as_ref())
            .and_then(|x| x.self_ty.clone());
        let none = HashMap::new();
        if let (Some(q), Some(st)) = (&call.qual, &fi.self_ty)
            && !q.args.is_empty()
        {
            let args = q
                .args
                .iter()
                .map(|a| self.an.resolve(a, di, at, caller_self.as_ref(), &none, 0))
                .collect();
            let qual_ty = Ty::Named(q.name.clone(), args);
            if let Some(expanded) = self.an.expand_with_ctx(&qual_ty, caller, caller_ctx) {
                let set: BTreeSet<Ty> = expanded.into_iter().collect();
                bind_param(fi, st, &set, false, out, poisoned_pids);
            }
        }
        for (k, t) in call.turbofish.iter().enumerate() {
            if let Some(&p) = fi.own.get(k) {
                let rt = self.an.resolve(t, di, at, caller_self.as_ref(), &none, 0);
                if let Some(expanded) = self.an.expand_with_ctx(&rt, caller, caller_ctx) {
                    let set: BTreeSet<Ty> = expanded.into_iter().collect();
                    bind_param(fi, &Ty::Param(p), &set, false, out, poisoned_pids);
                }
            }
        }
    }
}
