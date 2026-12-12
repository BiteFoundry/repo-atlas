use crate::ctx::Ctx;
use crate::defs::Role;
use crate::index::{Index, Kind, Pos};
use crate::report::PhaseTiming;
use crate::sites::{SiteInputs, site_cfg_context};
use crate::symbol::Symbol;
use crate::{cfg, generic, implicit_drop, symbol};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Last path segment, generics dropped: `crate::Store<T>` → `Store`.
pub(super) fn trait_name(t: &str) -> &str {
    let t = symbol::short_type(t);
    t.rsplit("::").next().unwrap_or(t)
}

pub(super) type TraitImpls<'a> = HashMap<(&'a str, &'a str), Vec<usize>>;

pub(super) fn trait_key<'a>(raw: &'a str, sym: &'a Symbol) -> Option<(&'a str, &'a str)> {
    Some((&raw[..=raw.rfind('#')?], sym.method()?))
}

pub(super) type InheritedDefaults<'a> = HashMap<(&'a str, &'a str), Vec<(usize, cfg::CfgExpr)>>;

pub(super) fn trait_impls<'a>(
    ctx: &Ctx<'a>,
    members: &HashSet<&str>,
    doc_cfgs: &[cfg::CfgExpr],
) -> (TraitImpls<'a>, InheritedDefaults<'a>) {
    let mut by_name = HashMap::<String, Option<&str>>::new();
    for (raw, info) in &ctx.ix.symbols {
        if info.kind == Kind::Trait
            && let Some(sym) = Symbol::parse(raw)
            && members.contains(sym.package.as_str())
            && let Some(symbol::Desc::Type(name)) = sym.descriptors.into_iter().last()
        {
            by_name
                .entry(name)
                .and_modify(|v| *v = None)
                .or_insert(Some(raw));
        }
    }
    let mut impls = TraitImpls::new();
    for (i, d) in ctx.defs.iter().enumerate() {
        let (Some((_, Some(written))), Some(method)) = (d.sym.impl_of(), d.sym.method()) else {
            continue;
        };
        if d.role != Role::Graph {
            continue;
        }
        let reference = implicit_drop::innermost_impl(ctx, d.doc, d.at)
            .and_then(|(_, im)| im.trait_.as_ref())
            .and_then(|(_, at)| ctx.symbol_at(d.doc, *at));
        let canonical = reference.or_else(|| by_name.get(trait_name(written)).copied().flatten());
        if let Some(tr) = canonical
            && ctx.ix.kind(tr) == Kind::Trait
        {
            impls.entry((tr, method)).or_default().push(i);
        }
    }

    (impls, inherited_defaults(ctx, doc_cfgs, &by_name))
}

fn inherited_defaults<'a>(
    ctx: &Ctx<'a>,
    doc_cfgs: &[cfg::CfgExpr],
    by_name: &HashMap<String, Option<&'a str>>,
) -> InheritedDefaults<'a> {
    let mut defaults = HashMap::<_, HashSet<_>>::new();
    for d in ctx.defs {
        if ctx.ix.is_trait_method(&d.symbol)
            && let Some((tr, method)) = trait_key(&d.symbol, &d.sym)
        {
            defaults.entry(tr).or_default().insert(method);
        }
    }
    let mut inherited = InheritedDefaults::new();
    for (doc, syntax) in ctx.syntax.iter().enumerate() {
        let Some(syn) = syntax else { continue };
        for im in &syn.trait_impls {
            let canonical = ctx.symbol_at(doc, im.trait_at).or_else(|| {
                let (_, im) = implicit_drop::innermost_impl(ctx, doc, im.trait_at)?;
                by_name.get(&im.trait_.as_ref()?.0).copied().flatten()
            });
            let Some((tr, methods)) = canonical.and_then(|tr| defaults.get_key_value(tr)) else {
                continue;
            };
            let block_cfg = syn.cfgs_at(im.trait_at);
            for &method in methods {
                let overrides = im
                    .methods
                    .iter()
                    .filter(|(_, name, _)| name.trim_start_matches("r#") == method)
                    .map(|(at, _, _)| {
                        cfg::CfgExpr::all(
                            syn.cfgs_at(*at)
                                .into_iter()
                                .filter(|c| !block_cfg.contains(c)),
                        )
                    });
                let overridden = cfg::CfgExpr::any(overrides);
                if overridden.is_unconditional() {
                    continue;
                }
                let active = cfg::CfgExpr::all(block_cfg.iter().cloned().chain([
                    doc_cfgs[doc].clone(),
                    cfg::CfgExpr::Not(Box::new(overridden)),
                ]));
                inherited
                    .entry((tr, method))
                    .or_default()
                    .push((doc, active));
            }
        }
    }
    inherited
}

pub(super) fn workspace_trait_method(
    ix: &Index,
    raw: &str,
    members: &HashSet<&str>,
) -> Option<Symbol> {
    if !ix.is_trait_method(raw) {
        return None;
    }
    Symbol::parse(raw).filter(|sym| members.contains(sym.package.as_str()))
}

/// Collects workspace trait method calls for narrowing, edge emission and specialization.
fn collect_dyn_sites(
    input: &SiteInputs,
    impls: &TraitImpls<'_>,
    inherited: &InheritedDefaults<'_>,
) -> (Vec<generic::DynSite>, HashSet<(usize, Pos)>) {
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        ..
    } = *input;
    let ix = ctx.ix;
    let linkable = ctx.ws.linkable();
    let mut dyn_sites = Vec::new();
    let mut inherited_sites = HashSet::new();
    for (di, d) in ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            if let Some(sym) = workspace_trait_method(ix, &r.symbol, members)
                && let (Some(tr), Some(key)) = (sym.owner_type(), trait_key(&r.symbol, &sym))
                && let Some(list) = impls.get(&key)
                && let Some(from) = ctx.enclosing(di, r.at)
            {
                let (candidates, uses_default) = active_impls(
                    input,
                    di,
                    r.at,
                    from,
                    &linkable,
                    list,
                    inherited.get(&key).map(Vec::as_slice).unwrap_or_default(),
                );
                if !candidates.is_empty() {
                    if uses_default {
                        inherited_sites.insert((di, r.at));
                    }
                    dyn_sites.push(generic::DynSite {
                        doc: di,
                        at: r.at,
                        trait_: tr.to_string(),
                        trait_sym: key.0.to_string(),
                        impls: candidates,
                    });
                }
            }
        }
    }
    (dyn_sites, inherited_sites)
}

fn active_impls(
    input: &SiteInputs,
    di: usize,
    at: Pos,
    from: usize,
    linkable: &Option<HashMap<&str, HashSet<&str>>>,
    list: &[usize],
    blocks: &[(usize, cfg::CfgExpr)],
) -> (Vec<usize>, bool) {
    let SiteInputs {
        ctx,
        resolved,
        target_cfg,
        ..
    } = *input;
    let ix = ctx.ix;
    let caller = &ctx.defs[from];
    let programs = resolved.filter(|_| caller.role == Role::Graph).map(|res| {
        let call_cfg = cfg::CfgExpr::all(
            ctx.syntax[di]
                .iter()
                .flat_map(|s| s.cfgs_at(at))
                .chain([caller.cfg.clone()]),
        );
        res.per_program
            .iter()
            .filter(|prog| ctx.active_in_program(di, &call_cfg, prog, target_cfg))
            .collect::<Vec<_>>()
    });
    let active = |doc, cfg: &cfg::CfgExpr| {
        programs.as_ref().map(|programs| {
            programs
                .iter()
                .any(|prog| ctx.active_in_program(doc, cfg, prog, target_cfg))
        })
    };
    let linked = |pkg: &str| {
        linkable.as_ref().is_none_or(|l| {
            l.get(caller.sym.package.as_str())
                .is_some_and(|v| v.contains(pkg))
        })
    };
    let candidates: Vec<_> = list
        .iter()
        .copied()
        .filter(|&i| {
            let d = &ctx.defs[i];
            active(d.doc, &d.cfg).unwrap_or_else(|| linked(&d.sym.package))
        })
        .collect();

    let uses_default = !candidates.is_empty()
        && blocks.iter().any(|(doc, cfg)| {
            active(*doc, cfg).unwrap_or_else(|| {
                let path = &ix.documents[*doc].path;
                let pkg = ctx.ws.package_of(path);
                let test = caller.role != Role::Graph;
                pkg.is_some_and(|p| linked(&p.name))
                    && (test || !ctx.ws.in_package(path).starts_with("tests/"))
                    && cfg.eval(&site_cfg_context(pkg, resolved, target_cfg, test))
                        != cfg::Tri::False
            })
        });
    (candidates, uses_default)
}

pub(super) struct SiteImpls {
    pub(super) overrides: Vec<usize>,
    pub(super) default_body: bool,
}

pub(super) type ImplsBySite = HashMap<(usize, Pos), SiteImpls>;

/// Solves generic type narrowing and returns `(dyn_sites, solver, narrowed_by_site)`.
pub(super) fn narrowed_impls<'c, 'a>(
    input: &SiteInputs<'c, 'a>,
    impls: &TraitImpls<'_>,
    inherited: &InheritedDefaults<'_>,
) -> (
    Vec<generic::DynSite>,
    generic::Solver<'c, 'a>,
    ImplsBySite,
    PhaseTiming,
) {
    let (mut dyn_sites, inherited_sites) = collect_dyn_sites(input, impls, inherited);
    let start = Instant::now();
    let (solver, per_site) = generic::Solver::solve(input, &mut dyn_sites);
    let narrowed: ImplsBySite = dyn_sites
        .iter()
        .zip(per_site)
        .map(|(s, allowed)| {
            let key = (s.doc, s.at);
            let explicit = input
                .ctx
                .call_at(s.doc, s.at)
                .and_then(|c| c.qual.as_deref())
                .is_some_and(|q| {
                    q.name == s.trait_ || input.ctx.symbol_at(s.doc, q.at) == Some(&s.trait_sym)
                });
            let default_body = explicit
                || (inherited_sites.contains(&key)
                    && (allowed.is_none()
                        || solver
                            .select_for_site(s, &HashMap::new())
                            .is_none_or(|(_, needs_default)| needs_default)));
            let mut overrides = s.impls.clone();
            if let Some(allowed) = allowed {
                overrides.retain(|i| allowed.contains(i));
            }
            (
                key,
                SiteImpls {
                    overrides,
                    default_body,
                },
            )
        })
        .collect();
    let timing = PhaseTiming::new("generic.solve", start, &[("dynamicSites", dyn_sites.len())]);
    (dyn_sites, solver, narrowed, timing)
}
