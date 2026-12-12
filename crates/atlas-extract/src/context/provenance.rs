use super::*;

/// Discovers the part of the graph that needs binary provenance before creating contexts.
/// A program is a binary main's linked package set (when Cargo metadata tells them apart)
/// and the `dyn` impls whose concrete type that main never makes.
pub(super) fn build_binary_provenance<'a>(
    input: &ContextInput<'a>,
    edges: &[Edge],
    ix: &IndexedEdges<'a>,
    closures: Option<BinaryClosures<'a>>,
) -> Option<BinaryProvenance<'a>> {
    let ctx = input.ctx;
    let defs = ctx.defs;
    let IndexedEdges {
        id_to_def,
        has_dyn,
        main_cids,
        edge_by_kind,
        out_edges,
        ..
    } = ix;
    (!main_cids.is_empty())
        .then(|| {
            let linked = closures.map(|c| c.linked).unwrap_or_default();
            let mut unmade = if *has_dyn {
                unmade_impls(
                    ctx,
                    defs,
                    edges,
                    id_to_def,
                    out_edges,
                    |main, pkg| {
                        main_cids[&main].is_none_or(|cid| linked[usize::from(cid)].contains(pkg))
                    },
                    main_cids.keys().copied(),
                )
            } else {
                HashMap::new()
            };
            let of_main: Vec<_> = main_cids
                .iter()
                .map(|(&u, &cid)| (u, (cid, unmade.remove(&u).unwrap_or_default())))
                .collect();
            let mut programs: Vec<_> = of_main.iter().map(|(_, p)| p.clone()).collect();
            programs.sort();
            programs.dedup();
            let mut mains = HashMap::new();
            for (u, program) in &of_main {
                let pid = programs.binary_search(program).ok()?;
                mains.insert(*u, u16::try_from(pid).ok()?);
            }
            let mut reaches: HashSet<_> = edge_by_kind
                .iter()
                .filter(|&(&(u, v, kind), &ei)| {
                    let src = defs[u].sym.package.as_str();
                    let dst = defs[v].sym.package.as_str();
                    (!is_process_boundary(&edges[ei])
                        && src != dst
                        && linked
                            .iter()
                            .any(|set| set.contains(src) && !set.contains(dst)))
                        || (kind == EdgeKind::Dyn
                            && (linked.iter().any(|set| !set.contains(dst))
                                || programs.iter().any(|(_, unmade)| unmade.contains(&v))))
                })
                .map(|(&(u, _, _), _)| u)
                .collect();
            if reaches.is_empty() {
                return None;
            }
            let mut incoming: HashMap<usize, Vec<usize>> = HashMap::new();
            for &(u, v, _) in edge_by_kind.keys() {
                incoming.entry(v).or_default().push(u);
            }
            let mut stack: Vec<_> = reaches.iter().copied().collect();
            while let Some(v) = stack.pop() {
                for &u in incoming.get(&v).into_iter().flatten() {
                    if reaches.insert(u) {
                        stack.push(u);
                    }
                }
            }
            Some((programs, linked, reaches, mains))
        })
        .flatten()
}
