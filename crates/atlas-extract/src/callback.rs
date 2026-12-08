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
        Shape::Local(pos) => {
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
    let ExternalImpls {
        impls,
        named,
        modules,
    } = collect_external_impls(ctx, defs, members);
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
            if !r.symbol.ends_with(").")
                || skip.contains(&(di, r.at))
                || is_log_registration(&r.symbol)
            {
                continue;
            }
            // a method of the trait, or a free function of the trait's module (including crate root)
            let (owners, free): (Vec<&str>, bool) = match call_owner_or_module(&r.symbol) {
                (Some(owner), None) => (traits.get(owner).into_iter().copied().collect(), false),
                (None, Some(module)) => (modules.get(module).cloned().unwrap_or_default(), true),
                _ => (Vec::new(), false),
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
                    .map(|r| &*r.symbol)
                    .chain(d.defs.iter().map(|x| &*x.symbol))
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

/// A product logger registration (`log::set_boxed_logger` / `log::set_logger` / `set_logger_racy`).
struct LoggerReg {
    reg_fn: usize,
    log_fn: usize,
    impl_methods: Vec<usize>,
}

/// A workspace binary target with its `main` function and the set of product functions reachable
/// from it before logger emission edges are added.
struct BinProg {
    main_fn: usize,
    pkg_idx: usize,
    target_idx: usize,
    reach: HashSet<usize>,
}

fn log_emission_via(raw: &str) -> Option<(String, bool)> {
    let sym = log_symbol(raw)?;
    match sym.descriptors.as_slice() {
        [.., Desc::Macro(m)]
            if matches!(
                m.as_str(),
                "error" | "warn" | "info" | "debug" | "trace" | "log"
            ) =>
        {
            Some((format!("log::{m}!"), false))
        }
        [Desc::Type(t), Desc::Method(m, _)] if t == "Log" && m == "log" => {
            Some(("log::logger".into(), true))
        }
        _ => None,
    }
}

fn is_non_lib_target(ctx: &Ctx, doc: usize) -> Option<(usize, usize)> {
    let (pkg_idx, target_idx) = ctx.target_of_doc(doc)?;
    let t = &ctx.ws.packages[pkg_idx].targets[target_idx];
    let is_lib = t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str()));
    (!is_lib).then_some((pkg_idx, target_idx))
}

fn transitive_pkg_deps<'a>(ctx: &'a Ctx<'a>) -> HashMap<&'a str, HashSet<&'a str>> {
    let mut deps_map: HashMap<&str, &[String]> = HashMap::new();
    for p in &ctx.ws.packages {
        let Some(d) = p.deps.as_deref() else {
            return HashMap::new();
        };
        deps_map.insert(p.name.as_str(), d);
    }
    let mut out = HashMap::with_capacity(ctx.ws.packages.len());
    for p in &ctx.ws.packages {
        let mut seen: HashSet<&str> = HashSet::from([p.name.as_str()]);
        let mut stack = vec![p.name.as_str()];
        while let Some(cur) = stack.pop() {
            for dep in deps_map.get(cur).into_iter().flat_map(|v| v.iter()) {
                if seen.insert(dep.as_str()) {
                    stack.push(dep.as_str());
                }
            }
        }
        out.insert(p.name.as_str(), seen);
    }
    out
}

/// `fns` is `[emit_fn, reg_fn, log_fn]`.
fn compatible_in_bin(
    ctx: &Ctx,
    bin: &BinProg,
    fns: [usize; 3],
    resolved: Option<&ResolvedFeatures>,
    target_cfg: Option<&TargetCfg>,
    pkg_deps: &HashMap<&str, HashSet<&str>>,
) -> bool {
    let defs = ctx.defs;
    for f in fns {
        if let Some((fp, ft)) = is_non_lib_target(ctx, defs[f].doc)
            && (fp != bin.pkg_idx || ft != bin.target_idx)
        {
            return false;
        }
    }
    let bin_pkg = ctx.ws.packages[bin.pkg_idx].name.as_str();
    if let Some(res) = resolved {
        let Some(prog) = res
            .per_program
            .iter()
            .find(|p| p.unit == (bin.pkg_idx, bin.target_idx))
        else {
            return false;
        };
        for f in std::iter::once(bin.main_fn).chain(fns) {
            let pkg = defs[f].sym.package.as_str();
            if !prog.linked.contains(pkg) {
                return false;
            }
            let c = CfgContext {
                test: false,
                features: prog.features.get(pkg),
                target: target_cfg,
            };
            if defs[f].cfg.eval(&c) == Tri::False {
                return false;
            }
        }
        true
    } else if let Some(linked) = pkg_deps.get(bin_pkg) {
        fns.iter()
            .all(|&f| linked.contains(defs[f].sym.package.as_str()))
    } else {
        true
    }
}

/// `fns` is `[emit_fn, reg_fn, log_fn]`.
fn compatible_any_program(
    ctx: &Ctx,
    fns: [usize; 3],
    resolved: Option<&ResolvedFeatures>,
    target_cfg: Option<&TargetCfg>,
    pkg_deps: &HashMap<&str, HashSet<&str>>,
    dev_only: &HashSet<&str>,
) -> bool {
    let defs = ctx.defs;
    let mut non_lib: Option<(usize, usize)> = None;
    for f in fns {
        if let Some(t) = is_non_lib_target(ctx, defs[f].doc) {
            if non_lib.is_some_and(|prev| prev != t) {
                return false;
            }
            non_lib = Some(t);
        }
    }
    let required_root = non_lib.map(|(p, _)| ctx.ws.packages[p].name.as_str());
    if let Some(res) = resolved {
        res.per_program.iter().any(|prog| {
            if non_lib.is_some_and(|unit| prog.unit != unit) {
                return false;
            }
            fns.iter().all(|&f| {
                let pkg = defs[f].sym.package.as_str();
                if !prog.linked.contains(pkg) {
                    return false;
                }
                let c = CfgContext {
                    test: false,
                    features: prog.features.get(pkg),
                    target: target_cfg,
                };
                defs[f].cfg.eval(&c) != Tri::False
            })
        })
    } else if !pkg_deps.is_empty() {
        ctx.ws
            .packages
            .iter()
            .filter(|p| !dev_only.contains(p.name.as_str()))
            .any(|p| {
                if required_root.is_some_and(|r| p.name != r) {
                    return false;
                }
                pkg_deps.get(p.name.as_str()).is_some_and(|linked| {
                    fns.iter()
                        .all(|&f| linked.contains(defs[f].sym.package.as_str()))
                })
            })
    } else {
        true
    }
}

/// Connects product `log` emissions (`log::info!`, `log::error!`, …, and `log::logger().log(..)`)
/// to the `Log::log` implementation registered in the same product execution scope.
///
/// Edges are inferred `dyn` (runtime registration success and active log level determine whether
/// `Log::log` runs). Registration alone never emits an edge, and normal emission never connects
/// to `Log::flush`.
pub(crate) fn logger_edges(
    ctx: &Ctx,
    members: &HashSet<&str>,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
    out: &[Vec<Site>],
    resolved: Option<&ResolvedFeatures>,
    target_cfg: Option<&TargetCfg>,
) -> Vec<(usize, Site)> {
    let defs = ctx.defs;
    let ExternalImpls { impls, named, .. } = collect_external_impls(ctx, defs, members);
    let log_traits: Vec<&str> = impls
        .keys()
        .map(|(t, _)| *t)
        .filter(|t| is_log_trait(t))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if log_traits.is_empty() {
        return Vec::new();
    }

    // 1. Find every product registration (`log::set_boxed_logger` / `set_logger` / `set_logger_racy`).
    let mut regs: Vec<LoggerReg> = Vec::new();
    let mut seen_reg: HashSet<(usize, usize)> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
        let mut in_doc: Option<HashSet<&str>> = None;
        for r in &d.refs {
            if !is_log_registration(&r.symbol) || skip.contains(&(di, r.at)) {
                continue;
            }
            let Some(reg_fn) = ctx
                .enclosing(di, r.at)
                .filter(|&i| defs[i].role == Role::Graph)
            else {
                continue;
            };
            let i = syn.calls.partition_point(|c| c.at < r.at);
            let Some(call) = syn.calls.get(i).filter(|c| c.at == r.at) else {
                continue;
            };
            let Some(ty) = call
                .shapes
                .first()
                .and_then(|s| value_type(ctx, defs, di, reg_fn, s))
            else {
                continue;
            };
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
                    .map(|r| &*r.symbol)
                    .chain(d.defs.iter().map(|x| &*x.symbol))
                    .collect()
            });
            for &owner in &log_traits {
                let Some(syms) = named.get(&(owner, ty.clone())) else {
                    continue;
                };
                let mut picked = syms.iter().filter(|s| names.contains(**s));
                let ty_sym = match (picked.next(), picked.next()) {
                    (Some(&s), None) => s,
                    (None, None) if syms.len() == 1 => syms[0],
                    _ => continue,
                };
                let Some(list) = impls.get(&(owner, ty_sym)) else {
                    continue;
                };
                let Some(&log_fn) = list.iter().find(|&&m| defs[m].sym.method() == Some("log"))
                else {
                    continue;
                };
                if seen_reg.insert((reg_fn, log_fn)) {
                    regs.push(LoggerReg {
                        reg_fn,
                        log_fn,
                        impl_methods: list.clone(),
                    });
                }
            }
        }
    }
    if regs.is_empty() {
        return Vec::new();
    }

    // 2. Collect binary program roots and what each binary reaches.
    let mut bins: Vec<BinProg> = Vec::new();
    for (pkg_idx, pkg) in ctx.ws.packages.iter().enumerate() {
        for (target_idx, t) in pkg.targets.iter().enumerate() {
            if !t.kind.iter().any(|k| k == "bin") {
                continue;
            }
            let Some(main_fn) = (0..defs.len()).find(|&i| {
                defs[i].role == Role::Graph
                    && ctx.ix.documents[defs[i].doc].path == t.src_path
                    && defs[i].symbol.ends_with(" main().")
            }) else {
                continue;
            };
            let mut reach = HashSet::from([main_fn]);
            let mut stack = vec![main_fn];
            while let Some(u) = stack.pop() {
                for s in &out[u] {
                    if defs[s.to].role == Role::Graph && reach.insert(s.to) {
                        stack.push(s.to);
                    }
                }
            }
            bins.push(BinProg {
                main_fn,
                pkg_idx,
                target_idx,
                reach,
            });
        }
    }

    let pkg_deps = transitive_pkg_deps(ctx);
    let dev_only = ctx.ws.dev_only_crates();

    // 3. Connect product `log` emissions to registered loggers in the same program.
    let mut edges_out: Vec<(usize, Site)> = Vec::new();
    let mut seen_site: HashSet<(usize, usize, Option<crate::SiteCond>)> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let syn = ctx.syntax[di].as_ref();
        for r in &d.refs {
            if skip.contains(&(di, r.at)) {
                continue;
            }
            let Some((via, is_trait_call)) = log_emission_via(&r.symbol) else {
                continue;
            };
            let Some(emit_fn) = ctx
                .enclosing(di, r.at)
                .filter(|&i| defs[i].role == Role::Graph)
            else {
                continue;
            };
            // For `Log::log` calls, skip calls with a known concrete workspace receiver
            // (`callback::edges` handles direct trait calls on a concrete value).
            if is_trait_call
                && let Some(syn) = syn
                && let i = syn.calls.partition_point(|c| c.at < r.at)
                && let Some(call) = syn.calls.get(i).filter(|c| c.at == r.at)
            {
                let shape = if call.method {
                    call.recv.as_ref()
                } else {
                    call.shapes.first()
                };
                if shape
                    .and_then(|s| value_type(ctx, defs, di, emit_fn, s))
                    .is_some()
                {
                    continue;
                }
            }
            let cond = ctx.cond_at(di, r.at, emit_fn);
            let emit_bins: Vec<usize> = bins
                .iter()
                .enumerate()
                .filter(|(_, b)| b.reach.contains(&emit_fn))
                .map(|(idx, _)| idx)
                .collect();

            for reg in &regs {
                if reg.log_fn == emit_fn || reg.impl_methods.contains(&emit_fn) {
                    continue;
                }
                let in_same_program = if !bins.is_empty() {
                    if !emit_bins.is_empty() {
                        emit_bins.iter().any(|&bi| {
                            bins[bi].reach.contains(&reg.reg_fn)
                                && compatible_in_bin(
                                    ctx,
                                    &bins[bi],
                                    [emit_fn, reg.reg_fn, reg.log_fn],
                                    resolved,
                                    target_cfg,
                                    &pkg_deps,
                                )
                        })
                    } else {
                        bins.iter().any(|b| {
                            b.reach.contains(&reg.reg_fn)
                                && compatible_in_bin(
                                    ctx,
                                    b,
                                    [emit_fn, reg.reg_fn, reg.log_fn],
                                    resolved,
                                    target_cfg,
                                    &pkg_deps,
                                )
                        })
                    }
                } else {
                    compatible_any_program(
                        ctx,
                        [emit_fn, reg.reg_fn, reg.log_fn],
                        resolved,
                        target_cfg,
                        &pkg_deps,
                        &dev_only,
                    )
                };
                if in_same_program && seen_site.insert((emit_fn, reg.log_fn, cond.clone())) {
                    edges_out.push((
                        emit_fn,
                        Site {
                            to: reg.log_fn,
                            kind: EdgeKind::Dyn,
                            cond: cond.clone(),
                            via: Some(via.clone()),
                            inferred: true,
                            site: None,
                        },
                    ));
                }
            }
        }
    }
    edges_out
}
