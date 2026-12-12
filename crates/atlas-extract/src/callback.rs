//! Calls into a library that come back into the workspace (BUILD-GUIDE 2.1).
//!
//! A library's trait can call the methods a workspace type implements for it: `syn`'s
//! `Visit::visit_file` walks the tree and calls the visitor's `visit_*` methods, `Iterator::map`
//! calls `next`, `serde`'s `deserialize_any` calls the `Visitor`. rust-analyzer resolves such a
//! call to the library's default method or to a free function of the trait's module
//! (`syn::visit::visit_expr_call(self, e)`), so the reference leaves the workspace and no edge
//! comes back.
//!
//! Here a call to a method of a trait from outside the workspace, or to a free function in the
//! module that declares that trait (including crate-root symbols), whose receiver (or first
//! argument) is a value of a workspace type implementing the trait, reaches every method of that
//! implementation: an inferred `dyn` edge to each. Which of them the library calls, and in what
//! order, is not in the index.
//!
//! Global logger registration (`log::set_boxed_logger` / `log::set_logger` /
//! `log::set_logger_racy`) is handled separately in [`logger_edges`]: registration alone does not
//! emit logging calls; instead, `log` emission sites (`log::info!`, `log::error!`, …) in the same
//! product program connect with an inferred `dyn` edge to the registered logger's `Log::log`
//! method (never `flush`).
//!
//! - the value's type comes from what rust-analyzer writes for the local or parameter
//!   (`let mut v: Walker<'_>`, `self: &mut Walker<'_>`), `self` from the enclosing `impl`, a
//!   struct literal (`V { .. }`), a unit struct or `static`/`const` item, or a wrapper/constructor
//!   call (`Box::new(logger)`, `MyLogger::new(..)`). A value whose type this cannot tell gets no
//!   edge, nor one whose type is a type parameter in scope. Types are told apart by their SCIP
//!   symbol: of the workspace types with the name, the one the caller's file names (in a `use`, a
//!   constructor, the `impl` header); none or several is no edge
//! - a path call (`Visit::visit_file(&mut v, ..)`) counts its first argument as the value only
//!   when the path is the trait itself and the implementation's method of that name takes `self`:
//!   `E::from(x)` and `From::from(x)` give no edge
//! - a call from inside the same implementation (the visitor's own `visit_*` going on down the
//!   tree) makes no edge: the methods are already reached from where the walk starts
use crate::cfg::{CfgContext, TargetCfg, Tri};
use crate::index::{Kind, LocalKind, Pos};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{Shape, TyRaw};
use crate::workspace::ResolvedFeatures;
use crate::{Ctx, Def, EdgeKind, LIB_KINDS, Role, Site};
use std::collections::{HashMap, HashSet};

mod logger;
pub(crate) use logger::logger_edges;

/// A type's last segment and where it is written, without references: `&mut Walker<'_>` → `Walker`.
fn ty_name(t: &TyRaw) -> Option<(&str, Pos)> {
    match t {
        TyRaw::Ref(inner) => ty_name(inner),
        TyRaw::Path {
            name,
            at,
            qself: false,
            ..
        } => Some((name, *at)),
        _ => None,
    }
}

/// Like [`ty_name`], also peeling smart-pointer wrappers (`Box<T>`, `Arc<T>`, `Rc<T>`, `Pin<T>`).
fn ty_name_peeled(t: &TyRaw) -> Option<(&str, Pos)> {
    match t {
        TyRaw::Ref(inner) => ty_name_peeled(inner),
        TyRaw::Path {
            name,
            args,
            qself: false,
            ..
        } if matches!(name.as_str(), "Box" | "Arc" | "Rc" | "Pin") && args.len() == 1 => {
            ty_name_peeled(&args[0])
        }
        TyRaw::Path {
            name,
            at,
            qself: false,
            ..
        } => Some((name, *at)),
        _ => None,
    }
}

/// The type a SCIP signature gives a local, parameter, or `static`/`const`
/// (`let mut v: V`, `self: &mut W<'_>`, `static LOGGER: MyLogger`).
fn sig_ty(sig: &str) -> Option<TyRaw> {
    let (_, rest) = sig.trim().split_once(": ")?;
    let ty = rest
        .split(" =")
        .next()
        .unwrap_or(rest)
        .trim()
        .trim_end_matches(';')
        .trim();
    crate::syntax::parse_type(ty)
}

/// The last segment of a symbol's type: `…/syntax/Walker#` → `Walker`.
fn symbol_type_name(sym: &str) -> Option<String> {
    let s = Symbol::parse(sym)?;
    s.descriptors.iter().rev().find_map(|d| match d {
        Desc::Type(t) => Some(t.clone()),
        _ => None,
    })
}

/// Byte offset where the SCIP descriptors start (right after the 4th space:
/// `scheme manager package version <descriptors>`).
fn desc_start(raw: &str) -> Option<usize> {
    let mut spaces = 0usize;
    for (i, b) in raw.bytes().enumerate() {
        if b == b' ' {
            spaces += 1;
            if spaces == 4 {
                return Some(i + 1);
            }
        }
    }
    None
}

/// The module prefix of a trait symbol (`…/visit/Visit#` → `…/visit/`, crate-root
/// `… log 0.4.35 Log#` → `… log 0.4.35 `).
fn trait_module_prefix(tsym: &str) -> Option<&str> {
    let start = desc_start(tsym)?;
    let desc = &tsym[start..tsym.len().saturating_sub(1)];
    match desc.rfind('/') {
        Some(rel) => Some(&tsym[..=start + rel]),
        None => Some(&tsym[..start]),
    }
}

/// Splits a referenced call symbol (`…().`) into either its owning type/trait (`…Trait#`) or its
/// module prefix (`…/visit/` or crate-root `… log 0.4.35 `).
fn call_owner_or_module(raw: &str) -> (Option<&str>, Option<&str>) {
    let Some(start) = desc_start(raw) else {
        return (None, None);
    };
    let desc = &raw[start..];
    if let Some(rel_hash) = desc.rfind('#') {
        let after = &desc[rel_hash + 1..];
        if after.find(['#', '/']).is_none() {
            return (Some(&raw[..=start + rel_hash]), None);
        }
        return (None, None);
    }
    match desc.rfind('/') {
        Some(rel_slash) => (None, Some(&raw[..=start + rel_slash])),
        None => (None, Some(&raw[..start])),
    }
}

// The registration and emission scans visit every reference. Only parse descriptors
// for symbols whose SCIP package field identifies the log crate.
fn log_symbol(raw: &str) -> Option<Symbol> {
    if raw.split(' ').nth(2) == Some("log") {
        Symbol::parse(raw)
    } else {
        None
    }
}

fn is_log_trait(raw: &str) -> bool {
    log_symbol(raw)
        .is_some_and(|s| matches!(s.descriptors.as_slice(), [Desc::Type(t)] if t == "Log"))
}

fn is_log_registration(raw: &str) -> bool {
    log_symbol(raw).is_some_and(|s| {
        matches!(
            s.descriptors.as_slice(),
            [Desc::Method(m, _)]
                if matches!(
                    m.as_str(),
                    "set_boxed_logger" | "set_logger" | "set_logger_racy"
                )
        )
    })
}

/// The name of the type a call's value has, when this can tell.
fn value_type(ctx: &Ctx, defs: &[Def], doc: usize, from: usize, shape: &Shape) -> Option<String> {
    match shape.without_try() {
        Shape::Ref(inner) => value_type(ctx, defs, doc, from, inner),
        Shape::Local(pos) => local_value_type(ctx, defs, doc, from, pos),
        Shape::Named(pos) => symbol_type_name(ctx.symbol_at(doc, *pos)?),
        Shape::CallPath(pos, arg) => {
            let raw = ctx.symbol_at(doc, *pos)?;
            let sym = Symbol::parse(raw)?;
            let (ty, None) = sym.impl_of()? else {
                return None;
            };
            let short = crate::symbol::short_type(ty)
                .rsplit("::")
                .next()
                .unwrap_or(ty);
            // Smart-pointer wrapper call (`Box::new(logger)`, `Box::leak(..)`, `Arc::new(..)`).
            if matches!(sym.package.as_str(), "alloc" | "std" | "core")
                && matches!(short, "Box" | "Arc" | "Rc" | "Pin")
                && matches!(sym.method(), Some("new" | "pin" | "leak"))
            {
                return value_type(ctx, defs, doc, from, arg.as_deref()?);
            }
            // Inherent constructor call (`MyLogger::new(..)`).
            let ret_matches = ctx
                .ix
                .symbols
                .get(raw)
                .and_then(|i| i.sig.as_deref())
                .and_then(|s| s.split_once("->"))
                .is_some_and(|(_, ret)| ret.contains("Self") || ret.contains(short));
            if ret_matches || matches!(sym.method(), Some("new" | "default" | "open")) {
                return Some(short.to_string());
            }
            None
        }
        _ => None,
    }
}

fn local_value_type(ctx: &Ctx, defs: &[Def], doc: usize, from: usize, pos: &Pos) -> Option<String> {
    let d = &ctx.ix.documents[doc];
    let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
    if let Some((_, sym, _)) = d.local_occ.get(i).filter(|(q, _, _)| q == pos)
        && let Some(info) = d.local_info.get(sym)
    {
        let written = info.sig.as_deref().and_then(sig_ty);
        if let Some((n, _)) = written.as_ref().and_then(ty_name_peeled)
            && n != "Self"
        {
            return Some(n.to_string());
        }
        if info.kind == LocalKind::SelfParam
            || info.sig.as_deref().is_some_and(|s| s.contains("Self"))
        {
            let (ty, _) = defs[from].sym.impl_of()?;
            return Some(
                crate::symbol::short_type(ty)
                    .rsplit("::")
                    .next()?
                    .to_string(),
            );
        }
        return None;
    }
    // A single-segment path that is not a local: a unit struct (`MyLogger`) or a
    // `static`/`const` item (`&LOGGER`).
    let raw = ctx.symbol_at(doc, *pos)?;
    let kind = ctx.ix.kind(raw);
    if kind == Kind::Type {
        return symbol_type_name(raw);
    }
    if let Some(sig) = ctx.ix.symbols.get(raw).and_then(|i| i.sig.as_deref())
        && let Some(written) = sig_ty(sig)
        && let Some((n, _)) = ty_name_peeled(&written)
        && n != "Self"
    {
        return Some(n.to_string());
    }
    None
}

/// Workspace implementations of external traits: `(trait_sym, self_ty_sym) -> methods`,
/// `(trait_sym, self_ty_name) -> self_ty_syms`, and `module_prefix -> trait_syms`.
struct ExternalImpls<'a> {
    impls: HashMap<(&'a str, &'a str), Vec<usize>>,
    named: HashMap<(&'a str, String), Vec<&'a str>>,
    modules: HashMap<&'a str, Vec<&'a str>>,
}

fn collect_external_impls<'a>(
    ctx: &'a Ctx<'a>,
    defs: &[Def],
    members: &HashSet<&str>,
) -> ExternalImpls<'a> {
    let mut impls: HashMap<(&'a str, &'a str), Vec<usize>> = HashMap::new();
    let mut named: HashMap<(&'a str, String), Vec<&'a str>> = HashMap::new();
    let mut modules: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    for (di, s) in ctx.syntax.iter().enumerate() {
        let Some(s) = s else { continue };
        for im in &s.impls {
            let Some((_, at)) = &im.trait_ else { continue };
            let Some(tsym) = ctx.symbol_at(di, *at) else {
                continue;
            };
            let Some(ts) = Symbol::parse(tsym) else {
                continue;
            };
            if members.contains(ts.package.as_str()) || !tsym.ends_with('#') {
                continue;
            }
            let Some((name, ty_at)) = ty_name(&im.self_ty) else {
                continue;
            };
            let Some(ty_sym) = ctx.symbol_at(di, ty_at) else {
                continue;
            };
            let methods: Vec<usize> = (0..defs.len())
                .filter(|&i| {
                    let d = &defs[i];
                    d.doc == di
                        && d.role == Role::Graph
                        && im.range.contains(d.at)
                        && d.sym.impl_of().is_some_and(|(_, tr)| tr.is_some())
                })
                .collect();
            if methods.is_empty() {
                continue;
            }
            impls.entry((tsym, ty_sym)).or_default().extend(methods);
            let n = named.entry((tsym, name.to_string())).or_default();
            if !n.contains(&ty_sym) {
                n.push(ty_sym);
            }
            if let Some(prefix) = trait_module_prefix(tsym) {
                let m = modules.entry(prefix).or_default();
                if !m.contains(&tsym) {
                    m.push(tsym);
                }
            }
        }
    }
    ExternalImpls {
        impls,
        named,
        modules,
    }
}

fn receiver<'a>(call: &'a crate::syntax::Call, free: bool, owners: &[&str]) -> Option<&'a Shape> {
    if call.method {
        return call.recv.as_ref();
    }
    if free {
        return call.shapes.first();
    }
    // `Trait::m(x, ..)`: `x` is the value only when the path is the trait
    let by_trait = call.qual.as_ref().is_some_and(|q| {
        q.qself.is_none()
            && owners
                .iter()
                .any(|o| symbol_type_name(o).is_some_and(|n| n == q.name))
    });
    if !by_trait {
        return None;
    }
    call.shapes.first()
}

fn concrete_type(
    ctx: &Ctx,
    defs: &[Def],
    di: usize,
    from: usize,
    at: Pos,
    shape: &Shape,
) -> Option<String> {
    let ty = value_type(ctx, defs, di, from, shape)?;
    let syn = ctx.syntax[di].as_ref()?;
    // a type parameter in scope with that name is no workspace type
    if syn
        .generics
        .iter()
        .any(|g| g.range.contains(at) && g.params.iter().any(|(n, _)| *n == ty))
    {
        return None;
    }
    Some(ty)
}

fn document_symbols(d: &crate::index::Document) -> HashSet<&str> {
    d.refs
        .iter()
        .map(|r| &*r.symbol)
        .chain(d.defs.iter().map(|x| &*x.symbol))
        .collect()
}

impl ExternalImpls<'_> {
    fn methods_for<'a>(
        &'a self,
        owner: &'a str,
        ty: &str,
        names: &HashSet<&str>,
    ) -> Option<&'a [usize]> {
        let syms = self.named.get(&(owner, ty.to_owned()))?;
        let mut picked = syms.iter().filter(|s| names.contains(**s));
        let (Some(ty_sym), None) = (picked.next(), picked.next()) else {
            return None;
        };
        self.impls.get(&(owner, *ty_sym)).map(Vec::as_slice)
    }
}

fn static_method(ctx: &Ctx, defs: &[Def], call: &crate::syntax::Call, list: &[usize]) -> bool {
    // a path call to a method without `self` (`From::from(x)`): `x` is no receiver
    list.iter().any(|&t| {
        defs[t].sym.method() == Some(call.name.as_str())
            && !ctx
                .ix
                .symbols
                .get(&defs[t].symbol)
                .and_then(|x| x.sig.as_deref())
                .is_some_and(|s| s.contains("self"))
    })
}

struct CallbackSite<'a> {
    from: usize,
    owners: Vec<&'a str>,
    free: bool,
    call: &'a crate::syntax::Call,
    ty: String,
}

fn callback_site<'a>(
    ctx: &'a Ctx<'_>,
    defs: &[Def],
    di: usize,
    r: &crate::index::Ref,
    skip: &HashSet<(usize, Pos)>,
    traits: &HashSet<&'a str>,
    external: &ExternalImpls<'a>,
) -> Option<CallbackSite<'a>> {
    if !r.symbol.ends_with(").") || skip.contains(&(di, r.at)) || is_log_registration(&r.symbol) {
        return None;
    }
    // a method of the trait, or a free function of the trait's module (including crate root)
    let (owners, free): (Vec<&str>, bool) = match call_owner_or_module(&r.symbol) {
        (Some(owner), None) => (traits.get(owner).into_iter().copied().collect(), false),
        (None, Some(module)) => (
            external.modules.get(module).cloned().unwrap_or_default(),
            true,
        ),
        _ => (Vec::new(), false),
    };
    if owners.is_empty() {
        return None;
    }
    let from = ctx.enclosing(di, r.at)?;
    let call = ctx.call_at(di, r.at)?;
    let ty =
        receiver(call, free, &owners).and_then(|s| concrete_type(ctx, defs, di, from, r.at, s))?;
    Some(CallbackSite {
        from,
        owners,
        free,
        call,
        ty,
    })
}

/// Edges from calls into a library trait to the workspace implementation it calls back.
pub(crate) fn edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
    has_mono: bool,
) -> Vec<(usize, Site)> {
    if has_mono {
        return Vec::new();
    }
    let external = collect_external_impls(ctx, defs, members);
    if external.impls.is_empty() {
        return Vec::new();
    }
    let traits: HashSet<&str> = external.impls.keys().map(|(t, _)| *t).collect();

    let mut out = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        if ctx.syntax[di].is_none() {
            continue;
        }
        // the symbols this file names, built when a call needs them
        let mut in_doc: Option<HashSet<&str>> = None;
        for r in &d.refs {
            let Some(CallbackSite {
                from,
                owners,
                free,
                call,
                ty,
            }) = callback_site(ctx, defs, di, r, skip, &traits, &external)
            else {
                continue;
            };
            let names = in_doc.get_or_insert_with(|| document_symbols(d));
            let cond = ctx.cond_at(di, r.at, from);
            for owner in owners {
                let Some(list) = external.methods_for(owner, &ty, names) else {
                    continue;
                };
                if list.contains(&from)
                    || (!call.method && !free && static_method(ctx, defs, call, list))
                {
                    continue;
                }
                for &to in list {
                    if seen.insert((from, to)) {
                        out.push((
                            from,
                            Site {
                                to,
                                kind: EdgeKind::Dyn,
                                cond: cond.clone(),
                                via: None,
                                inferred: true,
                                site: None,
                            },
                        ));
                    }
                }
            }
        }
    }
    out
}
