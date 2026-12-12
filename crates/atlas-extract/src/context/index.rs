use super::*;

/// Drops edges from a binary main into packages it does not link, then (phase 1) indexes every
/// graph edge's underlying call/trait/channel sites and the direct calls of test/test-only
/// callers for test context seeding.
pub(super) fn prepare_and_index_edges<'a>(
    input: &ContextInput<'a>,
    edges: &mut Vec<Edge>,
) -> (IndexedEdges<'a>, Option<BinaryClosures<'a>>) {
    let ContextInput {
        ctx,
        graph,
        found,
        dyn_sites,
        ..
    } = *input;
    let (defs, ids) = (ctx.defs, ctx.ids);
    let id_to_def: HashMap<&str, usize> = graph.iter().map(|&i| (ids[i].as_str(), i)).collect();
    let has_dyn = edges.iter().any(|e| e.kind == EdgeKind::Dyn);
    let closures = ctx.ws.binary_closures();

    let main_cids = main_closures(input, closures.as_ref(), has_dyn);
    if let Some(c) = &closures {
        edges.retain(|edge| {
            let cid = id_to_def
                .get(edge.from.as_str())
                .and_then(|u| main_cids.get(u));
            match (cid, id_to_def.get(edge.to.as_str())) {
                (Some(Some(cid)), Some(&v)) => {
                    is_process_boundary(edge)
                        || c.linked[usize::from(*cid)].contains(defs[v].sym.package.as_str())
                }
                _ => true,
            }
        });
    }
    let chan_sites = &found.chan_sites;
    let edge_by_kind: HashMap<(usize, usize, EdgeKind), usize> = edges
        .iter()
        .enumerate()
        .filter_map(|(ei, e)| {
            Some((
                *id_to_def.get(e.from.as_str())?,
                *id_to_def.get(e.to.as_str())?,
                e.kind,
            ))
            .map(|pair| (pair, ei))
        })
        .collect();

    // 1. Index every graph edge's underlying call/trait/channel sites,
    //    and index test/test-only direct calls for test context seeding.
    let mut sources: Vec<EdgeSources<'_>> =
        (0..edges.len()).map(|_| EdgeSources::default()).collect();
    let dyn_by_pos: HashMap<(usize, Pos), usize> = dyn_sites
        .iter()
        .enumerate()
        .map(|(idx, s)| ((s.doc, s.at), idx))
        .collect();

    // Index channel send sites.
    for (ci, cs) in chan_sites.iter().enumerate() {
        if let Some(&ei) = edge_by_kind.get(&(cs.from, cs.to, EdgeKind::Chan)) {
            sources[ei].chan_sites.push(ci);
        }
    }

    // Outgoing edge indices per graph function def.
    let mut out_edges: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (ei, e) in edges.iter().enumerate() {
        if let (Some(&u), Some(&v)) = (id_to_def.get(e.from.as_str()), id_to_def.get(e.to.as_str()))
        {
            out_edges.entry(u).or_default().push((ei, v));
        }
    }
    let mut ix = IndexedEdges {
        id_to_def,
        has_dyn,
        main_cids,
        edge_by_kind,
        sources,
        test_calls: HashMap::new(),
        test_unconditional: HashSet::new(),
        out_edges,
    };

    ix.index_references(input, &dyn_by_pos);
    ix.mark_unconditional(input);
    (ix, closures)
}

fn main_closures(
    input: &ContextInput<'_>,
    closures: Option<&BinaryClosures<'_>>,
    has_dyn: bool,
) -> BTreeMap<usize, Option<u16>> {
    let ContextInput { ctx, graph, .. } = *input;
    let defs = ctx.defs;
    graph
        .iter()
        .copied()
        .filter_map(|u| {
            let d = &defs[u];
            if !d.symbol.ends_with(" main().") {
                return None;
            }
            let key = (
                d.sym.package.as_str(),
                ctx.ix.documents[d.doc].path.as_str(),
            );
            if let Some(c) = closures {
                return Some((u, Some(*c.bin_src.get(&key)?)));
            }
            if !has_dyn {
                return None;
            }
            let pkg = ctx.ws.packages.iter().find(|p| p.name == key.0)?;
            pkg.targets
                .iter()
                .any(|t| t.src_path == key.1 && t.kind.iter().any(|k| k == "bin"))
                .then_some((u, None))
        })
        .collect()
}

impl<'a> IndexedEdges<'a> {
    fn index_references(
        &mut self,
        input: &ContextInput<'a>,
        dyn_by_pos: &HashMap<(usize, Pos), usize>,
    ) {
        let ContextInput {
            ctx,
            skip_doc,
            exec,
            found,
            ..
        } = *input;
        let defs = ctx.defs;
        let Self {
            test_calls,
            test_unconditional,
            sources,
            edge_by_kind,
            ..
        } = self;
        // Index trait sites (both overrides and default trait method calls) and direct calls.
        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let syn = ctx.syntax[di].as_ref();
            for r in &d.refs {
                let Some(from) = ctx.enclosing(di, r.at) else {
                    continue;
                };
                if ctx.in_local_const_init(di, r.at, from) {
                    continue;
                }
                if !exec.is_executed(di, r.at) {
                    continue;
                }
                if !ctx.is_graph(from) {
                    if let Some(to) = ctx.resolve(&r.symbol, di, r.at)
                        && (to != from || exec.has_syntax(di))
                        && defs[to].role != Role::Test
                    {
                        if let Some(call) = syn.and_then(|s| {
                            let k = s.calls.partition_point(|c| c.at < r.at);
                            s.calls.get(k).filter(|c| c.at == r.at)
                        }) {
                            test_calls.entry((from, to)).or_default().push((di, call));
                        } else {
                            test_unconditional.insert((from, to));
                        }
                    }
                    continue;
                }

                if !found.skip.contains(&(di, r.at)) {
                    index_graph_ref(
                        input,
                        edge_by_kind,
                        sources,
                        from,
                        di,
                        r,
                        dyn_by_pos.get(&(di, r.at)).copied(),
                    );
                }
            }
        }
    }

    fn mark_unconditional(&mut self, input: &ContextInput<'a>) {
        let out = input.out;
        let defs = input.ctx.defs;
        let Self {
            test_calls,
            test_unconditional,
            sources,
            ..
        } = self;
        // Mark any test/test-only -> callee pair with an inferred non-process site or an uncovered
        // direct site as unconditional (conservative).
        for (from, sites) in out.iter().enumerate() {
            if defs[from].role == Role::Graph {
                continue;
            }

            let by_to = test_site_kinds(defs, sites);
            for (to, (has_direct, has_other_inferred)) in by_to {
                if has_other_inferred || (has_direct && !test_calls.contains_key(&(from, to))) {
                    test_unconditional.insert((from, to));
                }
            }
        }

        // Any edge that has neither trait sites nor channel sites (e.g. `?` conversion, callback,
        // const-init, HTTP/gRPC) is unconditional.
        for src in sources {
            if src.trait_sites.is_empty() && src.chan_sites.is_empty() {
                src.has_unconditional = true;
            }
        }
    }
}

fn test_site_kinds(defs: &[Def], sites: &[Site]) -> HashMap<usize, (bool, bool)> {
    let mut by_to: HashMap<usize, (bool, bool)> = HashMap::new();
    for s in sites {
        if defs[s.to].role == Role::Test {
            continue;
        }
        let is_proc = s.kind == EdgeKind::Spawn
            && s.inferred
            && s.via.as_deref().is_some_and(|v| v.starts_with("bin:"));
        let entry = by_to.entry(s.to).or_insert((false, false));
        if !s.inferred {
            entry.0 = true;
        } else if !is_proc {
            entry.1 = true;
        }
    }
    by_to
}

fn index_graph_ref<'a>(
    input: &ContextInput<'a>,
    edge_by_kind: &HashMap<(usize, usize, EdgeKind), usize>,
    sources: &mut [EdgeSources<'a>],
    from: usize,
    di: usize,
    r: &crate::index::Ref,
    dyn_site: Option<usize>,
) {
    let ContextInput {
        ctx,
        exec,
        found,
        dyn_sites,
        ..
    } = *input;
    let syn = ctx.syntax[di].as_ref();
    let direct_kind =
        if exec.is_spawned(di, r.at) || found.spawn[di].iter().any(|range| range.contains(r.at)) {
            EdgeKind::Spawn
        } else {
            EdgeKind::Call
        };
    if let Some(ds_idx) = dyn_site {
        if let Some(def_to) = ctx
            .resolve(&r.symbol, di, r.at)
            .filter(|&i| ctx.is_graph(i))
            && let Some(&ei) = edge_by_kind.get(&(from, def_to, direct_kind))
        {
            sources[ei].trait_sites.push((ds_idx, true));
        }
        for &imp in &dyn_sites[ds_idx].impls {
            if let Some(&ei) = edge_by_kind.get(&(from, imp, EdgeKind::Dyn)) {
                sources[ei].trait_sites.push((ds_idx, false));
            }
        }
        return;
    }
    if let Some(to) = ctx
        .resolve(&r.symbol, di, r.at)
        .filter(|&i| ctx.is_graph(i))
        && (to != from || exec.has_syntax(di))
        && let Some(&ei) = edge_by_kind.get(&(from, to, direct_kind))
    {
        sources[ei].has_unconditional = true;
        if let Some(call) = syn.and_then(|s| {
            let k = s.calls.partition_point(|c| c.at < r.at);
            s.calls.get(k).filter(|c| c.at == r.at)
        }) {
            sources[ei].direct_calls.push((di, call));
        }
    }
}
