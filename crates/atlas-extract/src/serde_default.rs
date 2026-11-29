//! Inferred calls from serde deserialization sites to container-level `#[serde(default)]` /
//! `#[serde(default = "path")]` and field-level `#[serde(default = "path")]` named callbacks.
//!
//! When a `#[derive(Deserialize)]` struct carries container-level `#[serde(default)]`, the derived
//! `Deserialize` impl calls `<T as Default>::default()` whenever input fields are missing. When a
//! container carries `#[serde(default = "path")]` or a field of a `#[derive(Deserialize)]` struct
//! or enum carries `#[serde(default = "path")]`, serde calls `path()` when omitted from the input.
//!
//! At a serde deserialization call site (`serde_json::from_str`, `from_slice`, `from_reader`,
//! `from_value`, and equivalents in other serde format crates) whose target type `T` is confirmed
//! by an explicit type argument (`::<T>`) or explicit type annotation (`let x: T = …`,
//! `let x: Result<T, _> = …`, function return type), this emits an inferred `call` edge to the
//! resolved default implementation(s) of `T`:
//!
//! - structs with only bare field-level `#[serde(default)]` (no named callback) produce no edge to
//!   the struct's `Default::default`
//! - structs with container-level `#[serde(default = "path")]` link to `path`, not `Default::default`
//! - structs/enums with field-level `#[serde(default = "path")]` link to `path` (distinguished in
//!   `via` as `serde(field default = "path") Type`, conservative when input presence is dynamic)
//! - call sites whose target type is generic, inferred without annotation, or unresolved produce no
//!   edge
use crate::index::{Kind, Pos};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{SerdeContainerDefault, TyRaw, TypeItemKind};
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

struct DefaultTarget {
    /// `(def_idx, via_label)` pairs invoked when deserializing this type.
    entries: Vec<(usize, String)>,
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

/// Emits inferred `call` sites from serde deserialization call sites to the default function
/// invoked by container-level `#[serde(default)]` / `#[serde(default = "path")]`.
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

    // 1. Collect workspace structs/enums that declare container-level `#[serde(default)]` /
    //    `#[serde(default = "path")]` or field-level `#[serde(default = "path")]` callbacks.
    let mut default_targets: HashMap<&str, DefaultTarget> = HashMap::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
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
            let Some(ti) = syn.type_items.iter().find(|t| {
                t.at == def.at && matches!(t.kind, TypeItemKind::Struct | TypeItemKind::Enum)
            }) else {
                continue;
            };
            if ti.serde_default.is_none() && ti.serde_field_defaults.is_empty() {
                continue;
            }
            let ty_name = sym
                .descriptors
                .last()
                .and_then(|d| match d {
                    Desc::Type(n) => Some(n.as_str()),
                    _ => None,
                })
                .unwrap_or("");
            let mut entries: Vec<(usize, String)> = Vec::new();
            let mut push_entry = |idx: usize, via: String| {
                if !entries.iter().any(|(existing, _)| *existing == idx) {
                    entries.push((idx, via));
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
                                push_entry(idx, via.clone());
                            }
                        }
                    }
                    SerdeContainerDefault::Fn(path) => {
                        if let Some(fn_idx) =
                            crate::resolve_serde_fn(ctx.ix, defs, &by_name, di, path)
                        {
                            push_entry(fn_idx, format!("serde(default = \"{path}\") {ty_name}"));
                        }
                    }
                }
            }
            for path in &ti.serde_field_defaults {
                if let Some(fn_idx) = crate::resolve_serde_fn(ctx.ix, defs, &by_name, di, path) {
                    push_entry(
                        fn_idx,
                        format!("serde(field default = \"{path}\") {ty_name}"),
                    );
                }
            }
            if !entries.is_empty() {
                default_targets.insert(&def.symbol, DefaultTarget { entries });
            }
        }
    }
    if default_targets.is_empty() {
        return Vec::new();
    }

    // 2. Match serde deserialization call sites whose target type is explicitly known.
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
            let Some((kind, method_name)) = classify_de_call(&r.symbol, members) else {
                continue;
            };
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

            let target_sym: Option<&str> = match (&kind, call) {
                (DeCallKind::Free { turbo_idx }, Some(call)) => call
                    .turbofish
                    .get(*turbo_idx)
                    .and_then(|ty| resolve_target_type_sym(ctx, di, syn, r.at, ty))
                    .or_else(|| {
                        expected_ty.and_then(|ty| resolve_target_type_sym(ctx, di, syn, r.at, ty))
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
                        expected_ty.and_then(|ty| resolve_target_type_sym(ctx, di, syn, r.at, ty))
                    })
                }
                (DeCallKind::TraitMethod, None) => None,
            };

            let Some(target_sym) = target_sym else {
                continue;
            };
            let Some(target) = default_targets.get(target_sym) else {
                continue;
            };
            let cond = ctx.cond_at(di, r.at, from);
            for (to, via) in &target.entries {
                let to = *to;
                if to == from {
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
