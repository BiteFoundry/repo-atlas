use crate::ctx::{Ctx, Site, SiteCond};
use crate::defs::{Def, Role};
use crate::report::BuildReport;
use crate::workspace::Workspace;
use crate::{Input, source, syntax};
use atlas_model::schema::{CallSite, Confidence, Crate, Edge, EdgeKind, Function, Hub, Repo};
use indexmap::IndexMap;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Fewest call sites for a hub, and the share of called functions above it at most.
const HUB_MIN: u64 = 5;
const HUB_SHARE: f64 = 0.02;

/// The places one edge is written, (line, column) -> the deepest loop nesting seen there.
type Places = BTreeMap<(u32, Option<u32>), Option<u32>>;

/// The number of call sites at which a function counts as a hub.
pub(super) fn hub_threshold(graph: &[usize], sites: &[u64]) -> u64 {
    let mut called: Vec<u64> = graph.iter().map(|&i| sites[i]).filter(|&n| n > 0).collect();
    called.sort_unstable_by(|a, b| b.cmp(a));
    let top = (((called.len() as f64) * HUB_SHARE) as usize).max(1);
    called
        .get(top - 1)
        .or(called.last())
        .copied()
        .unwrap_or(0)
        .max(HUB_MIN)
}

// names: `Type::method` or `function`; when several functions show the same name, the trait
// goes after a trait method and the module in front of anything else (`build::execute`)
pub(super) fn display_names(defs: &[Def], graph: &[usize]) -> Vec<String> {
    let mut names: Vec<String> = graph.iter().map(|&i| defs[i].sym.display()).collect();
    let mut seen_names: HashMap<&str, usize> = HashMap::new();
    for n in &names {
        *seen_names.entry(n.as_str()).or_default() += 1;
    }
    let shared: HashSet<String> = seen_names
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(n, _)| n.to_string())
        .collect();
    for (k, &i) in graph.iter().enumerate() {
        if !shared.contains(&names[k]) {
            continue;
        }
        let sym = &defs[i].sym;
        if let Some((_, Some(tr))) = sym.impl_of() {
            // `LineRange::from (From<Range<usize>>)`
            names[k] = format!("{} ({tr})", names[k]);
        } else if let Some(m) = sym.module() {
            names[k] = format!("{m}::{}", names[k]);
        }
    }
    names
}

pub(super) struct FunctionStats<'a> {
    pub graph: &'a [usize],
    pub names: &'a [String],
    pub sites: &'a [u64],
    pub threshold: u64,
}
/// Builds the function records of the graph functions: summary, doc, hub mark and body hash.
pub(super) fn build_functions(
    ctx: &Ctx,
    stats: FunctionStats,
    members: &HashSet<&str>,
    report: &mut BuildReport,
    serde_callbacks: &HashMap<usize, bool>,
) -> Vec<Function> {
    let FunctionStats {
        graph,
        names,
        sites,
        threshold,
    } = stats;
    let (ix, defs, ids) = (ctx.ix, ctx.defs, ctx.ids);
    let mut functions = Vec::with_capacity(graph.len());
    for (k, &i) in graph.iter().enumerate() {
        let d = &defs[i];
        // the doc comment rust-analyzer gives (`///`, `/** */`, `#[doc]`), else the body's `//!`
        let inner = source::inner_doc(&d.item.code);
        let comment = ix
            .symbols
            .get(&d.symbol)
            .and_then(|s| s.doc.as_deref())
            .or(inner.as_deref());
        let summary = comment.and_then(atlas_common::source::first_sentence);
        let doc = comment.and_then(atlas_common::source::first_paragraph);
        if summary.is_none() {
            report.summary_missing += 1;
        }
        let hub = (sites[i] >= threshold).then_some(Hub { callers: sites[i] });
        if hub.is_some() {
            report.hubs.push(ids[i].clone());
        }
        functions.push(Function {
            id: ids[i].clone(),
            symbol: Some(d.symbol.to_string()),
            krate: d.sym.package.clone(),
            name: names[k].clone(),
            file: ix.documents[d.doc].path.clone(),
            line: d.item.line,
            summary,
            keywords: None,
            doc,
            hash: atlas_model::hash::body_hash(&d.item.code),
            code: d.item.code.clone(),
            hub,
            note: None,
            lib_trait: ctx.impl_lib_trait(i, members).or_else(|| {
                serde_callbacks.get(&i).map(|&serialize| {
                    if serialize {
                        "serde::Serialize"
                    } else {
                        "serde::Deserialize"
                    }
                    .into()
                })
            }),
            end_line: Some(d.range.end.line + 1),
            unresolved_calls: None,
            indirect_calls: None,
            unindexed_calls: None,
            external_calls: None,
            meta: None,
            partial: None,
            sem_hash: None,
            sem_lines: None,
            dep_hash: None,
            signature: None,
            metrics: None,
        });
    }
    functions
}

/// Folds the call sites into one edge per (from, to, kind) between graph functions. Returns the edges and
/// how many edges come into each definition.
pub(super) fn build_edges(
    defs: &[Def],
    ids: &[String],
    graph: &[usize],
    out: &[Vec<Site>],
    report: &mut BuildReport,
) -> (Vec<Edge>, Vec<usize>) {
    let mut edges = Vec::new();
    let mut incoming = vec![0usize; defs.len()];
    for &i in graph {
        // per edge: its evidence, the guards its sites share, and the loop depth at each place
        let mut groups: IndexMap<(usize, EdgeKind), (&Site, SiteCond, Places)> = IndexMap::new();
        for site in &out[i] {
            if defs[site.to].role != Role::Graph {
                continue;
            }
            let (_, _, places) = groups
                .entry((site.to, site.kind))
                .and_modify(|(evidence, common, _)| {
                    common.retain(|guard| site.cond.iter().flatten().any(|g| guard == g));
                    if evidence.inferred && !site.inferred {
                        *evidence = site;
                    }
                })
                .or_insert_with(|| (site, site.cond.clone().unwrap_or_default(), Places::new()));
            if let Some(at) = &site.site {
                let depth = places.entry((at.line, at.col)).or_default();
                *depth = (*depth).max(at.loop_depth);
            }
        }
        for ((to, _), (s, common, places)) in groups {
            let sites = places
                .into_iter()
                .map(|((line, col), loop_depth)| CallSite {
                    line,
                    col,
                    loop_depth,
                    cond: None,
                });
            let sites: Vec<CallSite> = sites.collect();
            let conf = s.inferred.then_some(Confidence::Inferred);
            report.inferred_edges += usize::from(s.inferred);
            *report.edges.entry(s.kind.as_str().to_string()).or_default() += 1;
            incoming[to] += 1;
            edges.push(Edge {
                from: ids[i].clone(),
                to: ids[to].clone(),
                kind: s.kind,
                cond: (!common.is_empty()).then(|| {
                    syntax::clip(
                        common
                            .iter()
                            .map(|g| g.label.as_str())
                            .collect::<Vec<_>>()
                            .join(" && "),
                    )
                }),
                via: s.via.clone(),
                conf,
                ctx: None,
                sites: (!sites.is_empty()).then_some(sites),
                candidates: None,
            });
        }
    }
    (edges, incoming)
}

/// The crates that have a function in the graph.
pub(super) fn used_crates(ws: &Workspace, functions: &[Function]) -> Vec<Crate> {
    let used: HashSet<&str> = functions.iter().map(|f| f.krate.as_str()).collect();
    ws.packages
        .iter()
        .filter(|p| used.contains(p.name.as_str()))
        .map(|p| Crate {
            id: p.name.clone(),
            name: p.name.clone(),
        })
        .collect()
}

/// The repo record: the input's, with name, badge and version from the config where it sets them.
pub(super) fn repo_of(input: &Input) -> Repo {
    let cfg = input.config;
    let mut repo = input.repo.clone();
    if let Some(n) = &cfg.repo.name {
        repo.name = n.clone();
    }
    repo.badge = cfg.repo.badge.clone().or(repo.badge);
    repo.version = cfg.repo.version.clone().or(repo.version);
    repo
}
