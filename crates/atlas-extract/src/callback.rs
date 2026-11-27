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
//! module that declares that trait, whose receiver (or first argument) is a value of a workspace
//! type implementing the trait, reaches every method of that implementation: an inferred `dyn`
//! edge to each. Which of them the library calls, and in what order, is not in the index.
//!
//! - the value's type comes from what rust-analyzer writes for the local or parameter
//!   (`let mut v: Walker<'_>`, `self: &mut Walker<'_>`), `self` from the enclosing `impl`, or a
//!   struct literal (`V { .. }`). A value whose type this cannot tell gets no edge, nor one whose
//!   type is a type parameter in scope. Types are told apart by their SCIP symbol: of the
//!   workspace types with the name, the one the caller's file names (in a `use`, a constructor,
//!   the `impl` header); none or several is no edge
//! - a path call (`Visit::visit_file(&mut v, ..)`) counts its first argument as the value only
//!   when the path is the trait itself and the implementation's method of that name takes `self`:
//!   `E::from(x)` and `From::from(x)` give no edge
//! - a call from inside the same implementation (the visitor's own `visit_*` going on down the
//!   tree) makes no edge: the methods are already reached from where the walk starts
use crate::index::{LocalKind, Pos};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{Shape, TyRaw};
use crate::{Ctx, Def, EdgeKind, Role, Site};
use std::collections::{HashMap, HashSet};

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

/// The type a SCIP signature gives a local or parameter (`let mut v: V`, `self: &mut W<'_>`).
fn sig_ty(sig: &str) -> Option<TyRaw> {
    let s = sig.trim();
    let s = s.strip_prefix("let ").unwrap_or(s);
    let s = s.strip_prefix("mut ").unwrap_or(s);
    let (_, text) = s.split_once(": ")?;
    crate::syntax::parse_type(text.trim())
}

/// The last segment of a symbol's type: `…/syntax/Walker#` → `Walker`.
fn symbol_type_name(sym: &str) -> Option<String> {
    let s = Symbol::parse(sym)?;
    s.descriptors.iter().rev().find_map(|d| match d {
        Desc::Type(t) => Some(t.clone()),
        _ => None,
    })
}

/// The name of the type a call's value has, when this can tell.
fn value_type(ctx: &Ctx, defs: &[Def], doc: usize, from: usize, shape: &Shape) -> Option<String> {
    match shape {
        Shape::Ref(inner) => value_type(ctx, defs, doc, from, inner),
        Shape::Local(pos) => {
            let d = &ctx.ix.documents[doc];
            let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
            let (_, sym, _) = d.local_occ.get(i).filter(|(q, _, _)| q == pos)?;
            let info = d.local_info.get(sym)?;
            let written = info.sig.as_deref().and_then(sig_ty);
            if let Some((n, _)) = written.as_ref().and_then(ty_name)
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
            None
        }
        Shape::Named(pos) => symbol_type_name(ctx.symbol_at(doc, *pos)?),
        _ => None,
    }
}

/// Edges from calls into a library trait to the workspace implementation it calls back.
pub(crate) fn edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
) -> Vec<(usize, Site)> {
    // (trait symbol, self type symbol) → the implementation's methods in the graph
    let mut impls: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    // (trait symbol, self type name) → the self type symbols with that name
    let mut named: HashMap<(&str, String), Vec<&str>> = HashMap::new();
    // module of a trait (`…syn 2.0.106 visit/`) → the traits from it the workspace implements
    let mut modules: HashMap<&str, Vec<&str>> = HashMap::new();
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
            if let Some(cut) = tsym[..tsym.len() - 1].rfind('/') {
                let m = modules.entry(&tsym[..=cut]).or_default();
                if !m.contains(&tsym) {
                    m.push(tsym);
                }
            }
        }
    }
    if impls.is_empty() {
        return Vec::new();
    }
    let traits: HashSet<&str> = impls.keys().map(|(t, _)| *t).collect();

    let mut out = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
        // the symbols this file names, built when a call needs them
        let mut in_doc: Option<HashSet<&str>> = None;
        for r in &d.refs {
            if !r.symbol.ends_with(").") || skip.contains(&(di, r.at)) {
                continue;
            }
            // a method of the trait, or a free function of the trait's module
            let (owners, free): (Vec<&str>, bool) = match r.symbol.rfind('#') {
                Some(i) if r.symbol[i + 1..].find(['#', '/']).is_none() => {
                    let owner = &r.symbol[..=i];
                    (traits.get(owner).into_iter().copied().collect(), false)
                }
                _ => match r.symbol.rfind('/') {
                    Some(i) if !r.symbol[i + 1..].contains('#') => (
                        modules.get(&r.symbol[..=i]).cloned().unwrap_or_default(),
                        true,
                    ),
                    _ => (Vec::new(), false),
                },
            };
            if owners.is_empty() {
                continue;
            }
            let Some(from) = ctx.enclosing(di, r.at) else {
                continue;
            };
            let i = syn.calls.partition_point(|c| c.at < r.at);
            let Some(call) = syn.calls.get(i).filter(|c| c.at == r.at) else {
                continue;
            };
            let shape = if call.method {
                call.recv.as_ref()
            } else if free {
                call.shapes.first()
            } else {
                // `Trait::m(x, ..)`: `x` is the value only when the path is the trait
                let by_trait = call.qual.as_ref().is_some_and(|q| {
                    q.qself.is_none()
                        && owners
                            .iter()
                            .any(|o| symbol_type_name(o).is_some_and(|n| n == q.name))
                });
                if !by_trait {
                    continue;
                }
                call.shapes.first()
            };
            let Some(ty) = shape.and_then(|s| value_type(ctx, defs, di, from, s)) else {
                continue;
            };
            // a type parameter in scope with that name is no workspace type
            if syn
                .generics
                .iter()
                .any(|g| g.range.contains(r.at) && g.params.iter().any(|(n, _)| *n == ty))
            {
                continue;
            }
            let names = in_doc.get_or_insert_with(|| {
                d.refs
                    .iter()
                    .map(|r| r.symbol.as_str())
                    .chain(d.defs.iter().map(|x| x.symbol.as_str()))
                    .collect()
            });
            let cond = ctx.cond_at(di, r.at, from);
            for owner in owners {
                let Some(syms) = named.get(&(owner, ty.clone())) else {
                    continue;
                };
                let mut picked = syms.iter().filter(|s| names.contains(**s));
                let (Some(ty_sym), None) = (picked.next(), picked.next()) else {
                    continue;
                };
                let Some(list) = impls.get(&(owner, *ty_sym)) else {
                    continue;
                };
                if list.contains(&from) {
                    continue;
                }
                // a path call to a method without `self` (`From::from(x)`): `x` is no receiver
                if !call.method
                    && !free
                    && list.iter().any(|&t| {
                        defs[t].sym.method() == Some(call.name.as_str())
                            && !ctx
                                .ix
                                .symbols
                                .get(&defs[t].symbol)
                                .and_then(|x| x.sig.as_deref())
                                .is_some_and(|s| s.contains("self"))
                    })
                {
                    continue;
                }
                for &to in list {
                    if to != from && seen.insert((from, to)) {
                        out.push((
                            from,
                            Site {
                                to,
                                kind: EdgeKind::Dyn,
                                cond: cond.clone(),
                                via: None,
                                inferred: true,
                            },
                        ));
                    }
                }
            }
        }
    }
    out
}
