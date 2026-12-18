use crate::parse::{At, Call, Tu, intersect_guards, join_guards};
use crate::placement::Placed;
use crate::template_context::resolve_template_contexts;
use crate::{BuildReport, Merged, Near, parse, pick_definition, poly, tests_api, tpl_inst};
use atlas_model::schema::{CallSite, Confidence, Edge, EdgeContext, EdgeKind};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Orders an edge's call sites by position and keeps one per position: the deepest in loops,
/// guarded by what the calls there share.
pub(super) fn merge_call_sites(mut v: Vec<(CallSite, Vec<String>)>) -> Vec<CallSite> {
    v.sort_by_key(|(c, _)| (c.line, c.col, std::cmp::Reverse(c.loop_depth)));
    v.dedup_by(|(c, g), (kept, kept_g)| {
        let same = (c.line, c.col) == (kept.line, kept.col);
        if same {
            intersect_guards(kept_g, g);
        }
        same
    });
    (v.into_iter())
        .map(|(c, g)| CallSite {
            cond: join_guards(&g),
            ..c
        })
        .collect()
}

/// A function's calls that make no graph edge, by place.
#[derive(Default)]
pub(super) struct Unreached {
    /// calls to repository functions without a graph definition: (place, callee)
    pub(super) unindexed: BTreeSet<(At, String)>,
    /// virtual calls to methods outside that no repository override in the graph takes
    pub(super) external: BTreeSet<At>,
}

/// One edge out of a function before the edge list: where it goes and how.
pub(super) struct Site {
    pub(super) line: u32,
    pub(super) at: Option<parse::At>,
    pub(super) to: usize,
    pub(super) kind: EdgeKind,
    pub(super) inferred: bool,
    pub(super) via: Option<String>,
    pub(super) macro_name: Option<String>,
    pub(super) loop_depth: u32,
    /// the branch guards around the call (`Call::cond`)
    pub(super) cond: Vec<String>,
}

/// The edges each function's calls make, per-edge context transition rules for specialized
/// templates, and how many graph functions call each with a plain `call` (what hubs count, as
/// Rust's do).
#[allow(clippy::type_complexity)]
pub(super) fn direct_sites(
    p: &Placed,
    linked: &[BTreeSet<usize>],
    [bases, prod_bases]: [&HashMap<String, Vec<String>>; 2],
    c2: &tests_api::Found,
    tus: &[Tu],
    base_cleanups: &mut Vec<(usize, Site)>,
) -> (
    Vec<Vec<Site>>,
    Vec<u64>,
    HashMap<(usize, usize), Vec<EdgeContext>>,
    Vec<Unreached>,
    poly::ReceiverPlan,
) {
    let merged = p.merged;
    let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, m) in merged.iter().enumerate() {
        by_usr.entry(m.def.usr.as_str()).or_default().push(i);
    }
    // tests' callers see every override; production's only those production units declare (C-1)
    let (descendants, prod_descendants) = (descendants(bases), descendants(prod_bases));
    let all_overrides = |usr: &str| descendants.get(usr).map_or(&[][..], Vec::as_slice);
    let prod_overrides = |usr: &str| prod_descendants.get(usr).map_or(&[][..], Vec::as_slice);
    let test = c2.test_units();
    let defined = (by_usr.iter())
        .filter(|(_, list)| list.iter().any(|&k| c2.graph(k)))
        .map(|(&usr, _)| usr);
    let origins = poly::Origins::solve(tus, test, defined, &prod_overrides);
    let args = |tests: bool| {
        let units = tus.iter().zip(test).filter(|&(_, &t)| tests || !t);
        tpl_inst::merged(units.map(|(tu, _)| &tu.tpl_inst))
    };
    let template_args = [args(false), args(true)];
    // the definition a call names; a header's is owned by the targets of the units reading it
    // (only one of several definitions of a USR is picked)
    let owners_of: HashMap<usize, Vec<usize>> = (by_usr.values())
        .filter(|list| list.len() > 1)
        .flatten()
        .map(|&i| {
            let mut t: Vec<usize> = (merged[i].units.iter())
                .flat_map(|&u| p.unit_owners[u].iter().copied())
                .collect();
            t.sort_unstable();
            t.dedup();
            if t.is_empty() {
                t.push(p.target_of[i]);
            }
            (i, t)
        })
        .collect();
    let owners = |i: usize| owners_of[&i].clone();
    let pick = |usr: &str, from: usize, unit: usize| -> Option<usize> {
        let near = Near {
            file: Some(&merged[from].def.file),
            unit: Some(unit),
            target: p.unit_targets[unit],
        };
        let file = |i: usize| merged[i].def.file.as_str();
        let units = |i: usize| merged[i].units.as_slice();
        pick_definition(by_usr.get(usr)?, &near, linked, file, units, owners)
    };
    let graph_of = |i: usize| c2.graph(i);
    // each function's calls on the machine's threads, in function order
    let weight = |from: usize| merged[from].calls.len() + merged[from].implicit_dtors.len();
    let per = atlas_common::par::map(merged.len(), weight, |from| {
        // a graph function's calls are those production units show; a test's, every one
        let graph = c2.graph(from);
        let overrides_of = |usr: &str| {
            if graph {
                prod_overrides(usr)
            } else {
                all_overrides(usr)
            }
        };
        let caller = Caller {
            from,
            graph,
            test,
            pick: &pick,
            overrides_of: &overrides_of,
            origins: &origins,
            graph_of: &graph_of,
        };
        let (mut sites, mut unreached, mut called, mut cleanups) = Default::default();
        let m = &merged[from];
        let args = &template_args[usize::from(!graph)];
        caller.calls(m, args, (&mut sites, &mut unreached), &mut called);
        caller.destructors(m, &mut sites, &mut cleanups);
        (sites, unreached, called, cleanups)
    });
    let mut out: Vec<Vec<Site>> = Vec::with_capacity(merged.len());
    let mut unreached: Vec<Unreached> = Vec::with_capacity(merged.len());
    let mut call_sites = vec![0u64; merged.len()];
    for (sites, u, called, cleanups) in per {
        out.push(sites);
        unreached.push(u);
        for to in called {
            call_sites[to] += 1;
        }
        base_cleanups.extend(cleanups);
    }
    // the receivers' plan solves these `Origins` again unless tests keep other definitions
    let same = poly::ReceiverPlan::same_defined(merged, test, graph_of);
    let solved = same.then_some(&origins);
    let receivers = poly::ReceiverPlan::new(tus, test, merged, &prod_overrides, solved);

    // Specialized template receiver bindings and per-caller call-context rules (RCA 6).
    let edge_ctxs = resolve_template_contexts(p, &pick, &prod_overrides, c2, &mut out);
    (out, call_sites, edge_ctxs, unreached, receivers)
}

/// Base method → the methods overriding it, directly or through others.
pub(super) fn descendants(bases: &HashMap<String, Vec<String>>) -> HashMap<&str, Vec<&str>> {
    let mut overriders: HashMap<&str, Vec<&str>> = HashMap::new();
    for (m, list) in bases {
        for b in list {
            overriders.entry(b.as_str()).or_default().push(m.as_str());
        }
    }
    for v in overriders.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    let collect_overrides = |usr: &str| -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let mut stack = vec![usr];
        let mut seen = HashSet::from([usr]);
        while let Some(u) = stack.pop() {
            for &o in overriders.get(u).into_iter().flatten() {
                if seen.insert(o) {
                    out.push(o);
                    stack.push(o);
                }
            }
        }
        out.sort_unstable();
        out
    };
    (overriders.keys())
        .map(|&usr| (usr, collect_overrides(usr)))
        .collect()
}

struct Caller<'a> {
    from: usize,
    graph: bool,
    test: &'a [bool],
    pick: &'a dyn Fn(&str, usize, usize) -> Option<usize>,
    overrides_of: &'a dyn Fn(&str) -> &'a [&'a str],
    origins: &'a poly::Origins<'a>,
    graph_of: &'a dyn Fn(usize) -> bool,
}

impl<'a> Caller<'a> {
    fn calls(
        &self,
        m: &'a Merged,
        template_args: &tpl_inst::Observed,
        (out, unreached): (&mut Vec<Site>, &mut Unreached),
        called: &mut Vec<usize>,
    ) {
        let Self {
            from,
            graph,
            test,
            pick,
            overrides_of,
            origins,
            ..
        } = *self;
        for (c, unit) in &m.calls {
            if (graph && test[*unit])
                || c.inferred && (c.pending.iter()).any(|p| template_args.excludes(p))
            {
                continue;
            }
            // a virtual call reaches the called method's own definition only when the object's
            // class does not override it: one more `dyn` among the overrides (C3-2)
            let overrides = if c.dynamic { overrides_of(&c.usr) } else { &[] };
            let receiver = c.recv_slot.as_ref();
            let narrowed =
                receiver.and_then(|r| origins.targets(&r.origin, &c.usr, overrides, &overrides_of));
            let static_class = receiver.and_then(|r| r.recv_class.as_deref());
            let admits = |target: &str| {
                narrowed.as_ref().is_none_or(|s| s.contains(target))
                    && (overrides.is_empty()
                        || static_class
                            .is_none_or(|c| origins.compatible(c, target, overrides_of(target))))
            };
            if let Some(to) = pick(&c.usr, from, *unit)
                && to != from
                && admits(&c.usr)
            {
                let dynamic = !overrides.is_empty();
                out.push(Site {
                    line: c.at.line,
                    at: Some(c.at),
                    to,
                    kind: if dynamic {
                        EdgeKind::Dyn
                    } else {
                        EdgeKind::Call
                    },
                    inferred: c.inferred || dynamic,
                    via: None,
                    macro_name: c.macro_name.clone(),
                    loop_depth: c.loop_depth,
                    cond: c.cond.clone(),
                });
                // hubs count a graph function's `call` edges, as Rust's do
                if !dynamic {
                    called.extend(graph.then_some(to));
                }
            }
            self.overrides(c, *unit, overrides, admits, out);
            self.unreached(c, *unit, overrides, unreached);
        }
    }

    /// Counts a call that reaches no graph function: neither the callee nor, for a virtual
    /// call, an override is defined in the graph. One RTA or a context pruned is reached.
    fn unreached(&self, c: &Call, unit: usize, overrides: &[&str], unreached: &mut Unreached) {
        let Self {
            from,
            pick,
            graph_of,
            ..
        } = *self;
        let picks = |usr: &str| pick(usr, from, unit).is_some_and(|to| to == from || graph_of(to));
        if c.inferred || c.generated || picks(&c.usr) || overrides.iter().any(|o| picks(o)) {
            return;
        }
        if c.external {
            unreached.external.insert(c.at);
        } else {
            unreached.unindexed.insert((c.at, c.usr.clone()));
        }
    }

    fn overrides(
        &self,
        c: &Call,
        unit: usize,
        overrides: &[&str],
        admits: impl Fn(&str) -> bool,
        out: &mut Vec<Site>,
    ) {
        let Self { from, pick, .. } = *self;
        for &o in overrides {
            if !admits(o) {
                continue;
            }
            if let Some(to) = pick(o, from, unit)
                && to != from
            {
                out.push(Site {
                    line: c.at.line,
                    at: Some(c.at),
                    to,
                    kind: EdgeKind::Dyn,
                    inferred: true,
                    via: None,
                    macro_name: None,
                    loop_depth: c.loop_depth,
                    cond: c.cond.clone(),
                });
            }
        }
    }

    fn destructors(
        &self,
        m: &'a Merged,
        out: &mut Vec<Site>,
        base_cleanups: &mut Vec<(usize, Site)>,
    ) {
        let Self {
            from,
            graph,
            test,
            pick,
            overrides_of,
            origins,
            ..
        } = *self;
        // Implicit scope-exit destructors for automatic-storage objects whose construction can
        // complete; a polymorphic handle's dispatches on the classes its slot receives.
        for (dtor, unit) in &m.implicit_dtors {
            if graph && test[*unit] {
                continue;
            }
            let overrides = if dtor.dynamic {
                overrides_of(&dtor.usr)
            } else {
                &[]
            };
            let narrowed = (dtor.recv_slot.as_ref())
                .and_then(|r| origins.targets(&r.origin, &dtor.usr, overrides, &overrides_of));
            let kind = if overrides.is_empty() {
                EdgeKind::Call
            } else {
                EdgeKind::Dyn
            };
            for usr in std::iter::once(dtor.usr.as_str()).chain(overrides.iter().copied()) {
                if narrowed.as_ref().is_some_and(|s| !s.contains(usr)) {
                    continue;
                }
                if let Some(to) = pick(usr, from, *unit)
                    && to != from
                {
                    let site = Site {
                        line: 0,
                        at: None,
                        to,
                        kind,
                        inferred: true,
                        via: Some("implicit dtor".to_string()),
                        macro_name: None,
                        loop_depth: 0,
                        cond: Vec::new(),
                    };
                    if dtor.base_cleanup {
                        base_cleanups.push((from, site));
                    } else {
                        out.push(site);
                    }
                }
            }
        }
    }
}

struct Positions<'a> {
    sites: HashMap<usize, Vec<CallSite>>,
    macros: HashMap<usize, (u32, u32, &'a str)>,
    /// the guards every call to a function shares
    conds: HashMap<usize, Vec<String>>,
}

fn positions(list: &[Site]) -> Positions<'_> {
    let mut sites_by_to: HashMap<usize, Vec<(CallSite, Vec<String>)>> = HashMap::new();
    let mut macro_by_to: HashMap<usize, (u32, u32, &str)> = HashMap::new();
    let mut conds: HashMap<usize, Vec<String>> = HashMap::new();
    for s in list {
        (conds.entry(s.to))
            .and_modify(|g| intersect_guards(g, &s.cond))
            .or_insert_with(|| s.cond.clone());
        if let Some(a) = s.at
            && a.line > 0
        {
            let site = CallSite {
                line: a.line,
                col: (a.col > 0).then_some(a.col),
                loop_depth: (s.loop_depth > 0).then_some(s.loop_depth),
                cond: None,
            };
            sites_by_to
                .entry(s.to)
                .or_default()
                .push((site, s.cond.clone()));
        }
        if s.kind == EdgeKind::Call
            && !s.inferred
            && let Some(name) = s.macro_name.as_deref()
        {
            let pos = s.at.map_or((u32::MAX, u32::MAX), |a| (a.line, a.col));
            macro_by_to
                .entry(s.to)
                .and_modify(|cur| {
                    if pos < (cur.0, cur.1) {
                        *cur = (pos.0, pos.1, name);
                    }
                })
                .or_insert((pos.0, pos.1, name));
        }
    }
    Positions {
        sites: (sites_by_to.into_iter())
            .map(|(to, v)| (to, merge_call_sites(v)))
            .collect(),
        macros: macro_by_to,
        conds,
    }
}

/// Emit and count each graph pair once. A spawn or channel takes precedence over a call.
pub(super) fn edge_list(
    out: &[Vec<Site>],
    edge_ctxs: &HashMap<(usize, usize), Vec<EdgeContext>>,
    p: &Placed,
    c2: &tests_api::Found,
    report: &mut BuildReport,
) -> Vec<Edge> {
    // each function's edges on the machine's threads, in function order
    let per = atlas_common::par::map(
        out.len(),
        |from| out[from].len(),
        |from| edges_from(from, &out[from], edge_ctxs, p, c2),
    );
    let edges: Vec<Edge> = per.into_iter().flatten().collect();
    // the kinds counted in the order they first come, as edge by edge
    let mut count = [0usize; 6];
    let mut first = Vec::new();
    for e in &edges {
        let k = e.kind as usize;
        if count[k] == 0 {
            first.push(e.kind);
        }
        count[k] += 1;
    }
    report.inferred_edges += edges.iter().filter(|e| e.conf.is_some()).count();
    for kind in first {
        *report.edges.entry(kind.as_str().to_string()).or_default() += count[kind as usize];
    }
    edges
}

/// The edges out of function `from` with its sites `list`, each graph pair once.
fn edges_from(
    from: usize,
    list: &[Site],
    edge_ctxs: &HashMap<(usize, usize), Vec<EdgeContext>>,
    p: &Placed,
    c2: &tests_api::Found,
) -> Vec<Edge> {
    let ids = p.ids;
    let mut edges = Vec::new();
    if c2.graph(from) {
        let mut done = HashSet::new();
        // a `call` written plainly somewhere is certain even when a template's dependent call to
        // the same function comes first (C3-2)
        let certain: HashSet<usize> = list
            .iter()
            .filter(|s| s.kind == EdgeKind::Call && !s.inferred)
            .map(|s| s.to)
            .collect();
        let concurrent: HashMap<_, _> = list
            .iter()
            .filter(|s| matches!(s.kind, EdgeKind::Spawn | EdgeKind::Chan))
            .rev()
            .map(|s| (s.to, s))
            .collect();
        let Positions {
            sites: mut sites_by_to,
            macros: macro_by_to,
            conds,
        } = positions(list);
        for s in list {
            let s = if matches!(s.kind, EdgeKind::Call | EdgeKind::Dyn) {
                concurrent.get(&s.to).copied().unwrap_or(s)
            } else {
                s
            };
            if !c2.graph(s.to) || !done.insert(s.to) {
                continue;
            }
            let is_certain = s.kind == EdgeKind::Call && certain.contains(&s.to);
            let inferred = s.inferred && !is_certain;
            let mut via = if is_certain { None } else { s.via.clone() };
            if s.kind == EdgeKind::Call
                && !inferred
                && via.is_none()
                && let Some(&(_, _, name)) = macro_by_to.get(&s.to)
            {
                via = Some(format!("macro:{name}"));
            }
            let ctx = edge_ctxs.get(&(from, s.to)).cloned();
            let call_sites = sites_by_to.remove(&s.to).filter(|v| !v.is_empty());
            edges.push(Edge {
                from: ids[from].clone(),
                to: ids[s.to].clone(),
                kind: s.kind,
                cond: conds.get(&s.to).and_then(|g| join_guards(g)),
                via,
                conf: inferred.then_some(Confidence::Inferred),
                ctx,
                sites: call_sites,
                candidates: None,
            });
        }
    }
    edges
}

/// Populates `Edge.candidates` on final `dyn` edges after context pruning (A4).
/// Each `dyn` edge with recorded call sites gets the minimum number of `dyn` edges sharing
/// `(from, site)` across its sites; edges without call sites omit `candidates`.
pub(super) fn populate_dyn_candidates(edges: &mut [Edge]) {
    let mut by_site: HashMap<(&str, u32, Option<u32>), u32> = HashMap::new();
    for e in edges.iter() {
        if e.kind != EdgeKind::Dyn {
            continue;
        }
        let Some(sites) = e.sites.as_deref() else {
            continue;
        };
        for s in sites {
            *by_site.entry((e.from.as_str(), s.line, s.col)).or_default() += 1;
        }
    }
    let counts: Vec<Option<u32>> = edges
        .iter()
        .map(|e| {
            if e.kind != EdgeKind::Dyn {
                return None;
            }
            let sites = e.sites.as_deref()?;
            sites
                .iter()
                .filter_map(|s| by_site.get(&(e.from.as_str(), s.line, s.col)).copied())
                .min()
        })
        .collect();
    for (e, c) in edges.iter_mut().zip(counts) {
        e.candidates = c;
    }
}
