use super::*;

const MAX_FIELD_DEPTH: usize = 16;

/// Resolved owned type for recursive workspace struct-field drop expansion.
#[derive(Debug, Clone)]
pub(super) enum OwnedTy {
    Workspace {
        tid: TypeId,
        type_args: Vec<Option<OwnedTy>>,
    },
    Tuple(Vec<OwnedTy>),
}

impl DropIndex<'_> {
    /// Resolves a workspace `TyRaw` (from a `struct` field, type alias RHS, or parameter signature)
    /// into an [`OwnedTy`], rejecting references, raw pointers, slices/arrays, `dyn`, `impl`, and
    /// external/std wrappers (including `ManuallyDrop`, `MaybeUninit`, `PhantomData`, `Vec`, `Option`).
    fn ty_raw_to_owned_ty(
        &self,
        doc: usize,
        local_scope: Option<usize>,
        ty_raw: &TyRaw,
        bindings: &HashMap<&str, &OwnedTy>,
        depth: usize,
    ) -> Option<OwnedTy> {
        if depth > MAX_FIELD_DEPTH {
            return None;
        }
        match ty_raw {
            TyRaw::Tuple(elems) => {
                let resolved: Vec<OwnedTy> = elems
                    .iter()
                    .filter_map(|e| {
                        self.ty_raw_to_owned_ty(doc, local_scope, e, bindings, depth + 1)
                    })
                    .collect();
                (!resolved.is_empty()).then_some(OwnedTy::Tuple(resolved))
            }
            TyRaw::Path {
                name,
                segs,
                args,
                at,
                qself: false,
                ..
            } => {
                if *segs == 1
                    && args.is_empty()
                    && let Some(bound) = bindings.get(name.as_str())
                {
                    return Some((*bound).clone());
                }
                let raw_sym = self.ctx.symbol_at(doc, *at)?;
                if is_always_owning_std_scip_symbol(raw_sym, &self.members) {
                    let inner = args.first()?;
                    return self.ty_raw_to_owned_ty(doc, local_scope, inner, bindings, depth + 1);
                }
                if self.ctx.ix.kind(raw_sym) != Kind::Type {
                    return None;
                }
                let parsed_sym = Symbol::parse(raw_sym)?;
                if !self.members.contains(parsed_sym.package.as_str()) {
                    return None;
                }
                let next_scope = local_scope.filter(|&f| {
                    let cand = TypeId {
                        sym: Sym::from(raw_sym),
                        local_scope: Some(f),
                    };
                    self.type_def_count.contains_key(&cand) || self.aliases.contains_key(&cand)
                });
                let raw_tid = TypeId {
                    sym: Sym::from(raw_sym),
                    local_scope: next_scope,
                };
                if let Some(list) = self.aliases.get(&raw_tid) {
                    if list.len() != 1 {
                        return None;
                    }
                    let (adoc, rhs) = &list[0];
                    return self.ty_raw_to_owned_ty(
                        *adoc,
                        raw_tid.local_scope,
                        rhs,
                        bindings,
                        depth + 1,
                    );
                }
                let type_args: Vec<Option<OwnedTy>> = args
                    .iter()
                    .map(|a| self.ty_raw_to_owned_ty(doc, local_scope, a, bindings, depth + 1))
                    .collect();
                Some(OwnedTy::Workspace {
                    tid: raw_tid,
                    type_args,
                })
            }
            TyRaw::Array(_, Some(0))
            | TyRaw::Path { qself: true, .. }
            | TyRaw::Ref(_)
            | TyRaw::Slice(_)
            | TyRaw::Dyn(_)
            | TyRaw::Impl(_)
            | TyRaw::Other => None,
            TyRaw::Array(elem, _) => {
                self.ty_raw_to_owned_ty(doc, local_scope, elem, bindings, depth + 1)
            }
        }
    }

    /// Resolves a MIR type string into an [`OwnedTy`] (supporting workspace paths, generic type
    /// arguments, and owned tuples; returning `None` for refs, pointers, primitives, and std/core/alloc).
    pub(super) fn resolve_mir_owned_type(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        raw_ty: &str,
        depth: usize,
        record_unresolved: bool,
        stats: &mut AnalysisStats,
    ) -> Option<OwnedTy> {
        if depth > MAX_FIELD_DEPTH {
            return None;
        }
        let trimmed = raw_ty.trim();
        if let Some(inner) = trimmed.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            let elems: Vec<OwnedTy> = split_top_level_commas(inner)
                .into_iter()
                .filter_map(|e| {
                    self.resolve_mir_owned_type(pkg_idx, target_idx, e, depth + 1, false, stats)
                })
                .collect();
            return (!elems.is_empty()).then_some(OwnedTy::Tuple(elems));
        }
        if let Some((elem, len)) = parse_mir_array_type(trimmed) {
            return (len > 0)
                .then(|| {
                    self.resolve_mir_owned_type(pkg_idx, target_idx, elem, depth + 1, false, stats)
                })
                .flatten();
        }

        let (concrete, raw_args) = parse_mir_type_base_and_args(trimmed)?;
        // Fast skip for std/core/alloc paths unless shadowed by a local workspace module,
        // unwrapping always-owning wrappers into their first type argument.
        if self.is_external_std(pkg_idx, &concrete) {
            if is_always_owning_std_mir_path(&concrete.segments)
                && let Some(inner) = first_mir_type_arg(&raw_args)
            {
                return self.resolve_mir_owned_type(
                    pkg_idx,
                    target_idx,
                    inner,
                    depth + 1,
                    false,
                    stats,
                );
            }
            return None;
        }

        let tid =
            self.resolve_workspace_type(pkg_idx, target_idx, &concrete, record_unresolved, stats)?;
        let type_args: Vec<Option<OwnedTy>> = raw_args
            .into_iter()
            .filter(|a| !a.starts_with('\'') && parse_mir_const_usize(a).is_none())
            .map(|a| self.resolve_mir_owned_type(pkg_idx, target_idx, a, depth + 1, false, stats))
            .collect();
        Some(OwnedTy::Workspace { tid, type_args })
    }

    fn is_external_std(&self, pkg_idx: usize, concrete: &MirTypePath) -> bool {
        concrete.segments.len() >= 2
            && matches!(concrete.segments[0].as_str(), "std" | "core" | "alloc")
            && !self
                .type_by_path
                .contains_key(&(pkg_idx, concrete.segments.join("::")))
    }

    fn resolve_workspace_type(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        concrete: &MirTypePath,
        record_unresolved: bool,
        stats: &mut AnalysisStats,
    ) -> Option<TypeId> {
        let last_seg = concrete.segments.last()?.as_str();
        let full_path = concrete.segments.join("::");
        let mut candidates: Vec<TypeId> =
            self.lookup_type_in_crate(pkg_idx, target_idx, &full_path);

        if concrete.segments.len() >= 2 {
            let first = concrete.segments[0].as_str();
            let rest = concrete.segments[1..].join("::");
            if let Some(libs) = self.crate_ident_to_lib.get(first) {
                let reach = &self.reachable_pkgs[pkg_idx];
                for &(ext_pkg, ext_target) in libs {
                    if ext_pkg == pkg_idx {
                        continue;
                    }
                    if reach.as_ref().is_some_and(|set| !set.contains(&ext_pkg)) {
                        continue;
                    }
                    candidates.extend(self.lookup_type_in_crate(ext_pkg, ext_target, &rest));
                }
            }
        }

        let mut unique: Vec<TypeId> = Vec::new();
        for c in candidates {
            if !unique.contains(&c) {
                unique.push(c);
            }
        }
        let tid = match unique.as_slice() {
            [one] => one.clone(),
            [] => {
                if record_unresolved
                    && concrete.segments.len() == 1
                    && self.drop_type_names.contains(last_seg)
                {
                    stats.unrecoverable_short_types += 1;
                }
                return None;
            }
            _ => {
                stats.ambiguous_types += 1;
                return None;
            }
        };
        Some(tid)
    }

    /// Resolves a MIR local/parameter drop type to a unique workspace [`OwnedTy`].
    pub(super) fn resolve_drop_owned_type(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        caller_idx: usize,
        func: &ParsedMirFn,
        drop: &LiveLocalDrop,
        stats: &mut AnalysisStats,
    ) -> Option<OwnedTy> {
        let trimmed = drop.ty.trim();
        if (trimmed.starts_with('(') && trimmed.ends_with(')'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        {
            return self.resolve_mir_owned_type(pkg_idx, target_idx, trimmed, 0, false, stats);
        }
        let (concrete, raw_args) = parse_mir_type_base_and_args(trimmed)?;
        let last_seg = concrete.segments.last()?.as_str();

        // Fast skip for std/core/alloc paths unless shadowed by a local workspace module.
        if self.is_external_std(pkg_idx, &concrete) {
            return self.resolve_mir_owned_type(pkg_idx, target_idx, trimmed, 0, false, stats);
        }

        // For parameters `_1 .. _K`, resolve directly from the caller's SCIP/syn `FnSig`
        // (or enclosing `ImplInfo.self_ty` for owned `self`) so trimmed parameter short names
        // never rely on short-name guessing.
        if drop.is_param {
            if let Some(owned) =
                self.resolve_param_owned_type_from_scip(caller_idx, func, drop.local, &concrete)
            {
                return Some(owned);
            }
            // If MIR already provided a qualified path (`a::Guard` or `dep::Guard`), fall through
            // to exact path resolution; if MIR only gave a bare short name, only allow exact
            // crate-root match and otherwise report unrecoverable short type.
            if concrete.segments.len() == 1 {
                return self.short_param_type(pkg_idx, target_idx, last_seg, raw_args, stats);
            }
        }

        self.resolve_mir_owned_type(pkg_idx, target_idx, trimmed, 0, true, stats)
    }

    fn short_param_type(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        last_seg: &str,
        raw_args: Vec<&str>,
        stats: &mut AnalysisStats,
    ) -> Option<OwnedTy> {
        let root_match = self.lookup_type_in_crate(pkg_idx, target_idx, last_seg);
        match root_match.as_slice() {
            [one] => {
                let type_args = raw_args
                    .into_iter()
                    .filter(|a| !a.starts_with('\'') && parse_mir_const_usize(a).is_none())
                    .map(|a| self.resolve_mir_owned_type(pkg_idx, target_idx, a, 1, false, stats))
                    .collect();
                Some(OwnedTy::Workspace {
                    tid: one.clone(),
                    type_args,
                })
            }
            [] => {
                if matches!(
                    last_seg,
                    "Box" | "Pin" | "RefCell" | "Cell" | "Mutex" | "RwLock"
                ) && let Some(inner) = first_mir_type_arg(&raw_args)
                {
                    return self
                        .resolve_mir_owned_type(pkg_idx, target_idx, inner, 1, false, stats);
                }
                if self.drop_type_names.contains(last_seg) {
                    stats.unrecoverable_short_types += 1;
                }
                None
            }
            _ => {
                stats.ambiguous_types += 1;
                None
            }
        }
    }

    fn lookup_type_in_crate(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        crate_rel_path: &str,
    ) -> Vec<TypeId> {
        let Some(entries) = self
            .type_by_path
            .get(&(pkg_idx, crate_rel_path.to_string()))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (topt, tid) in entries {
            if (topt.is_none() || *topt == Some(target_idx)) && !out.contains(tid) {
                out.push(tid.clone());
            }
        }
        out
    }

    fn resolve_param_owned_type_from_scip(
        &self,
        caller_idx: usize,
        func: &ParsedMirFn,
        local_id: u32,
        concrete: &MirTypePath,
    ) -> Option<OwnedTy> {
        let param_pos = func.params.iter().position(|(id, _)| *id == local_id)?;
        let caller = &self.defs[caller_idx];
        let syn = self.ctx.syntax[caller.doc].as_ref()?;
        let sig = syn.fn_sig_at(caller.at)?;
        if sig.inputs.len() != func.params.len() {
            return None;
        }
        let input = &sig.inputs[param_pos];
        let is_owned_self = matches!(
            &input.ty,
            TyRaw::Path {
                name,
                segs: 1,
                qself: false,
                ..
            } if name == "Self"
        );
        let ty_raw = if is_owned_self {
            let (_, im) = innermost_impl(self.ctx, caller.doc, caller.at)?;
            &im.self_ty
        } else {
            &input.ty
        };
        let empty = HashMap::new();
        let owned = self.ty_raw_to_owned_ty(caller.doc, None, ty_raw, &empty, 0)?;
        let expected_name = concrete.segments.last()?.as_str();
        // Cross-check resolved SCIP type name (or unwrapped always-owning std wrapper) against MIR.
        let wrapper_matches = matches!(
            ty_raw,
            TyRaw::Path { at, qself: false, .. }
                if self.ctx.symbol_at(caller.doc, *at).is_some_and(|raw_sym| {
                    is_always_owning_std_scip_symbol(raw_sym, &self.members)
                        && Symbol::parse(raw_sym)
                            .and_then(|p| match p.descriptors.last() {
                                Some(Desc::Type(ty_name)) => Some(ty_name.as_str() == expected_name),
                                _ => None,
                            })
                            .unwrap_or(false)
                })
        );
        if wrapper_matches {
            return Some(owned);
        }
        let OwnedTy::Workspace { ref tid, .. } = owned else {
            return None;
        };
        let parsed = Symbol::parse(&tid.sym)?;
        let Some(Desc::Type(ty_name)) = parsed.descriptors.last() else {
            return None;
        };
        if ty_name.as_str() != expected_name {
            return None;
        }
        Some(owned)
    }

    /// Collects the outer type's own active `Drop::drop` impl (if any) and recursively descends
    /// into owned fields of uniquely defined workspace `struct` definitions.
    pub(super) fn collect_drop_callees(
        &self,
        owned: &OwnedTy,
        visited: &mut HashSet<TypeId>,
        depth: usize,
        stats: &mut AnalysisStats,
        out: &mut Vec<usize>,
    ) {
        if depth > MAX_FIELD_DEPTH {
            return;
        }
        match owned {
            OwnedTy::Tuple(elems) => {
                for el in elems {
                    self.collect_drop_callees(el, visited, depth + 1, stats, out);
                }
            }
            OwnedTy::Workspace { tid, type_args } => {
                // 1. Retain outer type's own manual `Drop::drop` impl when present.
                if let Some(callee) = self.resolve_drop_callee(tid, stats)
                    && !out.contains(&callee)
                {
                    out.push(callee);
                }
                // 2. Descend into owned fields of a uniquely defined workspace `struct`.
                if self.type_def_count.get(tid).copied().unwrap_or(0) != 1 {
                    return;
                }
                let Some(defs_list) = self.struct_defs.get(tid) else {
                    return;
                };
                if defs_list.len() != 1 {
                    return;
                }
                if !visited.insert(tid.clone()) {
                    return;
                }
                let info = &defs_list[0];
                let mut bindings: HashMap<&str, &OwnedTy> = HashMap::new();
                for (pname, arg) in info.type_params.iter().zip(type_args.iter()) {
                    if let Some(a) = arg {
                        bindings.insert(pname.as_str(), a);
                    }
                }
                for field_ty in &info.fields {
                    if let Some(field_owned) =
                        self.ty_raw_to_owned_ty(info.doc, tid.local_scope, field_ty, &bindings, 0)
                    {
                        self.collect_drop_callees(&field_owned, visited, depth + 1, stats, out);
                    }
                }
                visited.remove(tid);
            }
        }
    }

    /// Resolves a workspace [`TypeId`] to its unique active `Role::Graph` `Drop::drop` definition.
    fn resolve_drop_callee(&self, tid: &TypeId, stats: &mut AnalysisStats) -> Option<usize> {
        if self.type_def_count.get(tid).copied().unwrap_or(0) > 1 {
            stats.ambiguous_types += 1;
            return None;
        }
        let all = self.drop_impls.get(tid)?;
        if all.is_empty() {
            return None;
        }
        let mut filtered: Vec<usize> = all.clone();
        // If multiple Drop impls exist for `tid` (e.g. unknown-cfg platforms) or the Drop impl
        // carries a non-unconditional `#[cfg]`, cross-check against full rustc MIR of the defining
        // target when available.
        let need_mir_check = filtered.len() > 1
            || filtered
                .iter()
                .any(|&c| !self.defs[c].cfg.is_unconditional());
        if need_mir_check {
            filtered.retain(|&c| {
                let d = &self.defs[c];
                let Some((pi, ti)) = self.ctx.target_of_doc(d.doc) else {
                    return true;
                };
                let Some(compiled) = self.compiled_drop_impls.get(&(pi, ti)) else {
                    return true;
                };
                let Some((impl_idx, _)) = innermost_impl(self.ctx, d.doc, d.at) else {
                    return true;
                };
                compiled.contains(&(d.doc, impl_idx))
            });
        }
        match filtered.as_slice() {
            [one] => Some(*one),
            [] => None,
            _ => {
                stats.ambiguous_drop_impls += 1;
                None
            }
        }
    }
}
