use crate::compiler_ir::add_mono_sites;
use crate::ctx::{Ctx, Site};
use crate::defs::{Def, Role};
use crate::index::Pos;
use crate::report::PhaseTiming;
use crate::traits::{ImplsBySite, SiteImpls};
use crate::{
    adapters, callable, callback, cfg, const_init, fnptr, implicit_drop, index, process, syntax,
    workspace,
};
use atlas_common::{config, mono_ir, par};
use atlas_model::schema::{CallSite, EdgeKind};
use std::collections::HashSet;

/// Whether the call at `(doc, at)` is a method call whose receiver is `self` (`self.m(…)`).
fn is_self_call(ctx: &Ctx, doc: usize, at: Pos) -> bool {
    let Some(call) = ctx.call_at(doc, at) else {
        return false;
    };
    if !call.method {
        return false;
    }
    let mut recv = call.recv.as_ref();
    while let Some(syntax::Shape::Ref(inner)) = recv {
        recv = Some(inner);
    }
    let Some(syntax::Shape::Local(pos)) = recv else {
        return false;
    };
    let d = &ctx.ix.documents[doc];
    let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
    d.local_occ
        .get(i)
        .filter(|(q, _, _)| q == pos)
        .and_then(|(_, sym, _)| d.local_info.get(sym))
        .is_some_and(|info| info.kind == index::LocalKind::SelfParam)
}

/// Common lookup and visibility inputs for all call-site passes.
pub(super) struct SiteInputs<'s, 'a> {
    pub(super) ctx: &'s Ctx<'a>,
    pub(super) skip_doc: &'s [bool],
    pub(super) members: &'s HashSet<&'s str>,
    pub(super) resolved: Option<&'s workspace::ResolvedFeatures>,
    pub(super) target_cfg: Option<&'s cfg::TargetCfg>,
    pub(super) commands: &'s [config::CommandConfig],
}

pub(super) struct CollectedSites {
    pub(super) outgoing: Vec<Vec<Site>>,
    pub(super) reference_counts: Vec<u64>,
    pub(super) processes: process::ProcessResult,
    pub(super) drop_stats: implicit_drop::AnalysisStats,
    pub(super) mir_timings: Vec<PhaseTiming>,
    pub(super) generated: implicit_drop::generated::Evidence,
}

pub(super) fn site_cfg_context<'a>(
    package: Option<&workspace::Package>,
    resolved: Option<&'a workspace::ResolvedFeatures>,
    target: Option<&'a cfg::TargetCfg>,
    test: bool,
) -> cfg::CfgContext<'a> {
    let features = package.zip(resolved).and_then(|(p, r)| {
        let features = if test { &r.dev } else { &r.product };
        features.get(&p.name)
    });
    cfg::CfgContext {
        test,
        features,
        target,
    }
}

/// Turns each reference inside a function into a call site of the innermost function around it:
/// `call` or `spawn` edges to the function referred to, and `dyn` edges to the implementations
/// when it is a workspace trait method. Returns the sites per function and how many call sites
/// each function has from graph functions.
fn reference_sites(
    input: &SiteInputs,
    narrowed: &ImplsBySite,
    found: &adapters::Found,
    exec: &callable::ExecEvidence,
) -> (Vec<Vec<Site>>, Vec<u64>) {
    let SiteInputs {
        ctx,
        skip_doc,
        resolved,
        target_cfg,
        ..
    } = *input;
    let defs = ctx.defs;
    let ix = ctx.ix;
    let mut out: Vec<Vec<Site>> = vec![Vec::new(); defs.len()];
    let mut sites: Vec<u64> = vec![0; defs.len()];
    // each document on its own, on several threads; put together in document order
    let per_doc = par::map(
        ix.documents.len(),
        |di| ix.documents[di].refs.len(),
        |di| {
            let d = &ix.documents[di];
            // the sites by the function they are in, and the functions a graph function calls
            let mut got: Vec<(usize, Site)> = Vec::new();
            let mut counted: Vec<usize> = Vec::new();
            if skip_doc[di] {
                return (got, counted);
            }
            let package = ctx.ws.package_of(&d.path);
            let product_cfg = site_cfg_context(package, resolved, target_cfg, false);
            let test_cfg = site_cfg_context(package, resolved, target_cfg, true);
            for r in &d.refs {
                let Some((from, direct, implementations)) =
                    classify_reference(ctx, di, r, narrowed, &product_cfg, &test_cfg)
                else {
                    continue;
                };
                if found.skip.contains(&(di, r.at)) || !exec.is_executed(di, r.at) {
                    continue;
                }
                let cond = std::cell::LazyCell::new(|| ctx.cond_at(di, r.at, from));
                let call_site =
                    std::cell::LazyCell::new(|| reference_location(ctx, di, from, r.at));

                if let Some(to) = direct {
                    if let Some((kind, via)) = direct_site(exec, found, di, r.at, from, to, defs) {
                        if counts_as_call(defs, from, to, kind, via.is_some()) {
                            counted.push(to);
                        }
                        got.push((
                            from,
                            Site {
                                cond: (*cond).clone(),
                                site: Some((*call_site).clone()),
                                to,
                                kind,
                                inferred: via.is_some(),
                                via,
                            },
                        ));
                    }
                    if !ix.is_trait_method(&r.symbol) {
                        continue;
                    }
                }
                if let Some(list) = implementations {
                    for to in dynamic_targets(ctx, di, r, from, list) {
                        got.push((
                            from,
                            Site {
                                to,
                                kind: EdgeKind::Dyn,
                                cond: (*cond).clone(),
                                via: None,
                                inferred: true,
                                site: Some((*call_site).clone()),
                            },
                        ));
                    }
                }
            }
            (got, counted)
        },
    );
    for (got, counted) in per_doc {
        for (from, site) in got {
            out[from].push(site);
        }
        for to in counted {
            sites[to] += 1;
        }
    }
    (out, sites)
}

fn reference_location(ctx: &Ctx, di: usize, from: usize, at: Pos) -> CallSite {
    let body = ctx.defs[from].range;
    let loops = ctx.syntax[di].iter().flat_map(|s| &s.loops);
    let depth = loops
        .filter(|l| body.contains(l.start) && l.contains(at))
        .count() as u32;
    CallSite {
        line: at.line + 1,
        col: Some(at.col + 1),
        loop_depth: (depth > 0).then_some(depth),
        cond: None,
    }
}

fn classify_reference<'a>(
    ctx: &Ctx,
    di: usize,
    r: &index::Ref,
    narrowed: &'a ImplsBySite,
    product_cfg: &cfg::CfgContext,
    test_cfg: &cfg::CfgContext,
) -> Option<(usize, Option<usize>, Option<&'a SiteImpls>)> {
    let defs = ctx.defs;
    let direct = ctx.resolve(&r.symbol, di, r.at);
    let implementations = narrowed.get(&(di, r.at));
    if direct.is_none() && implementations.is_none() {
        return None;
    }
    let from = ctx.enclosing(di, r.at)?;
    let cfg_context = if defs[from].role == Role::Graph {
        product_cfg
    } else {
        test_cfg
    };
    // A local closure binding names the closure whose body runs.
    if let Some(syn) = &ctx.syntax[di]
        && ((!syn.cfg_active_at(r.at, cfg_context) && implementations.is_none())
            || syn.local_closure_bind(r.at).is_some())
    {
        return None;
    }
    if ctx.in_local_const_init(di, r.at, from) {
        return None;
    }

    let direct =
        direct.filter(|_| implementations.is_none_or(|s| s.overrides.is_empty() || s.default_body));
    Some((from, direct, implementations))
}

fn counts_as_call(defs: &[Def], from: usize, to: usize, kind: EdgeKind, inferred: bool) -> bool {
    !inferred && to != from && defs[from].role == Role::Graph && kind == EdgeKind::Call
}

fn direct_site(
    exec: &callable::ExecEvidence,
    found: &adapters::Found,
    di: usize,
    at: Pos,
    from: usize,
    to: usize,
    defs: &[Def],
) -> Option<(EdgeKind, Option<String>)> {
    if (to == from && !exec.has_syntax(di)) || defs[to].role == Role::Test {
        return None;
    }
    let inferred_via = exec.inferred_via(di, at);
    let inferred = inferred_via.is_some();
    let spawned =
        !inferred && (exec.is_spawned(di, at) || found.spawn[di].iter().any(|s| s.contains(at)));
    let kind = if spawned {
        EdgeKind::Spawn
    } else {
        EdgeKind::Call
    };

    Some((kind, inferred_via.map(str::to_string)))
}

fn dynamic_targets<'a>(
    ctx: &'a Ctx,
    di: usize,
    r: &index::Ref,
    from: usize,
    list: &'a SiteImpls,
) -> impl Iterator<Item = usize> + 'a {
    let defs = ctx.defs;
    let ix = ctx.ix;
    // Inside a trait's default method `m1`, `self.m2()` on the same trait cannot run
    // for a type that overrides `m1` directly.
    let self_default_m1 = if ix.is_trait_method(&defs[from].symbol)
        && defs[from]
            .symbol
            .rfind('#')
            .map(|i| &defs[from].symbol[..=i])
            == r.symbol.rfind('#').map(|i| &r.symbol[..=i])
        && is_self_call(ctx, di, r.at)
    {
        defs[from]
            .symbol
            .rfind('#')
            .map(|i| &defs[from].symbol[i + 1..])
    } else {
        None
    };

    list.overrides.iter().copied().filter(move |&to| {
        if let Some(m1) = self_default_m1
            && let Some(i) = defs[to].symbol.rfind(']')
        {
            let mut over = String::with_capacity(i + 1 + m1.len());
            over.push_str(&defs[to].symbol[..=i]);
            over.push_str(m1);
            if ctx.by_symbol.contains_key(over.as_str()) {
                return false;
            }
        }

        to != from
    })
}

/// Compiler-observed sites and additional source sites, grouped for assembly after references.
fn extra_sites(
    input: &SiteInputs,
    found: &adapters::Found,
    mir: &[implicit_drop::MirUnit],
    exec: &callable::ExecEvidence,
    has_mono: bool,
) -> implicit_drop::MirEdges {
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        ..
    } = *input;
    let defs = ctx.defs;
    let (mut analysis, mut out) = par::both(
        || implicit_drop::analyze_edges(ctx, defs, members, skip_doc, mir, exec),
        || {
            let mut out = Vec::new();
            out.extend(callback::edges(
                ctx,
                defs,
                members,
                skip_doc,
                &found.skip,
                has_mono,
            ));
            out.extend(const_init::edges(ctx, defs, members, skip_doc, &found.skip));
            out
        },
    );
    let existing: HashSet<_> = out
        .iter()
        .map(|(from, site)| (*from, site.to, site.kind))
        .collect();
    out.extend(analysis.sites.into_iter().filter(|(from, site)| {
        site.via.as_deref() == Some("implicit Drop")
            || !existing.contains(&(*from, site.to, site.kind))
    }));
    analysis.sites = out;
    analysis
}

/// Reference and implicit sites can be found independently. Process analysis reads their
/// combined result (including adapter registrations); logger analysis also reads process sites.
/// Preserve insertion order because it determines which site's evidence represents each pair.
pub(super) fn collect_sites(
    input: &SiteInputs,
    narrowed: &ImplsBySite,
    found: &mut adapters::Found,
    exec: &callable::ExecEvidence,
    mir: &[implicit_drop::MirUnit],
    mono: Option<(mono_ir::Scan, bool)>,
) -> CollectedSites {
    let (
        implicit_drop::MirEdges {
            sites: mut extra,
            drop_stats,
            mut direct_sites,
            generated,
            timings: mir_timings,
        },
        (mut outgoing, reference_counts),
    ) = par::both(
        || extra_sites(input, found, mir, exec, mono.is_some()),
        || reference_sites(input, narrowed, found, exec),
    );
    let ctx = input.ctx;
    if let Some((scan, true)) = &mono {
        let live = |(from, site): &(usize, Site)| {
            site.kind != EdgeKind::Dyn
                || !ctx.is_graph(*from)
                || scan.may_have_target(&ctx.ids[site.to])
        };
        extra.retain(live);
        direct_sites.retain(live);
    }
    let tables = fnptr::take_sites(&mut extra);
    let (extra, mut registered) = implicit_drop::registered::separate(extra);
    for (from, site) in extra.into_iter().chain(found.extra.drain(..)) {
        outgoing[from].push(site);
    }
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        resolved,
        target_cfg,
        ..
    } = *input;
    let mut processes =
        process::boundaries(input, &outgoing, &found.cli_subcommands, input.commands);
    for (from, site) in processes
        .test_edges
        .drain(..)
        .chain(processes.product_edges.drain(..))
    {
        outgoing[from].push(site);
    }
    for (from, site) in callback::logger_edges(
        ctx,
        members,
        skip_doc,
        &found.skip,
        &outgoing,
        resolved,
        target_cfg,
    ) {
        outgoing[from].push(site);
    }
    fnptr::append_sites(&mut outgoing, tables);
    if let Some((scan, _)) = &mono {
        registered.retain(|(from, site)| !scan.contains_pair(&ctx.ids[*from], &ctx.ids[site.to]));
    }
    implicit_drop::registered::append(registered, &mut outgoing);
    add_mir_sites(&mut outgoing, direct_sites);
    if let Some((scan, _)) = mono {
        add_mono_sites(ctx, &mut outgoing, scan, exec, members);
    }
    CollectedSites {
        outgoing,
        reference_counts,
        processes,
        drop_stats,
        mir_timings,
        generated,
    }
}

pub(super) fn add_mir_sites(outgoing: &mut [Vec<Site>], direct_sites: Vec<(usize, Site)>) {
    let mut prior_from = None;
    let mut existing = HashSet::new();
    for (from, site) in direct_sites {
        if prior_from != Some(from) {
            existing.clear();
            existing.extend(outgoing[from].iter().map(|prior| prior.to));
            prior_from = Some(from);
        }
        if !existing.contains(&site.to) {
            outgoing[from].push(site);
        }
    }
}
