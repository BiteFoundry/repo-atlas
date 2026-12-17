//! Non-graph test impact dependencies (`const`/`static`, serde-serializable types, and
//! `Role::TestOnly` helpers) and target-scoped test identity.
//!
//! Keeps the product call graph (`base.functions` / `base.edges`) unchanged while attaching
//! compact `(id, kind, hash)` dependency fingerprints to each `Test` record so `atlas-engine`
//! detects changes to constants, serialization schemas, and test-only helpers.
use crate::index::{Kind, Pos, Range};
use crate::symbol::Symbol;
use crate::{Ctx, Def, Role, is_const_or_static_sig, shared_dirs, source};
use atlas_model::hash::body_hash;
use atlas_model::schema::{TestDep, TestDepKind};
use std::collections::{HashMap, HashSet, VecDeque};

struct ConstEntry<'a> {
    doc: usize,
    at: Pos,
    init: Range,
    /// Enclosing lexical block when declared inside a function body (kept for shadowing).
    scope: Option<Range>,
    id: String,
    hash: String,
    _symbol: &'a str,
}

struct SerdeTypeEntry<'a> {
    doc: usize,
    at: Pos,
    range: Range,
    id: String,
    hash: String,
    _symbol: &'a str,
}

struct RawConst<'a> {
    doc: usize,
    at: Pos,
    init: Range,
    scope: Option<Range>,
    path: String,
    hash: String,
    symbol: &'a str,
}

struct RawType<'a> {
    doc: usize,
    at: Pos,
    range: Range,
    path: String,
    hash: String,
    symbol: &'a str,
}

/// Precomputed workspace non-graph items and helper fingerprints for `build_tests`.
pub(crate) struct TestDepIndex<'a> {
    /// Disambiguated `(id, hash)` for each `Def` index with `Role::TestOnly`.
    helpers: HashMap<usize, (String, String)>,
    /// The consts and serde types each `Role::TestOnly` def refers to directly, scanned once for
    /// all the tests that reach it.
    helper_refs: HashMap<usize, (Vec<usize>, Vec<usize>)>,
    consts: Vec<ConstEntry<'a>>,
    const_by_symbol: HashMap<&'a str, Vec<usize>>,
    /// Direct `const -> const` references.
    const_to_const: Vec<Vec<usize>>,
    /// Direct `const -> serde type` references.
    const_to_type: Vec<Vec<usize>>,
    serde_types: Vec<SerdeTypeEntry<'a>>,
    serde_by_symbol: HashMap<&'a str, Vec<usize>>,
    /// Direct `serde type -> serde type` field/generic references.
    type_to_type: Vec<Vec<usize>>,
    /// Direct `serde type -> const` references (e.g. array lengths, const defaults).
    type_to_const: Vec<Vec<usize>>,
}

fn disambiguate_paths(raw: Vec<(String, &str)>) -> Vec<String> {
    let mut path_counts: HashMap<&str, usize> = HashMap::new();
    for (p, _) in &raw {
        *path_counts.entry(p.as_str()).or_default() += 1;
    }
    let mut ids: Vec<String> = raw
        .iter()
        .map(|(p, file)| {
            if path_counts.get(p.as_str()).is_some_and(|&n| n > 1) {
                format!("{p}@{file}")
            } else {
                p.clone()
            }
        })
        .collect();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for id in &mut ids {
        let n = seen.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            *id = format!("{id}#{n}");
        }
    }
    ids
}

fn attrs_have_serde_attr(attrs: &[syn::Attribute]) -> bool {
    for attr in attrs {
        if attr.path().is_ident("serde") {
            return true;
        }
        if attr.path().is_ident("cfg_attr") {
            let mut found = false;
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("serde") {
                    found = true;
                }
                if meta.input.peek(syn::token::Paren) {
                    let content;
                    let _ = syn::parenthesized!(content in meta.input);
                    let _: proc_macro2::TokenStream = content.parse()?;
                } else if meta.input.peek(syn::Token![=]) {
                    let _ = meta.value()?.parse::<syn::Expr>();
                }
                Ok(())
            });
            if found {
                return true;
            }
        }
    }
    false
}

fn attrs_derive_serde(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let mut found = false;
        crate::defs::visit_derives(attr, |name| {
            if matches!(name.to_string().as_str(), "Serialize" | "Deserialize") {
                found = true;
            }
        });
        found
    })
}

fn is_serde_item(code: &str) -> bool {
    // every form below names one of these, and most types name none: they skip the parse
    if !["serde", "Serialize", "Deserialize"]
        .iter()
        .any(|word| code.contains(word))
    {
        return false;
    }
    let parsed = syn::parse_str::<syn::Item>(code);
    let result = match parsed {
        Ok(syn::Item::Struct(s)) => {
            attrs_derive_serde(&s.attrs)
                || attrs_have_serde_attr(&s.attrs)
                || s.fields.iter().any(|f| attrs_have_serde_attr(&f.attrs))
        }
        Ok(syn::Item::Enum(e)) => {
            attrs_derive_serde(&e.attrs)
                || attrs_have_serde_attr(&e.attrs)
                || e.variants.iter().any(|v| {
                    attrs_have_serde_attr(&v.attrs)
                        || v.fields.iter().any(|f| attrs_have_serde_attr(&f.attrs))
                })
        }
        Ok(syn::Item::Union(u)) => {
            attrs_derive_serde(&u.attrs)
                || attrs_have_serde_attr(&u.attrs)
                || u.fields
                    .named
                    .iter()
                    .any(|f| attrs_have_serde_attr(&f.attrs))
        }
        _ => false,
    };
    proc_macro2::extra::invalidate_current_thread_spans();
    result
}

/// Target-scoped stable identifier for a test definition.
pub(crate) fn test_id(ctx: &Ctx, d: &Def) -> String {
    let pkg = &d.sym.package;
    let name = d.sym.crate_path();
    if let Some((pi, ti)) = ctx.target_of_doc(d.doc) {
        let target = &ctx.ws.packages[pi].targets[ti];
        let kind = target.kind.first().map(String::as_str).unwrap_or("target");
        format!("{pkg}::{kind}:{}::{name}", target.name)
    } else {
        format!("{pkg}::{}::{name}", ctx.ix.documents[d.doc].path)
    }
}

#[derive(Default)]
struct PendingDeps {
    const_queue: VecDeque<usize>,
    const_seen: HashSet<usize>,
    type_queue: VecDeque<usize>,
    type_seen: HashSet<usize>,
}

impl PendingDeps {
    fn add_const(&mut self, index: &TestDepIndex, ci: usize) {
        if index.consts[ci].scope.is_none() && self.const_seen.insert(ci) {
            self.const_queue.push_back(ci);
        }
    }

    fn add_type(&mut self, ti: usize) {
        if self.type_seen.insert(ti) {
            self.type_queue.push_back(ti);
        }
    }
}

/// Constants/statics and serde-serializable types across workspace documents, in document order.
fn collect_items<'a>(
    ctx: &Ctx<'a>,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
) -> (Vec<RawConst<'a>>, Vec<RawType<'a>>) {
    let documents = &ctx.ix.documents;
    let per_doc = atlas_common::par::map(
        documents.len(),
        |di| documents[di].defs.len(),
        |di| doc_items(ctx, defs, members, skip_doc, di),
    );
    let mut raw_consts: Vec<RawConst<'a>> = Vec::new();
    let mut raw_types: Vec<RawType<'a>> = Vec::new();
    for (consts, types) in per_doc {
        raw_consts.extend(consts);
        raw_types.extend(types);
    }
    (raw_consts, raw_types)
}

fn doc_items<'a>(
    ctx: &Ctx<'a>,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    di: usize,
) -> (Vec<RawConst<'a>>, Vec<RawType<'a>>) {
    let ix = ctx.ix;
    let mut raw_consts: Vec<RawConst<'a>> = Vec::new();
    let mut raw_types: Vec<RawType<'a>> = Vec::new();
    if !skip_doc[di]
        && let Some(text) = ctx.text(di)
    {
        let lines: Vec<&str> = text.lines().collect();

        for def in &ix.documents[di].defs {
            let kind = ix.kind(&def.symbol);
            let Some(sym) = Symbol::parse(&def.symbol) else {
                continue;
            };
            if !members.contains(sym.package.as_str()) {
                continue;
            }

            // Serde-annotated or Serialize/Deserialize-deriving types
            if kind == Kind::Type {
                if let Some(it) = source::cut(&lines, def.range)
                    && is_serde_item(&it.code)
                {
                    raw_types.push(RawType {
                        doc: di,
                        at: def.at,
                        range: def.range,
                        path: sym.path(),
                        hash: body_hash(&it.code),
                        symbol: &def.symbol,
                    });
                }
                continue;
            }

            if kind.is_function()
                || matches!(
                    kind,
                    Kind::Field | Kind::Trait | Kind::Module | Kind::Variant
                )
            {
                continue;
            }

            if let Some(item) = constant(ctx, defs, di, def, &sym, kind, &lines) {
                raw_consts.push(item);
            }
        }
    }
    (raw_consts, raw_types)
}

fn constant<'a>(
    ctx: &Ctx,
    defs: &[Def],
    di: usize,
    def: &'a crate::index::Def,
    sym: &Symbol,
    kind: Kind,
    lines: &[&str],
) -> Option<RawConst<'a>> {
    let ix = ctx.ix;
    let syn = ctx.syntax[di].as_ref();
    // Constants and statics (module-level, associated, and block-local for shadowing)
    let (span, init, scope) =
        if let Some(ci) = syn.and_then(|s| s.consts.iter().find(|c| c.at == def.at)) {
            let span = Range {
                start: def.range.start.min(ci.range.start),
                end: def.range.end.max(ci.range.end),
            };
            (span, ci.init, ci.scope)
        } else {
            let sig = ix.symbols.get(&def.symbol).and_then(|i| i.sig.as_deref());
            let line = lines.get(def.at.line as usize).copied();
            let looks_const_or_static = kind.is_const_or_static()
                || (def.symbol.ends_with('.')
                    && !def.symbol.ends_with(").")
                    && (sig.is_some_and(is_const_or_static_sig)
                        || line.is_some_and(is_const_or_static_sig)));
            if !looks_const_or_static || def.range.start >= def.range.end {
                return None;
            }
            let scope = ctx.enclosing(di, def.at).map(|f| defs[f].range);
            (def.range, def.range, scope)
        };

    let it = source::cut(lines, span)?;
    Some(RawConst {
        doc: di,
        at: def.at,
        init,
        scope,
        path: sym.path(),
        hash: body_hash(&it.code),
        symbol: &def.symbol,
    })
}

impl<'a> TestDepIndex<'a> {
    pub(crate) fn build(
        ctx: &Ctx<'a>,
        defs: &'a [Def],
        members: &HashSet<&str>,
        skip_doc: &[bool],
    ) -> Self {
        let ix = ctx.ix;

        // Test-only helper IDs & body hashes
        let helper_indices: Vec<usize> = defs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.role == Role::TestOnly)
            .map(|(i, _)| i)
            .collect();
        let helper_raw: Vec<(String, &str)> = helper_indices
            .iter()
            .map(|&i| (defs[i].sym.path(), ix.documents[defs[i].doc].path.as_str()))
            .collect();
        let helper_ids = disambiguate_paths(helper_raw);
        let helpers: HashMap<usize, (String, String)> = helper_indices
            .into_iter()
            .zip(helper_ids)
            .map(|(i, id)| (i, (id, body_hash(&defs[i].item.code))))
            .collect();

        let (raw_consts, raw_types) = collect_items(ctx, defs, members, skip_doc);
        let (consts, const_by_symbol) = Self::index_constants(ix, raw_consts);
        let type_ids = disambiguate_paths(
            raw_types
                .iter()
                .map(|rt| (rt.path.clone(), ix.documents[rt.doc].path.as_str()))
                .collect(),
        );
        let mut serde_types = Vec::with_capacity(raw_types.len());
        let mut serde_by_symbol: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for (rt, id) in raw_types.into_iter().zip(type_ids) {
            let idx = serde_types.len();
            serde_types.push(SerdeTypeEntry {
                doc: rt.doc,
                at: rt.at,
                range: rt.range,
                id,
                hash: rt.hash,
                _symbol: rt.symbol,
            });
            serde_by_symbol.entry(rt.symbol).or_default().push(idx);
        }

        let mut index = Self {
            helpers,
            helper_refs: HashMap::new(),
            consts,
            const_by_symbol,
            const_to_const: Vec::new(),
            const_to_type: Vec::new(),
            serde_types,
            serde_by_symbol,
            type_to_type: Vec::new(),
            type_to_const: Vec::new(),
        };

        // Transitive const -> const / serde type and serde type -> serde type / const edges
        index.link_constants(ctx);
        index.link_types(ctx);
        let helper_list: Vec<usize> = index.helpers.keys().copied().collect();
        let refs = atlas_common::par::map(
            helper_list.len(),
            |k| defs[helper_list[k]].item.code.len(),
            |k| {
                let mut pending = PendingDeps::default();
                let h = helper_list[k];
                index.scan_refs(ctx, &defs[h], h, true, &mut pending);
                (pending.const_queue.into(), pending.type_queue.into())
            },
        );
        index.helper_refs = helper_list.into_iter().zip(refs).collect();
        index
    }

    fn index_constants(
        ix: &crate::index::Index,
        raw_consts: Vec<RawConst<'a>>,
    ) -> (Vec<ConstEntry<'a>>, HashMap<&'a str, Vec<usize>>) {
        // Only non-local (`scope.is_none()`) constants are emitted as TestDeps, so only count
        // those when disambiguating duplicate paths (a function-local shadowing const should not
        // force `@file` onto an otherwise unique module-level const).
        let mut const_path_counts: HashMap<String, usize> = HashMap::new();
        for rc in &raw_consts {
            if rc.scope.is_none() {
                *const_path_counts.entry(rc.path.clone()).or_default() += 1;
            }
        }
        let mut const_seen_ids: HashMap<String, usize> = HashMap::new();
        let mut consts = Vec::with_capacity(raw_consts.len());
        let mut const_by_symbol: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for rc in raw_consts {
            let id = if rc.scope.is_some() {
                rc.path
            } else {
                let mut base = if const_path_counts
                    .get(rc.path.as_str())
                    .is_some_and(|&n| n > 1)
                {
                    format!("{}@{}", rc.path, ix.documents[rc.doc].path)
                } else {
                    rc.path
                };
                let n = const_seen_ids.entry(base.clone()).or_default();
                *n += 1;
                if *n > 1 {
                    base = format!("{base}#{n}");
                }
                base
            };
            let idx = consts.len();
            consts.push(ConstEntry {
                doc: rc.doc,
                at: rc.at,
                init: rc.init,
                scope: rc.scope,
                id,
                hash: rc.hash,
                _symbol: rc.symbol,
            });
            const_by_symbol.entry(rc.symbol).or_default().push(idx);
        }

        (consts, const_by_symbol)
    }

    fn link_constants(&mut self, ctx: &Ctx) {
        let ix = ctx.ix;
        let mut const_to_const = vec![Vec::new(); self.consts.len()];
        let mut const_to_type = vec![Vec::new(); self.consts.len()];
        for (ci, c) in self.consts.iter().enumerate() {
            let owner_fn = ctx.enclosing(c.doc, c.at);
            let refs = &ix.documents[c.doc].refs;
            let start = refs.partition_point(|r| r.at < c.init.start);
            for r in refs[start..].iter().take_while(|r| c.init.contains(r.at)) {
                if r.at == c.at
                    || ctx.enclosing(c.doc, r.at) != owner_fn
                    || ctx.in_nested_const_init(c.doc, r.at, c.init)
                {
                    continue;
                }
                if let Some(other) = self.resolve_const(ctx, &r.symbol, c.doc, r.at, Some(ci))
                    && !const_to_const[ci].contains(&other)
                {
                    const_to_const[ci].push(other);
                } else if let Some(ti) = self.resolve_serde_type(ctx, &r.symbol, c.doc)
                    && !const_to_type[ci].contains(&ti)
                {
                    const_to_type[ci].push(ti);
                }
            }
        }

        self.const_to_const = const_to_const;
        self.const_to_type = const_to_type;
    }
    fn link_types(&mut self, ctx: &Ctx) {
        let ix = ctx.ix;
        let mut type_to_type = vec![Vec::new(); self.serde_types.len()];
        let mut type_to_const = vec![Vec::new(); self.serde_types.len()];
        for (ti, t) in self.serde_types.iter().enumerate() {
            let refs = &ix.documents[t.doc].refs;
            let start = refs.partition_point(|r| r.at < t.range.start);
            for r in refs[start..].iter().take_while(|r| t.range.contains(r.at)) {
                if r.at == t.at {
                    continue;
                }
                if let Some(other) = self.resolve_serde_type(ctx, &r.symbol, t.doc)
                    && other != ti
                    && !type_to_type[ti].contains(&other)
                {
                    type_to_type[ti].push(other);
                } else if let Some(ci) = self.resolve_const(ctx, &r.symbol, t.doc, r.at, None)
                    && !type_to_const[ti].contains(&ci)
                {
                    type_to_const[ti].push(ci);
                }
            }
        }

        self.type_to_type = type_to_type;
        self.type_to_const = type_to_const;
    }

    fn resolve_const(
        &self,
        ctx: &Ctx,
        symbol: &str,
        doc: usize,
        at: Pos,
        exclude: Option<usize>,
    ) -> Option<usize> {
        let all = self.const_by_symbol.get(symbol)?;
        let visible: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&i| {
                if Some(i) == exclude {
                    return false;
                }
                let c = &self.consts[i];
                c.scope.is_none_or(|s| c.doc == doc && s.contains(at))
            })
            .collect();
        if visible.is_empty() {
            return None;
        }
        if visible.len() == 1 {
            return Some(visible[0]);
        }
        let scoped: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|&i| self.consts[i].scope.is_some())
            .collect();
        if !scoped.is_empty() {
            return scoped
                .into_iter()
                .min_by_key(|&i| (self.consts[i].scope.expect("checked").size(), i));
        }
        let here = &ctx.ix.documents[doc].path;
        let here_target = ctx.target_of_doc(doc);
        visible.into_iter().max_by_key(|&i| {
            let c = &self.consts[i];
            (
                c.doc == doc,
                here_target.is_some() && ctx.target_of_doc(c.doc) == here_target,
                shared_dirs(&ctx.ix.documents[c.doc].path, here),
                std::cmp::Reverse(i),
            )
        })
    }

    /// Resolves a reference to a serde type, either directly (`…Type#`) or via one of its fields
    /// or enum variants (`…Type#field.`, `…Enum#Variant.`).
    fn resolve_serde_type(&self, ctx: &Ctx, symbol: &str, doc: usize) -> Option<usize> {
        let candidates = self.serde_by_symbol.get(symbol).or_else(|| {
            let kind = ctx.ix.kind(symbol);
            let field_or_variant = matches!(kind, Kind::Field | Kind::Variant)
                || (!kind.is_function()
                    && !kind.is_const_or_static()
                    && symbol.ends_with('.')
                    && !symbol.ends_with(")."));
            if !field_or_variant {
                return None;
            }
            let hash = symbol.rfind('#')?;
            self.serde_by_symbol.get(&symbol[..=hash])
        })?;
        if candidates.len() == 1 {
            return Some(candidates[0]);
        }
        let here = &ctx.ix.documents[doc].path;
        let here_target = ctx.target_of_doc(doc);
        candidates.iter().copied().max_by_key(|&i| {
            let t = &self.serde_types[i];
            (
                t.doc == doc,
                here_target.is_some() && ctx.target_of_doc(t.doc) == here_target,
                shared_dirs(&ctx.ix.documents[t.doc].path, here),
                std::cmp::Reverse(i),
            )
        })
    }

    /// Collects sorted, deduplicated non-graph dependencies for a single test.
    ///
    /// - `helper_defs`: every `Role::TestOnly` def reachable from the test.
    /// - `seen_defs`: the test itself plus `helper_defs` (scanned for consts and serde types).
    /// - `entry_defs`: direct `Role::Graph` entry defs of the test (scanned for consts/statics
    ///   so tests calling a product function that reads a constant also track that constant).
    pub(crate) fn deps_for_test(
        &self,
        ctx: &Ctx,
        defs: &[Def],
        helper_defs: &[usize],
        seen_defs: &HashSet<usize>,
        entry_defs: &[usize],
    ) -> Vec<TestDep> {
        let mut out: Vec<TestDep> = Vec::new();
        // Test-only helpers
        for &h in helper_defs {
            if let Some((id, hash)) = self.helpers.get(&h) {
                out.push(TestDep {
                    id: id.clone(),
                    kind: TestDepKind::Helper,
                    hash: hash.clone(),
                });
            }
        }

        let mut pending = PendingDeps::default();
        for &f in seen_defs {
            let Some((consts, types)) = self.helper_refs.get(&f) else {
                self.scan_refs(ctx, &defs[f], f, true, &mut pending);
                continue;
            };
            for &ci in consts {
                pending.add_const(self, ci);
            }
            for &ti in types {
                pending.add_type(ti);
            }
        }
        for &f in entry_defs {
            self.scan_refs(ctx, &defs[f], f, false, &mut pending);
        }
        self.expand_deps(pending, &mut out);
        out.sort_by(|a, b| a.id.cmp(&b.id).then(a.kind.cmp(&b.kind)));
        out.dedup_by(|a, b| a.id == b.id && a.kind == b.kind);
        out
    }

    // Graph entries only contribute constants. Tests and helpers also contribute serde types.
    fn scan_refs(
        &self,
        ctx: &Ctx,
        def: &Def,
        f: usize,
        include_types: bool,
        pending: &mut PendingDeps,
    ) {
        let doc = def.doc;
        let range = def.range;
        let refs = &ctx.ix.documents[doc].refs;
        let start = refs.partition_point(|r| r.at < range.start);
        for r in refs[start..].iter().take_while(|r| range.contains(r.at)) {
            if ctx.in_local_const_init(doc, r.at, f) {
                continue;
            }
            if let Some(ci) = self.resolve_const(ctx, &r.symbol, doc, r.at, None) {
                pending.add_const(self, ci);
            } else if include_types && let Some(ti) = self.resolve_serde_type(ctx, &r.symbol, doc) {
                pending.add_type(ti);
            }
        }
    }

    fn expand_deps(&self, mut pending: PendingDeps, out: &mut Vec<TestDep>) {
        // Transitive closure over const -> const/type and type -> type/const
        while !pending.const_queue.is_empty() || !pending.type_queue.is_empty() {
            while let Some(ci) = pending.const_queue.pop_front() {
                let c = &self.consts[ci];
                out.push(TestDep {
                    id: c.id.clone(),
                    kind: TestDepKind::Const,
                    hash: c.hash.clone(),
                });
                for &next_c in &self.const_to_const[ci] {
                    pending.add_const(self, next_c);
                }
                for &next_t in &self.const_to_type[ci] {
                    pending.add_type(next_t);
                }
            }
            while let Some(ti) = pending.type_queue.pop_front() {
                let t = &self.serde_types[ti];
                out.push(TestDep {
                    id: t.id.clone(),
                    kind: TestDepKind::Type,
                    hash: t.hash.clone(),
                });
                for &next_t in &self.type_to_type[ti] {
                    pending.add_type(next_t);
                }
                for &next_c in &self.type_to_const[ti] {
                    pending.add_const(self, next_c);
                }
            }
        }
    }
}

/// Resolves a literal from the including file, retaining only repository-relative paths.
fn included_path(source_file: &str, literal: &str) -> Option<String> {
    use std::path::{Component, Path};

    let parent = Path::new(source_file).parent()?;
    let mut parts = Vec::new();
    for part in parent.components().chain(Path::new(literal).components()) {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.push(name.to_str()?),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// A resolved symbol distinguishes built-ins from user macros. If an external index
/// omits the symbol, retain calls in expression syntax and known expression macros.
/// Other macro tokens need positive resolution (e.g. stringify! never reads them).
pub(super) fn test_input_files(
    ctx: &Ctx,
    functions: impl IntoIterator<Item = usize>,
    unresolved: &mut Vec<String>,
) -> Vec<String> {
    let mut files = Vec::new();
    for index in functions {
        let def = &ctx.defs[index];
        let source_file = &ctx.ix.documents[def.doc].path;
        let Some(syntax) = &ctx.syntax[def.doc] else {
            unresolved.push(format!("{source_file}: test source uncollected"));
            continue;
        };
        let start = syntax
            .include_inputs
            .partition_point(|input| input.at < def.range.start);
        for input in syntax.include_inputs[start..]
            .iter()
            .take_while(|input| def.range.contains(input.at))
        {
            if input.at <= def.at || ctx.enclosing(def.doc, input.at) != Some(index) {
                continue;
            }
            let builtin = match ctx.symbol_at(def.doc, input.at) {
                Some(symbol) => {
                    let suffix = symbol
                        .rsplit_once(" macros/builtin/")
                        .map(|(_, suffix)| suffix);
                    symbol.starts_with("rust-analyzer cargo core ")
                        && suffix.and_then(|s| s.strip_suffix('!')) == Some(input.name)
                }
                None => input.direct,
            };
            if builtin {
                if let Some(path) = input
                    .path
                    .as_deref()
                    .and_then(|p| included_path(source_file, p))
                {
                    files.push(path);
                } else {
                    unresolved.push(format!(
                        "{source_file}:{}: {}! path",
                        input.at.line + 1,
                        input.name
                    ));
                }
            }
        }
    }
    files.sort_unstable();
    files.dedup();
    files
}
