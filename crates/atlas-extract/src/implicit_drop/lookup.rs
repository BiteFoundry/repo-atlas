use super::*;

/// Converts a 1-based `(line, char_col)` MIR position into a 0-based UTF-8 byte-offset [`Pos`].
pub(super) fn mir_pos_to_scip(ctx: &Ctx, doc: usize, line_1: u32, col_1: u32) -> Pos {
    let line0 = line_1.saturating_sub(1);
    let char_col0 = col_1.saturating_sub(1) as usize;
    let byte_col = ctx.line(doc, line0).map_or(char_col0, |line| {
        line.char_indices()
            .nth(char_col0)
            .map_or(line.len(), |(b, _)| b)
    });
    Pos {
        line: line0,
        col: byte_col as u32,
    }
}

/// Computes a document's crate-relative module path segments (e.g. `crates/foo/src/a/b.rs` -> `["a", "b"]`).
fn doc_module_segments(ctx: &Ctx, doc: usize, target_src: &str) -> Vec<String> {
    let d = &ctx.ix.documents[doc];
    if d.path == target_src {
        return Vec::new();
    }
    // Prefer SCIP namespaces of a top-level non-module def in `doc` when unambiguous (handles #[path]).
    let mut shortest_ns: Option<Vec<String>> = None;
    for def in &d.defs {
        let kind = ctx.ix.kind(&def.symbol);
        if kind == Kind::Module || kind == Kind::Field || kind == Kind::Variant {
            continue;
        }
        let Some(sym) = Symbol::parse(&def.symbol) else {
            continue;
        };
        let ns: Vec<String> = sym
            .descriptors
            .iter()
            .take_while(|x| matches!(x, Desc::Namespace(_)))
            .map(|x| match x {
                Desc::Namespace(n) => n.clone(),
                _ => unreachable!(),
            })
            .collect();
        if shortest_ns.as_ref().is_none_or(|cur| ns.len() < cur.len()) {
            shortest_ns = Some(ns);
        }
    }
    if let Some(ns) = shortest_ns {
        return ns;
    }
    // Fallback for barrel files containing only `pub use` items: derive from path relative to target root.
    let dir = module_dir(target_src);
    let rel = d.path.strip_prefix(&dir).unwrap_or(&d.path);
    let rel = rel.strip_suffix(".rs").unwrap_or(rel);
    let rel = rel.strip_suffix("/mod").unwrap_or(rel);
    if rel.is_empty() || matches!(rel, "lib" | "main" | "mod") {
        Vec::new()
    } else {
        rel.split('/')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    }
}

/// Whether document `doc` can belong to Cargo target `(pkg_idx, target_idx)`.
pub(super) fn doc_in_target(ctx: &Ctx, doc: usize, pkg_idx: usize, target_idx: usize) -> bool {
    ctx.doc_in_target(doc, (pkg_idx, target_idx))
}

/// Finds the innermost `ImplInfo` in `doc` containing `at`.
pub(crate) fn innermost_impl<'c, 'a>(
    ctx: &'c Ctx<'a>,
    doc: usize,
    at: Pos,
) -> Option<(usize, &'c ImplInfo)> {
    let syn = ctx.syntax[doc].as_ref()?;
    let i = syn.impl_ranges.find(at, |_| true)?;
    Some((i, &syn.impls[i]))
}

/// Matches a MIR impl header to its source impl, preferring an exact token match.
fn match_mir_impl_block(ctx: &Ctx, doc: usize, span: &ImplSpan) -> Option<usize> {
    let syn = ctx.syntax[doc].as_ref()?;
    let pos = mir_pos_to_scip(ctx, doc, span.start_line, span.start_col);
    syn.impl_ranges
        .matches(pos)
        .into_iter()
        .filter(|&i| {
            let at = syn.impls[i].impl_at;
            at == pos || (pos < at && at.line - pos.line <= 1)
        })
        .min_by_key(|&i| {
            let im = &syn.impls[i];
            (im.impl_at != pos, std::cmp::Reverse(im.range.start), i)
        })
}

/// Computes transitive normal dependency reachability per workspace package index.
fn reachable_workspace_packages(ctx: &Ctx) -> Vec<Option<HashSet<usize>>> {
    let name_to_idx: HashMap<&str, usize> = ctx
        .ws
        .packages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();
    let n = ctx.ws.packages.len();
    let mut out = Vec::with_capacity(n);
    for start in 0..n {
        if ctx.ws.packages[start].deps.is_none() {
            out.push(None);
            continue;
        }
        let mut seen = HashSet::from([start]);
        let mut stack = vec![start];
        while let Some(cur) = stack.pop() {
            if let Some(deps) = &ctx.ws.packages[cur].deps {
                for dep in deps {
                    if let Some(&di) = name_to_idx.get(dep.as_str())
                        && seen.insert(di)
                    {
                        stack.push(di);
                    }
                }
            }
        }
        out.push(Some(seen));
    }
    out
}

impl<'a> DropIndex<'a> {
    pub(crate) fn impl_visible(&self, caller: (usize, usize), owner: (usize, usize)) -> bool {
        caller == owner
            || ((caller.0 == owner.0
                || self.reachable_pkgs[caller.0]
                    .as_ref()
                    .is_some_and(|set| set.contains(&owner.0)))
                && self.ctx.ws.packages[owner.0].targets[owner.1]
                    .kind
                    .iter()
                    .any(|k| LIB_KINDS.contains(&k.as_str())))
    }

    /// Stable MIR may omit the package and module from a type that is unique in its unit.
    pub(crate) fn mir_type_ambiguous(&self, target: (usize, usize), raw: &str) -> bool {
        let raw = raw.trim_start_matches('&').trim_start_matches("mut ");
        let Some((path, _)) = parse_mir_type_base_and_args(raw) else {
            return false;
        };
        let name = path.segments.join("::");
        let mut types = self
            .type_by_path
            .iter()
            .filter(|((_, path), _)| {
                path == &name || (!name.contains("::") && path.rsplit("::").next() == Some(&name))
            })
            .flat_map(|((pkg, _), entries)| {
                entries.iter().filter_map(|(ti, tid)| {
                    let visible = match ti {
                        Some(ti) => self.impl_visible(target, (*pkg, *ti)),
                        None => {
                            target.0 == *pkg
                                || self.reachable_pkgs[target.0]
                                    .as_ref()
                                    .is_some_and(|set| set.contains(pkg))
                        }
                    };
                    visible.then_some(tid)
                })
            });
        types
            .next()
            .is_some_and(|first| types.any(|other| first != other))
    }

    pub(super) fn build(
        ctx: &'a Ctx<'a>,
        defs: &'a [Def],
        members: &HashSet<&str>,
        skip_doc: &[bool],
        parsed_units: &[ParsedUnit],
    ) -> Self {
        let pkg_name_to_idx: HashMap<&str, usize> = ctx
            .ws
            .packages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.as_str(), i))
            .collect();
        let mut index = Self {
            ctx,
            defs,
            members: members.iter().map(|s| (*s).to_string()).collect(),
            crate_ident_to_lib: library_targets(ctx),
            reachable_pkgs: reachable_workspace_packages(ctx),
            caller_defs: HashMap::new(),
            docs_by_path: HashMap::new(),
            type_by_path: WorkspaceTypePaths::new(),
            type_def_count: HashMap::new(),
            struct_defs: HashMap::new(),
            aliases: HashMap::new(),
            drop_impls: HashMap::new(),
            drop_type_names: HashSet::new(),
            compiled_drop_impls: HashMap::new(),
        };
        index.index_types(skip_doc, &pkg_name_to_idx);
        index.index_reexports(skip_doc, &pkg_name_to_idx);
        index.index_drop_impls(members);
        index.index_callers();
        index.index_compiled_drops(parsed_units);
        index
    }

    fn index_types(&mut self, skip_doc: &[bool], pkg_name_to_idx: &HashMap<&str, usize>) {
        let ctx = self.ctx;
        let defs = self.defs;

        // 1. Collect all workspace Type defs (separating aliases from concrete ADTs).
        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let target_opt = ctx.target_of_doc(di).map(|(_, t)| t);
            for def in &d.defs {
                if ctx.ix.kind(&def.symbol) != Kind::Type {
                    continue;
                }
                let Some(sym) = Symbol::parse(&def.symbol) else {
                    continue;
                };
                if !self.members.contains(sym.package.as_str()) {
                    continue;
                }
                let Some(&pi) = pkg_name_to_idx.get(sym.package.as_str()) else {
                    continue;
                };
                let enclosing_fn = ctx.enclosing(di, def.at);
                if let Some(f) = enclosing_fn
                    && defs[f].role != Role::Graph
                {
                    continue;
                }
                let tid = TypeId {
                    sym: def.symbol.clone(),
                    local_scope: enclosing_fn,
                };
                self.index_type(di, def.at, tid, &sym, pi, target_opt);
            }
        }
    }

    fn index_type(
        &mut self,
        di: usize,
        at: Pos,
        tid: TypeId,
        sym: &Symbol,
        pi: usize,
        target_opt: Option<usize>,
    ) {
        let enclosing_fn = tid.local_scope;
        let defs = self.defs;
        let syn = self.ctx.syntax[di].as_ref();
        // Check if this is a `type Alias = Target;` or a `struct` with owned fields.
        if let Some(ti) = syn.and_then(|s| s.type_items.iter().find(|t| t.at == at)) {
            if ti.kind == TypeItemKind::Alias {
                if let Some(rhs) = &ti.alias_target {
                    self.aliases.entry(tid).or_default().push((di, rhs.clone()));
                }
                return;
            }
            if ti.kind == TypeItemKind::Struct && !ti.fields.is_empty() {
                self.struct_defs
                    .entry(tid.clone())
                    .or_default()
                    .push(StructDefInfo {
                        doc: di,
                        type_params: ti.type_params.clone(),
                        fields: ti.fields.clone(),
                    });
            }
        }

        *self.type_def_count.entry(tid.clone()).or_default() += 1;
        let crate_path = if let Some(f) = enclosing_fn {
            let fn_path = defs[f].sym.crate_path();
            let raw_cp = sym.crate_path();
            if raw_cp.starts_with(&format!("{fn_path}::")) {
                raw_cp
            } else if let Some(Desc::Type(ty_name)) = sym.descriptors.last() {
                format!("{fn_path}::{ty_name}")
            } else {
                raw_cp
            }
        } else {
            sym.crate_path()
        };
        self.type_by_path
            .entry((pi, crate_path))
            .or_default()
            .push((target_opt, tid));
    }

    fn resolve_alias_raw(&self, start: &TypeId) -> Option<TypeId> {
        let ctx = self.ctx;

        let mut cur = start.clone();
        let mut visited = HashSet::new();
        for _ in 0..8 {
            let Some(list) = self.aliases.get(&cur) else {
                return Some(cur);
            };
            if list.len() != 1 || !visited.insert(cur.clone()) {
                return None;
            }
            let (adoc, rhs) = &list[0];
            let TyRaw::Path {
                at, qself: false, ..
            } = rhs
            else {
                return None;
            };
            let target_raw = ctx.symbol_at(*adoc, *at)?;
            if ctx.ix.kind(target_raw) != Kind::Type {
                return None;
            }
            let target_sym = Symbol::parse(target_raw)?;
            if !self.members.contains(target_sym.package.as_str()) {
                return None;
            }
            let next_scope = cur.local_scope.filter(|&f| {
                let cand = TypeId {
                    sym: Sym::from(target_raw),
                    local_scope: Some(f),
                };
                self.type_def_count.contains_key(&cand) || self.aliases.contains_key(&cand)
            });
            cur = TypeId {
                sym: Sym::from(target_raw),
                local_scope: next_scope,
            };
        }
        None
    }

    fn reexport_type(&self, di: usize, at: Pos) -> Option<TypeId> {
        let target_raw = self.ctx.symbol_at(di, at)?;
        if self.ctx.ix.kind(target_raw) != Kind::Type {
            return None;
        }
        let target_sym = Symbol::parse(target_raw)?;
        if !self.members.contains(target_sym.package.as_str()) {
            return None;
        }
        let raw_tid = TypeId {
            sym: Sym::from(target_raw),
            local_scope: None,
        };
        let resolved = self.resolve_alias_raw(&raw_tid)?;
        self.type_def_count
            .contains_key(&resolved)
            .then_some(resolved)
    }

    fn index_reexports(&mut self, skip_doc: &[bool], pkg_name_to_idx: &HashMap<&str, usize>) {
        let ctx = self.ctx;
        // 2. Collect module-level `pub use` re-exports into `type_by_path`.
        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let Some(syn) = ctx.syntax[di].as_ref() else {
                continue;
            };
            if syn.reexports.is_empty() {
                continue;
            }
            let Some(pkg) = ctx.ws.package_of(&d.path) else {
                continue;
            };
            let Some(&pi) = pkg_name_to_idx.get(pkg.name.as_str()) else {
                continue;
            };
            let target_opt = ctx.target_of_doc(di).map(|(_, t)| t);
            let target_src = target_opt
                .and_then(|t| pkg.targets.get(t))
                .or_else(|| pkg.targets.first())
                .map_or("", |t| t.src_path.as_str());
            let doc_mods = doc_module_segments(ctx, di, target_src);

            for re in &syn.reexports {
                let Some(resolved) = self.reexport_type(di, re.target_at) else {
                    continue;
                };
                let mut segs = doc_mods.clone();
                segs.extend(re.inline_mods.iter().cloned());
                segs.push(re.name.clone());
                let exported_path = segs.join("::");
                self.type_by_path
                    .entry((pi, exported_path))
                    .or_default()
                    .push((target_opt, resolved));
            }
        }
    }

    fn index_drop_impls(&mut self, members: &HashSet<&str>) {
        let ctx = self.ctx;
        let defs = self.defs;
        // 3. Index active `Role::Graph` manual `Drop::drop` implementations.
        for (i, d) in defs.iter().enumerate() {
            if d.role != Role::Graph || d.sym.method() != Some("drop") || d.sym.impl_of().is_none()
            {
                continue;
            }
            let Some((_, im)) = innermost_impl(ctx, d.doc, d.at) else {
                continue;
            };
            let Some((_, trait_at)) = &im.trait_ else {
                continue;
            };
            let Some(tr_sym) = ctx.symbol_at(d.doc, *trait_at) else {
                continue;
            };
            if !is_std_drop_trait(tr_sym, members) {
                continue;
            }
            let Some(resolved_tid) = self.drop_self_type(d, im) else {
                continue;
            };
            if let Some(parsed) = Symbol::parse(&resolved_tid.sym)
                && let Some(Desc::Type(ty_name)) = parsed.descriptors.last()
            {
                self.drop_type_names.insert(ty_name.clone());
            }
            self.drop_impls.entry(resolved_tid).or_default().push(i);
        }
    }

    fn drop_self_type(&self, d: &Def, im: &ImplInfo) -> Option<TypeId> {
        let ctx = self.ctx;

        let TyRaw::Path {
            at: self_at,
            qself: false,
            ..
        } = &im.self_ty
        else {
            return None;
        };
        let self_raw = ctx.symbol_at(d.doc, *self_at)?;
        if ctx.ix.kind(self_raw) != Kind::Type {
            return None;
        }
        let self_sym = Symbol::parse(self_raw)?;
        if !self.members.contains(self_sym.package.as_str()) {
            return None;
        }
        let impl_fn = ctx.enclosing(d.doc, im.range.start);
        let local_scope = impl_fn.filter(|&f| {
            let cand = TypeId {
                sym: Sym::from(self_raw),
                local_scope: Some(f),
            };
            self.type_def_count.contains_key(&cand) || self.aliases.contains_key(&cand)
        });
        let raw_tid = TypeId {
            sym: Sym::from(self_raw),
            local_scope,
        };
        self.resolve_alias_raw(&raw_tid)
    }

    fn index_callers(&mut self) {
        let ctx = self.ctx;
        let defs = self.defs;
        for (i, d) in defs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.role != Role::TestOnly)
        {
            let mut owners = vec![d.sym.package.as_str()];
            for &(pi, _) in ctx.module_units[d.doc].keys() {
                let name = ctx.ws.packages[pi].name.as_str();
                if !owners.contains(&name) {
                    owners.push(name);
                }
            }
            for owner in owners {
                let entry = self.caller_defs.entry(owner).or_default();
                if d.sym.impl_of().is_none() {
                    entry.paths.entry(d.sym.crate_path()).or_default().push(i);
                    if let Some(name) = d.sym.method() {
                        entry.names.entry(name).or_default().push(i);
                    }
                } else if let Some(name) = d.sym.method()
                    && let Some((imp, _)) = innermost_impl(ctx, d.doc, d.at)
                {
                    entry.methods.entry((d.doc, imp, name)).or_default().push(i);
                }
            }
        }
        for (i, doc) in ctx.ix.documents.iter().enumerate() {
            self.docs_by_path.entry(&doc.path).or_default().push(i);
        }
    }

    fn index_compiled_drops(&mut self, parsed_units: &[ParsedUnit]) {
        let ctx = self.ctx;
        // 4. Record MIR-compiled `::drop` impl blocks per `(pkg_idx, target_idx)` from full rustc MIR.
        for (target_key, full_rustc, fns) in parsed_units {
            let Some((pi, ti)) = *target_key else {
                continue;
            };
            if !*full_rustc {
                continue;
            }
            let entry = self.compiled_drop_impls.entry((pi, ti)).or_default();
            for f in fns {
                if let MirFnHeader::ImplMethod {
                    impl_span, method, ..
                } = &f.header
                    && method == "drop"
                    && let Some(doc) =
                        find_doc_for_mir_file(ctx, &self.docs_by_path, pi, ti, &impl_span.file)
                    && let Some(impl_idx) = match_mir_impl_block(ctx, doc, impl_span)
                {
                    entry.insert((doc, impl_idx));
                }
            }
        }
    }

    pub(super) fn resolve_caller(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        func: &ParsedMirFn,
        error: &mut Option<CallerError>,
        compared: &mut usize,
    ) -> Option<usize> {
        let defs = self
            .caller_defs
            .get(self.ctx.ws.packages[pkg_idx].name.as_str())?;
        let in_target = |i: usize| doc_in_target(self.ctx, self.defs[i].doc, pkg_idx, target_idx);
        let arity = |i| fn_arity_compatible(self.ctx, self.defs, i, func.params.len());
        let mut unique = |candidates: &mut dyn Iterator<Item = usize>| {
            let first = candidates.next()?;
            if candidates.next().is_some() {
                *error = Some(CallerError::Ambiguous);
                return None;
            }
            Some(first)
        };
        match &func.header {
            MirFnHeader::ImplMethod {
                module_prefix,
                impl_span,
                method,
            } => {
                let doc = find_doc_for_mir_file(
                    self.ctx,
                    &self.docs_by_path,
                    pkg_idx,
                    target_idx,
                    &impl_span.file,
                )?;
                let imp = match_mir_impl_block(self.ctx, doc, impl_span)?;
                let cands = defs.methods.get(&(doc, imp, method.as_str()))?;
                unique(&mut cands.iter().copied().filter(|&i| {
                    *compared += 1;
                    module_prefix.is_empty()
                        || cands.len() == 1
                        || impl_def_matches_prefix(self.ctx, self.defs, i, module_prefix)
                }))
            }
            MirFnHeader::PathFn { segments } => {
                if let Some(cands) = defs.paths.get(&segments.join("::")) {
                    let mut candidates = cands
                        .iter()
                        .copied()
                        .filter(|&i| {
                            *compared += 1;
                            in_target(i)
                        })
                        .peekable();
                    if candidates.peek().is_some() {
                        return unique(&mut candidates).filter(|&i| arity(i));
                    }
                }
                let [name] = segments.as_slice() else {
                    return None;
                };
                let i = unique(
                    &mut defs.names.get(name.as_str())?.iter().copied().filter(|&i| {
                        *compared += 1;
                        !self.ctx.ix.is_trait_method(&self.defs[i].symbol) && in_target(i)
                    }),
                )?;
                if !arity(i) {
                    *error = Some(CallerError::ShortArity);
                    return None;
                }
                Some(i)
            }
        }
    }
}

fn library_targets(ctx: &Ctx) -> HashMap<String, Vec<(usize, usize)>> {
    let mut crate_ident_to_lib: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (pi, p) in ctx.ws.packages.iter().enumerate() {
        let mut has_lib = false;
        for (ti, t) in p.targets.iter().enumerate() {
            if t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())) {
                has_lib = true;
                crate_ident_to_lib
                    .entry(t.name.replace('-', "_"))
                    .or_default()
                    .push((pi, ti));
            }
        }
        if !has_lib && !p.targets.is_empty() {
            crate_ident_to_lib
                .entry(p.name.replace('-', "_"))
                .or_default()
                .push((pi, 0));
        }
    }
    crate_ident_to_lib
}

/// Checks whether `defs[idx]`'s `syn` `FnSig` (when present) has the same parameter count as MIR.
pub(super) fn fn_arity_compatible(ctx: &Ctx, defs: &[Def], idx: usize, mir_params: usize) -> bool {
    let d = &defs[idx];
    let Some(syn) = ctx.syntax[d.doc].as_ref() else {
        return true;
    };
    let Some(sig) = syn.fn_sig_at(d.at) else {
        return true;
    };
    sig.inputs.len() == mir_params
}

/// Checks whether an impl method `Def`'s module/enclosing-fn prefix matches MIR's `module_prefix`.
fn impl_def_matches_prefix(ctx: &Ctx, defs: &[Def], idx: usize, prefix: &[String]) -> bool {
    let d = &defs[idx];
    let mut segs: Vec<String> = d
        .sym
        .descriptors
        .iter()
        .take_while(|x| matches!(x, Desc::Namespace(_)))
        .map(|x| match x {
            Desc::Namespace(n) => n.clone(),
            _ => unreachable!(),
        })
        .collect();
    if let Some(enclosing) = ctx.enclosing(d.doc, d.range.start)
        && let Some(m) = defs[enclosing].sym.method()
    {
        segs.push(m.to_string());
    }
    segs == prefix
}

/// Matches a `MirUnit` to its workspace `(package_idx, target_idx)`.
pub(super) fn match_mir_unit_target(ctx: &Ctx, unit: &MirUnit) -> Option<(usize, usize)> {
    let root_norm = norm_slash(&unit.root_file);
    let (pi, pkg) = ctx
        .ws
        .packages
        .iter()
        .enumerate()
        .find(|(_, p)| p.name == unit.package)?;
    // Prefer exact match on both `src_path` and `target_name`.
    if let Some(ti) = pkg
        .targets
        .iter()
        .position(|t| norm_slash(&t.src_path) == root_norm && t.name == unit.target_name)
    {
        return Some((pi, ti));
    }
    // Fallback: unique match on `src_path` within the package.
    let by_root: Vec<usize> = pkg
        .targets
        .iter()
        .enumerate()
        .filter(|(_, t)| norm_slash(&t.src_path) == root_norm)
        .map(|(i, _)| i)
        .collect();
    if by_root.len() == 1 {
        return Some((pi, by_root[0]));
    }
    None
}

/// Matches a MIR `<impl at file:...>` path to a unique SCIP document in `(pkg_idx, target_idx)`.
pub(super) fn find_doc_for_mir_file(
    ctx: &Ctx,
    docs_by_path: &HashMap<&str, Vec<usize>>,
    pkg_idx: usize,
    target_idx: usize,
    mir_file: &str,
) -> Option<usize> {
    let norm = norm_slash(mir_file);
    let matching = |path: &str| {
        docs_by_path
            .get(path)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&doc| doc_in_target(ctx, doc, pkg_idx, target_idx))
    };
    matching(&norm).next().or_else(|| {
        let mut matches = norm
            .match_indices('/')
            .flat_map(|(i, _)| matching(&norm[i + 1..]));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    })
}
