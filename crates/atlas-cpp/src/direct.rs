use crate::parse::{At, Call, Tu, join_guards};
use crate::placement::Placed;
use crate::template_context::resolve_template_contexts;
use crate::{BuildReport, Merged, Near, parse, pick_definition, poly, tests_api, tpl_inst};
use atlas_model::fx::{FxHashMap, FxHashSet};
use atlas_model::schema::{CallSite, Confidence, Edge, EdgeContext, EdgeKind};
use std::cell::RefCell;
use std::collections::BTreeSet;

/// Orders an edge's call sites by position and keeps one per position: the deepest in loops,
/// guarded by what the calls there share.
pub(super) fn merge_call_sites<G: AsRef<[String]>>(mut v: Vec<(CallSite, G)>) -> Vec<CallSite> {
    v.sort_by_key(|(c, _)| (c.line, c.col, std::cmp::Reverse(c.loop_depth)));
    let mut out = Vec::with_capacity(v.len());
    for run in v.chunk_by(|(a, _), (b, _)| (a.line, a.col) == (b.line, b.col)) {
        let c = &run[0].0;
        out.push(CallSite {
            line: c.line,
            col: c.col,
            loop_depth: c.loop_depth,
            cond: shared_guards(run.iter().map(|(_, g)| g.as_ref())),
        });
    }
    out.shrink_to_fit();
    out
}

/// The guards of the first of `guards` that all the others have too, joined.
fn shared_guards<'g>(mut guards: impl Iterator<Item = &'g [String]> + Clone) -> Option<String> {
    let first = guards.next()?;
    let shared: Vec<String> = (first.iter())
        .filter(|&g| guards.clone().all(|other| other.contains(g)))
        .cloned()
        .collect();
    join_guards(&shared)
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

/// What the functions' calls make ([`direct_sites`]).
pub(super) struct DirectSites {
    /// each function's edges
    pub(super) out: Vec<Vec<Site>>,
    /// how many graph functions call each with a plain `call` (what hubs count, as Rust's do)
    pub(super) call_sites: Vec<u64>,
    /// per-edge context transition rules for specialized templates
    pub(super) edge_ctxs: FxHashMap<(usize, usize), Vec<EdgeContext>>,
    pub(super) unreached: Vec<Unreached>,
    pub(super) receivers: poly::ReceiverPlan,
    /// (function, edge) of the base destructors its cleanups run
    pub(super) base_cleanups: Vec<(usize, Site)>,
}

thread_local! {
    /// a worker's sites of the function at hand, moved out as a list of their exact size
    static SITES: RefCell<Vec<Site>> = const { RefCell::new(Vec::new()) };
}

/// The edges each function's calls make. Nothing after this reads the functions' calls.
pub(super) fn direct_sites(
    p: &Placed,
    linked: &[BTreeSet<usize>],
    (bases, prod_descendants): (&FxHashMap<String, Vec<String>>, &Overrides),
    c2: &tests_api::Found,
    tus: &[Tu],
) -> DirectSites {
    let merged = p.merged;
    let mut by_usr: FxHashMap<&str, Vec<usize>> = FxHashMap::default();
    for (i, m) in merged.iter().enumerate() {
        by_usr.entry(m.def.usr.as_str()).or_default().push(i);
    }
    // tests' callers see every override; production's only those production units declare (C-1)
    let test = c2.test_units();
    let tested = test.contains(&true);
    let all_descendants = tested.then(|| descendants(bases));
    let descendants = all_descendants.as_ref().unwrap_or(prod_descendants);
    let all_overrides = |usr: &str| descendants.get(usr).map_or(&[][..], Vec::as_slice);
    let prod_overrides = |usr: &str| prod_descendants.get(usr).map_or(&[][..], Vec::as_slice);
    let defined = (by_usr.iter())
        .filter(|(_, list)| list.iter().any(|&k| c2.graph(k)))
        .map(|(&usr, _)| usr);
    let origins = poly::Origins::solve(tus, test, defined, &prod_overrides);
    let args = |seen, tests: bool| {
        let units = tus.iter().zip(test).filter(|&(_, &t)| t == tests);
        tpl_inst::merged(seen, units.map(|(tu, _)| &tu.tpl_inst))
    };
    let prod_args = args(tpl_inst::Observed::default(), false);
    let all_args = tested.then(|| args(prod_args.clone(), true));
    // the definition a call names; a header's is owned by the targets of the units reading it
    // (only one of several definitions of a USR is picked)
    let owners_of: FxHashMap<usize, Vec<usize>> = (by_usr.values())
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
    let owners = |i: usize| owners_of[&i].as_slice();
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
        let (mut unreached, mut called, mut cleanups) = Default::default();
        let m = &merged[from];
        let args = (all_args.as_ref().filter(|_| !graph)).unwrap_or(&prod_args);
        let sites: Vec<Site> = SITES.with_borrow_mut(|sites| {
            caller.calls(m, args, (sites, &mut unreached), &mut called);
            caller.destructors(m, sites, &mut cleanups);
            let mut exact = Vec::with_capacity(sites.len());
            exact.append(sites);
            exact
        });
        (sites, unreached, called, cleanups)
    });
    let mut out: Vec<Vec<Site>> = Vec::with_capacity(merged.len());
    let mut unreached: Vec<Unreached> = Vec::with_capacity(merged.len());
    let mut call_sites = vec![0u64; merged.len()];
    let mut base_cleanups = Vec::new();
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
    DirectSites {
        out,
        call_sites,
        edge_ctxs,
        unreached,
        receivers,
        base_cleanups,
    }
}

/// Base method → the methods overriding it, directly or through others, sorted.
pub(super) type Overrides<'a> = FxHashMap<&'a str, Vec<&'a str>>;

pub(super) fn descendants(bases: &FxHashMap<String, Vec<String>>) -> Overrides<'_> {
    let mut overriders: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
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
        let mut seen = FxHashSet::from_iter([usr]);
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
    /// The branch guards around `c`, for its edge: a function outside the graph has none.
    fn guards(&self, c: &Call) -> Vec<String> {
        if self.graph {
            c.cond.clone()
        } else {
            Vec::new()
        }
    }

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
            let receiver = c.recv_slot.as_deref();
            let narrowed =
                receiver.and_then(|r| origins.targets(&r.origin, &c.usr, overrides, &overrides_of));
            let static_class = receiver.and_then(|r| r.recv_class.as_deref());
            let admits = |target: &str| {
                narrowed.as_ref().is_none_or(|s| s.contains(target))
                    && (overrides.is_empty()
                        || static_class
                            .is_none_or(|c| origins.compatible(c, target, overrides_of(target))))
            };
            let own = pick(&c.usr, from, *unit);
            if let Some(to) = own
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
                    macro_name: graph.then(|| c.macro_name.clone()).flatten(),
                    loop_depth: c.loop_depth,
                    cond: self.guards(c),
                });
                // hubs count a graph function's `call` edges, as Rust's do
                if !dynamic {
                    called.extend(graph.then_some(to));
                }
            }
            self.overrides(c, *unit, overrides, admits, out);
            self.unreached(c, (own, *unit), overrides, unreached);
        }
    }

    /// Counts a call that reaches no graph function: neither the callee nor, for a virtual
    /// call, an override is defined in the graph. One RTA or a context pruned is reached.
    /// `own`: the callee's definition.
    fn unreached(
        &self,
        c: &Call,
        (own, unit): (Option<usize>, usize),
        overrides: &[&str],
        unreached: &mut Unreached,
    ) {
        let Self {
            from,
            pick,
            graph_of,
            ..
        } = *self;
        let reached = |to: Option<usize>| to.is_some_and(|to| to == from || graph_of(to));
        if c.inferred
            || c.generated
            || reached(own)
            || overrides.iter().any(|o| reached(pick(o, from, unit)))
        {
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
                    cond: self.guards(c),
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
            let narrowed = (dtor.recv_slot.as_deref())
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

/// Emit and count each graph pair once. A spawn or channel takes precedence over a call.
pub(super) fn edge_list(
    out: &[Vec<Site>],
    edge_ctxs: &FxHashMap<(usize, usize), Vec<EdgeContext>>,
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
    let mut edges: Vec<Edge> = Vec::with_capacity(per.iter().map(Vec::len).sum());
    edges.extend(per.into_iter().flatten());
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

/// The edges out of function `from` with its sites `list`, each graph pair once, as the first of
/// its sites comes.
fn edges_from(
    from: usize,
    list: &[Site],
    edge_ctxs: &FxHashMap<(usize, usize), Vec<EdgeContext>>,
    p: &Placed,
    c2: &tests_api::Found,
) -> Vec<Edge> {
    if !c2.graph(from) {
        return Vec::new();
    }
    // the sites by the function they reach, in their order: a run for each edge
    let mut order: Vec<usize> = (0..list.len()).filter(|&k| c2.graph(list[k].to)).collect();
    order.sort_unstable_by_key(|&k| (list[k].to, k));
    let mut runs: Vec<&[usize]> = (order.chunk_by(|&a, &b| list[a].to == list[b].to)).collect();
    runs.sort_unstable_by_key(|run| run[0]);
    (runs.into_iter())
        .map(|run| edge_of(from, list, run, edge_ctxs, p.ids))
        .collect()
}

/// The edge that `run`, all the sites in `list` that reach one function, make.
fn edge_of(
    from: usize,
    list: &[Site],
    run: &[usize],
    edge_ctxs: &FxHashMap<(usize, usize), Vec<EdgeContext>>,
    ids: &[String],
) -> Edge {
    let sites = || run.iter().map(|&k| &list[k]);
    let plain = |s: &&Site| s.kind == EdgeKind::Call && !s.inferred;
    let first = &list[run[0]];
    let s = if matches!(first.kind, EdgeKind::Call | EdgeKind::Dyn) {
        sites()
            .find(|s| matches!(s.kind, EdgeKind::Spawn | EdgeKind::Chan))
            .unwrap_or(first)
    } else {
        first
    };
    // a `call` written plainly somewhere is certain even when a template's dependent call to
    // the same function comes first (C3-2)
    let is_certain = s.kind == EdgeKind::Call && sites().any(|s| plain(&s));
    let inferred = s.inferred && !is_certain;
    let mut via = if is_certain { None } else { s.via.clone() };
    if s.kind == EdgeKind::Call && !inferred && via.is_none() {
        // the macro of the first place, the earliest site's of several there
        via = (sites().filter(plain))
            .filter_map(|s| {
                let pos = s.at.map_or((u32::MAX, u32::MAX), |a| (a.line, a.col));
                Some((pos, s.macro_name.as_deref()?))
            })
            .min_by_key(|&(pos, _)| pos)
            .map(|(_, name)| format!("macro:{name}"));
    }
    let mut placed: Vec<(CallSite, &[String])> = Vec::with_capacity(run.len());
    placed.extend(sites().filter_map(|s| {
        let a = s.at.filter(|a| a.line > 0)?;
        let site = CallSite {
            line: a.line,
            col: (a.col > 0).then_some(a.col),
            loop_depth: (s.loop_depth > 0).then_some(s.loop_depth),
            cond: None,
        };
        Some((site, s.cond.as_slice()))
    }));
    Edge {
        from: ids[from].clone(),
        to: ids[s.to].clone(),
        kind: s.kind,
        cond: shared_guards(sites().map(|s| s.cond.as_slice())),
        via,
        conf: inferred.then_some(Confidence::Inferred),
        ctx: edge_ctxs.get(&(from, s.to)).cloned(),
        sites: (!placed.is_empty()).then(|| merge_call_sites(placed)),
        candidates: None,
    }
}

/// Populates `Edge.candidates` on final `dyn` edges after context pruning (A4).
/// Each `dyn` edge with recorded call sites gets the minimum number of `dyn` edges sharing
/// `(from, site)` across its sites; edges without call sites omit `candidates`.
pub(super) fn populate_dyn_candidates(edges: &mut [Edge]) {
    let mut by_site: FxHashMap<(u32, Option<u32>), u32> = FxHashMap::default();
    // the `dyn` edges of one function follow each other (`edge_list`)
    for run in edges.chunk_by_mut(|a, b| a.from == b.from) {
        by_site.clear();
        for e in run.iter().filter(|e| e.kind == EdgeKind::Dyn) {
            for s in e.sites.iter().flatten() {
                *by_site.entry((s.line, s.col)).or_default() += 1;
            }
        }
        for e in run {
            let sites = e.sites.iter().flatten();
            let counts = sites.filter_map(|s| by_site.get(&(s.line, s.col)).copied());
            e.candidates = counts.min().filter(|_| e.kind == EdgeKind::Dyn);
        }
    }
}
