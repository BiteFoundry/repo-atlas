//! Inferred calls from serde format calls to the concrete payload's derived callbacks.
//! The original top-level deserialization defaults also support explicit types in macros.
use crate::index::{Kind, Pos};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{BindPat, SerdeContainerDefault, Shape, TyRaw, TypeItem, TypeItemKind};
use crate::{Ctx, Def, EdgeKind, Role, Site, TypeKey, desc_prefix_key, trait_name};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
enum DeCallKind {
    /// Free deserialization function (`serde_json::from_str`, `from_reader`, …) with the 0-based
    /// turbofish type-argument index holding the target deserialized type `T`.
    Free { turbo_idx: usize },
    /// `Deserialize::deserialize` (`T::deserialize(d)` / `<T as Deserialize>::deserialize(d)`).
    TraitMethod,
}

fn classify_de_call(raw: &str, members: &HashSet<&str>) -> Option<(DeCallKind, String)> {
    let sym = Symbol::parse(raw)?;
    if members.contains(sym.package.as_str()) {
        return None;
    }
    let method = sym.method()?;
    match (sym.package.as_str(), method) {
        ("serde_json", "from_str" | "from_slice" | "from_value") => {
            Some((DeCallKind::Free { turbo_idx: 0 }, method.to_string()))
        }
        ("serde_json", "from_reader") => {
            Some((DeCallKind::Free { turbo_idx: 1 }, method.to_string()))
        }
        (
            "toml" | "serde_yaml" | "serde_yaml_ng" | "ron" | "json5" | "serde_urlencoded"
            | "serde_qs" | "serde_cbor" | "rmp_serde" | "postcard" | "bincode" | "ciborium",
            "from_str" | "from_slice" | "from_value" | "from_bytes",
        ) => Some((DeCallKind::Free { turbo_idx: 0 }, method.to_string())),
        (
            "toml" | "serde_yaml" | "serde_yaml_ng" | "ron" | "json5" | "serde_urlencoded"
            | "serde_qs" | "serde_cbor" | "rmp_serde" | "postcard" | "bincode" | "ciborium",
            "from_reader",
        ) => Some((DeCallKind::Free { turbo_idx: 1 }, method.to_string())),
        ("serde" | "serde_core", "deserialize") => {
            Some((DeCallKind::TraitMethod, method.to_string()))
        }
        _ => None,
    }
}

/// Index of the value argument (also the index of its explicit type argument).
fn classify_ser_call(raw: &str, members: &HashSet<&str>) -> Option<usize> {
    let sym = Symbol::parse(raw)?;
    if members.contains(sym.package.as_str()) {
        return None;
    }
    match (sym.package.as_str(), sym.method()?) {
        (
            "serde_json",
            "to_string" | "to_string_pretty" | "to_value" | "to_vec" | "to_vec_pretty",
        )
        | ("toml", "to_string" | "to_string_pretty") => Some(0),
        ("serde_json", "to_writer" | "to_writer_pretty") => Some(1),
        _ => None,
    }
}

struct DefaultTarget {
    /// `(def_idx, via_label, is_bare_default)` entries invoked when deserializing this type.
    entries: Vec<(usize, String, bool)>,
}

/// Maps each concrete workspace type SCIP symbol to its manual `impl Default` graph `Def` indexes.
pub(crate) fn manual_default_impls<'a>(
    ctx: &Ctx<'a>,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
) -> HashMap<&'a str, Vec<usize>> {
    let mut type_syms: Vec<&'a str> = Vec::new();
    let mut by_type_key: HashMap<TypeKey, Vec<usize>> = HashMap::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for def in &d.defs {
            if ctx.ix.kind(&def.symbol) != Kind::Type {
                continue;
            }
            let Some(sym) = Symbol::parse(&def.symbol) else {
                continue;
            };
            if !members.contains(sym.package.as_str()) {
                continue;
            }
            let Some((Desc::Type(ty_name), prefix)) = sym.descriptors.split_last() else {
                continue;
            };
            let key = (sym.package, desc_prefix_key(prefix), ty_name.clone());
            let idx = type_syms.len();
            type_syms.push(&def.symbol);
            by_type_key.entry(key).or_default().push(idx);
        }
    }

    let mut manual_defaults: HashMap<&'a str, Vec<usize>> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role != Role::Graph {
            continue;
        }
        let (Some((ty_written, Some(tr_written))), Some("default")) =
            (d.sym.impl_of(), d.sym.method())
        else {
            continue;
        };
        if trait_name(tr_written) != "Default" {
            continue;
        }
        let im = ctx.syntax[d.doc].as_ref().and_then(|s| {
            s.impls
                .iter()
                .filter(|im| im.range.contains(d.at))
                .max_by_key(|im| im.range.start)
        });
        if let Some(im) = im
            && let Some((_, tr_at)) = &im.trait_
            && let Some(tr_sym) = ctx.symbol_at(d.doc, *tr_at)
            && Symbol::parse(tr_sym).is_some_and(|s| members.contains(s.package.as_str()))
        {
            continue;
        }
        let fallback = || -> Option<&'a str> {
            let impl_pos = d
                .sym
                .descriptors
                .iter()
                .position(|x| *x == Desc::Type("impl".into()))?;
            let ty_short = crate::symbol::short_type(ty_written);
            let ty_name = ty_short.rsplit("::").next().unwrap_or(ty_short);
            let key = (
                d.sym.package.clone(),
                desc_prefix_key(&d.sym.descriptors[..impl_pos]),
                ty_name.to_string(),
            );
            let cands = by_type_key.get(&key)?;
            (cands.len() == 1).then(|| type_syms[cands[0]])
        };
        let self_sym: Option<&'a str> = match im.map(|im| &im.self_ty) {
            Some(TyRaw::Path {
                at, qself: false, ..
            }) => ctx.symbol_at(d.doc, *at).or_else(fallback),
            Some(_) => None,
            None => fallback(),
        };
        if let Some(self_sym) = self_sym
            && Symbol::parse(self_sym).is_some_and(|s| members.contains(s.package.as_str()))
        {
            let list = manual_defaults.entry(self_sym).or_default();
            if !list.contains(&i) {
                list.push(i);
            }
        }
    }
    manual_defaults
}

/// Resolves the last path segment position of the `turbo_idx`-th type argument in `::<...>` right
/// after `call_at` on the same source line (for calls inside macros such as `assert_eq!`).
fn macro_turbofish_ty_pos(
    text: &str,
    call_at: Pos,
    method_len: usize,
    turbo_idx: usize,
) -> Option<Pos> {
    let line = text.lines().nth(call_at.line as usize)?;
    let start = (call_at.col as usize).checked_add(method_len)?;
    let rest = line.get(start..)?;
    let trimmed = rest.trim_start();
    let trim_off = rest.len() - trimmed.len();
    let after_turbo = trimmed.strip_prefix("::<")?;
    let base_col = start + trim_off + 3;

    // Split top-level comma-separated arguments inside `<...>`.
    let mut depth = 1usize;
    let mut arg_start = 0usize;
    let mut arg_ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, ch) in after_turbo.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    arg_ranges.push((arg_start, idx));
                    break;
                }
            }
            ',' if depth == 1 => {
                arg_ranges.push((arg_start, idx));
                arg_start = idx + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }

    // Filter out lifetime arguments (`'a`, `'_`).
    let type_args: Vec<(usize, &str)> = arg_ranges
        .into_iter()
        .filter_map(|(s, e)| {
            let slice = after_turbo.get(s..e)?;
            let t = slice.trim();
            if t.is_empty() || t.starts_with('\'') {
                return None;
            }
            let lead = slice.len() - slice.trim_start().len();
            Some((s + lead, t))
        })
        .collect();

    let (arg_off, arg_text) = *type_args.get(turbo_idx)?;
    // Ignore inferred `_` or complex non-path types.
    if arg_text == "_" {
        return None;
    }
    // Strip trailing generic args `<...>` on the type itself, then take the last `::` segment.
    let head = arg_text.split('<').next()?.trim_end();
    let seg_rel = head.rfind("::").map_or(0, |i| i + 2);
    let ident = head[seg_rel..].trim();
    if ident.is_empty() || !ident.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let ident_lead = head[seg_rel..].len() - head[seg_rel..].trim_start().len();
    let col = base_col + arg_off + seg_rel + ident_lead;
    Some(Pos {
        line: call_at.line,
        col: col as u32,
    })
}

fn is_type_param_in_scope(syn: &crate::syntax::Syntax, at: Pos, name: &str) -> bool {
    syn.generics
        .iter()
        .any(|g| g.range.contains(at) && g.params.iter().any(|(p, _)| p == name))
}

fn resolve_target_type_sym<'a>(
    ctx: &Ctx<'a>,
    doc: usize,
    syn: &crate::syntax::Syntax,
    call_at: Pos,
    ty: &TyRaw,
) -> Option<&'a str> {
    let TyRaw::Path {
        first,
        name,
        segs,
        at,
        qself: false,
        ..
    } = ty
    else {
        return None;
    };
    if *segs == 1 && name == "Self" {
        let im = syn
            .impls
            .iter()
            .filter(|im| im.range.contains(call_at))
            .max_by_key(|im| im.range.start)?;
        return match &im.self_ty {
            TyRaw::Path {
                at: self_at,
                qself: false,
                ..
            } => ctx.symbol_at(doc, *self_at),
            _ => None,
        };
    }
    if *segs >= 2 && first == "Self" {
        return None;
    }
    if is_type_param_in_scope(syn, *at, first) {
        return None;
    }
    ctx.symbol_at(doc, *at)
}

struct Payloads<'c, 'a> {
    ctx: &'c Ctx<'a>,
    members: &'c HashSet<&'c str>,
    types: HashMap<&'a str, (usize, &'c TypeItem)>,
    fields: HashMap<&'a str, (usize, &'c TyRaw)>,
}

impl<'a> Payloads<'_, 'a> {
    fn written(&self, doc: usize, ty: &TyRaw, out: &mut Vec<&'a str>) {
        match ty {
            TyRaw::Path { at, args, .. } => {
                let Some(syn) = self.ctx.syntax[doc].as_ref() else {
                    return;
                };
                let Some(sym) = resolve_target_type_sym(self.ctx, doc, syn, *at, ty) else {
                    return;
                };
                if let Some(arity) = crate::derive_call::serde_wrapper_arity(sym, self.members) {
                    for arg in args.iter().take(arity) {
                        self.written(doc, arg, out);
                    }
                } else if self.types.contains_key(sym) {
                    out.push(sym);
                }
            }
            TyRaw::Ref(inner) | TyRaw::Slice(inner) | TyRaw::Array(inner, _) => {
                self.written(doc, inner, out);
            }
            TyRaw::Tuple(elems) => {
                for elem in elems {
                    self.written(doc, elem, out);
                }
            }
            _ => {}
        }
    }

    fn expression(
        &self,
        from: usize,
        shape: &Shape,
        seen: &mut HashSet<Pos>,
        out: &mut Vec<&'a str>,
    ) {
        let def = &self.ctx.defs[from];
        let doc = def.doc;
        let Some(syn) = self.ctx.syntax[doc].as_ref() else {
            return;
        };
        let named = |pos| {
            let sym = self.ctx.symbol_at(doc, pos)?;
            if self.ctx.ix.kind(sym) == Kind::Variant {
                return sym
                    .strip_suffix('#')?
                    .rsplit_once('#')
                    .map(|(parent, _)| &sym[..parent.len() + 1]);
            }
            Some(sym)
        };
        match shape {
            Shape::Ref(inner) | Shape::Deref(inner) => self.expression(from, inner, seen, out),
            Shape::Tuple(values) => {
                for value in values {
                    self.expression(from, value, seen, out);
                }
            }
            Shape::Cast(_, ty) => self.written(doc, ty, out),
            Shape::Named(pos) => out.extend(named(*pos).filter(|s| self.types.contains_key(s))),
            Shape::Field(_, pos) => {
                if let Some((field_doc, ty)) = self
                    .ctx
                    .symbol_at(doc, *pos)
                    .and_then(|sym| self.fields.get(sym))
                {
                    self.written(*field_doc, ty, out);
                }
            }
            Shape::CallPath(pos, _) | Shape::MethodCall(_, _, pos) => {
                if let Some(callee) = self
                    .ctx
                    .symbol_at(doc, *pos)
                    .and_then(|sym| self.ctx.resolve(sym, doc, *pos))
                {
                    let callee = &self.ctx.defs[callee];
                    if let Some(ty) = self.ctx.syntax[callee.doc]
                        .as_ref()
                        .and_then(|s| s.fn_sigs.iter().find(|s| s.at == callee.at))
                        .and_then(|s| s.output.as_ref())
                    {
                        self.written(callee.doc, ty, out);
                    }
                } else {
                    out.extend(named(*pos).filter(|s| self.types.contains_key(s)));
                }
            }
            Shape::Local(pos) => {
                let d = &self.ctx.ix.documents[doc];
                let i = d.local_occ.partition_point(|(p, _, _)| p < pos);
                let Some((_, local, _)) = d.local_occ.get(i).filter(|(p, _, _)| p == pos) else {
                    out.extend(named(*pos).filter(|s| self.types.contains_key(s)));
                    return;
                };
                let Some((binding, _, _)) = d
                    .local_occ
                    .iter()
                    .find(|(_, s, is_def)| s == local && *is_def)
                else {
                    return;
                };
                if !seen.insert(*binding) {
                    return;
                }
                if let Some(ty) = syn
                    .fn_sigs
                    .iter()
                    .find(|s| s.at == def.at)
                    .and_then(|s| s.inputs.iter().find(|i| i.at == Some(*binding)))
                    .map(|i| &i.ty)
                    .or_else(|| {
                        syn.local_lets
                            .iter()
                            .find(|l| l.at == *binding)?
                            .ty
                            .as_ref()
                    })
                {
                    self.written(doc, ty, out);
                } else if let Some(local) = syn
                    .locals
                    .iter()
                    .find(|l| matches!(l.pat, BindPat::Single(p) if p == *binding))
                {
                    self.expression(from, &local.init, seen, out);
                }
            }
            Shape::Closure(_) | Shape::Other => {}
        }
    }

    fn follow_fields(&self, roots: &mut Vec<&'a str>, dir: usize) {
        let mut seen = HashSet::new();
        let mut next = 0;
        while let Some(&sym) = roots.get(next) {
            next += 1;
            if !seen.insert(sym) {
                continue;
            }
            let Some(&(doc, item)) = self.types.get(sym) else {
                continue;
            };
            if let Some(ty) = &item.alias_target {
                self.written(doc, ty, roots);
            }
            for &field in &item.serde.fields[dir] {
                self.written(doc, &item.fields[field], roots);
            }
        }
        seen.clear();
        roots.retain(|s| seen.insert(*s));
    }
}

fn payload_types<'t>(
    kind: &DeCallKind,
    call: &'t crate::syntax::Call,
    expected_ty: Option<&'t TyRaw>,
) -> Option<&'t TyRaw> {
    match kind {
        DeCallKind::Free { turbo_idx } => call.turbofish.get(*turbo_idx).filter(|ty| {
            !matches!(ty, TyRaw::Path { name, .. } if name == "_") && **ty != TyRaw::Other
        }),
        DeCallKind::TraitMethod => call.qual.as_ref().and_then(|q| q.qself.as_ref()),
    }
    .or(expected_ty)
}

/// Emits inferred calls to callbacks reached by a concrete serialization or deserialization.
pub(crate) fn edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
) -> Vec<(usize, Site)> {
    let manual_defaults = manual_default_impls(ctx, defs, members, skip_doc);
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role == Role::Graph
            && let Some(m) = d.sym.method()
        {
            by_name.entry(m).or_default().push(i);
        }
    }

    // 1. Index payload types, field declarations and derived callbacks.
    let mut default_targets: HashMap<&str, DefaultTarget> = HashMap::new();
    type Callbacks = [Vec<(usize, String)>; 2];
    let mut serde_targets: HashMap<&str, Callbacks> = HashMap::new();
    let mut payloads = Payloads {
        ctx,
        members,
        types: HashMap::new(),
        fields: HashMap::new(),
    };
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
        for def in &d.defs {
            match ctx.ix.kind(&def.symbol) {
                Kind::Field => {
                    let i = syn.field_types.partition_point(|(at, _)| *at < def.at);
                    if let Some((_, ty)) = syn.field_types.get(i).filter(|(at, _)| *at == def.at) {
                        payloads.fields.insert(&def.symbol, (di, ty));
                    }
                    continue;
                }
                Kind::Type => {}
                _ => continue,
            }
            let Some(sym) = Symbol::parse(&def.symbol) else {
                continue;
            };
            if !members.contains(sym.package.as_str()) {
                continue;
            }
            let Some(ti) = syn.type_items.iter().find(|t| t.at == def.at) else {
                continue;
            };
            payloads.types.insert(&def.symbol, (di, ti));
            let ty_name = sym
                .descriptors
                .last()
                .and_then(|d| match d {
                    Desc::Type(n) => Some(n.as_str()),
                    _ => None,
                })
                .unwrap_or("");
            let callbacks = ti.serde.callbacks.each_ref().map(|callbacks| {
                callbacks
                    .iter()
                    .filter_map(|&idx| {
                        let callback = &syn.serde_fns[idx];
                        if matches!(callback.path.split("::").next()?, "std" | "core" | "alloc") {
                            return None;
                        }
                        let target =
                            crate::resolve_serde_fn(ctx.ix, defs, &by_name, di, &callback.path)?;
                        let path = if callback.key == "with" {
                            callback.path.rsplit_once("::")?.0
                        } else {
                            &callback.path
                        };
                        Some((
                            target,
                            format!("serde({} = \"{path}\") {ty_name}", callback.key),
                        ))
                    })
                    .collect::<Vec<_>>()
            });
            if callbacks.iter().any(|c| !c.is_empty()) {
                serde_targets.insert(&def.symbol, callbacks);
            }
            let mut entries = Vec::new();
            let mut push_entry = |idx: usize, via: String, bare: bool| {
                if !entries.iter().any(|(existing, _, _)| *existing == idx) {
                    entries.push((idx, via, bare));
                }
            };
            if ti.kind == TypeItemKind::Struct
                && let Some(sd) = &ti.serde_default
            {
                match sd {
                    SerdeContainerDefault::Trait => {
                        if let Some(list) = manual_defaults.get(&*def.symbol) {
                            let via = format!("serde(default) {ty_name}");
                            for &idx in list {
                                push_entry(idx, via.clone(), true);
                            }
                        }
                    }
                    SerdeContainerDefault::Fn(path) => {
                        if let Some(fn_idx) =
                            crate::resolve_serde_fn(ctx.ix, defs, &by_name, di, path)
                        {
                            push_entry(
                                fn_idx,
                                format!("serde(default = \"{path}\") {ty_name}"),
                                false,
                            );
                        }
                    }
                }
            }
            for path in &ti.serde_field_defaults {
                if let Some(fn_idx) = crate::resolve_serde_fn(ctx.ix, defs, &by_name, di, path) {
                    push_entry(
                        fn_idx,
                        format!("serde(field default = \"{path}\") {ty_name}"),
                        false,
                    );
                }
            }
            if !entries.is_empty() {
                default_targets.insert(&def.symbol, DefaultTarget { entries });
            }
        }
    }
    if default_targets.is_empty() && serde_targets.is_empty() {
        return Vec::new();
    }

    // 2. Match serde call sites with a concrete payload type.
    let linkable = ctx.ws.linkable();
    let mut out = Vec::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
        for r in &d.refs {
            if !r.symbol.ends_with(").") || skip.contains(&(di, r.at)) {
                continue;
            }
            let ser = classify_ser_call(&r.symbol, members);
            let de = classify_de_call(&r.symbol, members);
            if ser.is_none() && de.is_none() {
                continue;
            }
            let Some(from) = ctx.enclosing(di, r.at) else {
                continue;
            };
            if ctx.in_local_const_init(di, r.at, from) {
                continue;
            }
            let call_idx = syn.calls.partition_point(|c| c.at < r.at);
            let call = syn.calls.get(call_idx).filter(|c| c.at == r.at);
            let expected_idx = syn.call_expected_types.partition_point(|(p, _)| *p < r.at);
            let expected_ty = syn
                .call_expected_types
                .get(expected_idx)
                .filter(|(p, _)| *p == r.at)
                .map(|(_, ty)| ty);

            let target_sym = de
                .as_ref()
                .and_then(|(kind, method_name)| match (kind, call) {
                    (DeCallKind::Free { turbo_idx }, Some(call)) => call
                        .turbofish
                        .get(*turbo_idx)
                        .and_then(|ty| resolve_target_type_sym(ctx, di, syn, r.at, ty))
                        .or_else(|| {
                            expected_ty
                                .and_then(|ty| resolve_target_type_sym(ctx, di, syn, r.at, ty))
                        }),
                    (DeCallKind::Free { turbo_idx }, None) => ctx
                        .text(di)
                        .and_then(|text| {
                            macro_turbofish_ty_pos(text, r.at, method_name.len(), *turbo_idx)
                        })
                        .and_then(|ty_at| ctx.symbol_at(di, ty_at)),
                    (DeCallKind::TraitMethod, Some(call)) => {
                        let from_qual = call.qual.as_ref().and_then(|q| {
                            if let Some(qs) = &q.qself {
                                resolve_target_type_sym(ctx, di, syn, r.at, qs)
                            } else if q.name != "Deserialize" {
                                ctx.symbol_at(di, q.at)
                            } else {
                                None
                            }
                        });
                        from_qual.or_else(|| {
                            expected_ty
                                .and_then(|ty| resolve_target_type_sym(ctx, di, syn, r.at, ty))
                        })
                    }
                    (DeCallKind::TraitMethod, None) => None,
                });

            let dir = usize::from(ser.is_some());
            let mut roots: Vec<_> = target_sym.into_iter().collect();
            if let Some(call) = call {
                if let Some(arg_idx) = ser {
                    if let Some(ty) = call.turbofish.get(arg_idx) {
                        payloads.written(di, ty, &mut roots);
                    }
                    if roots.is_empty()
                        && let Some(shape) = call.shapes.get(arg_idx)
                    {
                        payloads.expression(from, shape, &mut HashSet::new(), &mut roots);
                    }
                } else if let Some((kind, _)) = &de
                    && let Some(ty) = payload_types(kind, call, expected_ty)
                {
                    payloads.written(di, ty, &mut roots);
                }
            }
            payloads.follow_fields(&mut roots, dir);
            let entries = roots.into_iter().flat_map(|sym| {
                let defaults = default_targets
                    .get(sym)
                    .into_iter()
                    .flat_map(|target| &target.entries)
                    .filter(move |(_, _, bare)| dir == 0 && (!bare || target_sym == Some(sym)))
                    .map(|(to, via, _)| (to, via));
                let callbacks = serde_targets
                    .get(sym)
                    .into_iter()
                    .flat_map(|targets| &targets[dir])
                    .map(|(to, via)| (to, via));
                defaults.chain(callbacks)
            });
            let mut entries = entries.peekable();
            if entries.peek().is_none() {
                continue;
            }
            let cond = ctx.cond_at(di, r.at, from);
            let mut targets = HashSet::new();
            for (to, via) in entries {
                let to = *to;
                if to == from || !targets.insert(to) {
                    continue;
                }
                let together = defs[from].role != Role::Graph
                    || linkable.as_ref().is_none_or(|l| {
                        l.get(defs[from].sym.package.as_str())
                            .is_some_and(|s| s.contains(defs[to].sym.package.as_str()))
                    });
                if together {
                    out.push((
                        from,
                        Site {
                            to,
                            kind: EdgeKind::Call,
                            cond: cond.clone(),
                            via: Some(via.clone()),
                            inferred: true,
                        },
                    ));
                }
            }
        }
    }
    out
}
