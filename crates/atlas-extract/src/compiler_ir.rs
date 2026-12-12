use crate::ctx::{Ctx, Site};
use crate::report::PhaseTiming;
use crate::traits::ImplsBySite;
use crate::{callable, implicit_drop};
use atlas_common::mono_ir;
use atlas_model::schema::EdgeKind;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Atlas includes outer attributes in the source range. LLVM records the fn token.
pub fn rust_debug_index<'a>(
    functions: impl IntoIterator<Item = (&'a str, u32, &'a str, &'a str)>,
) -> mono_ir::DebugIndex {
    mono_ir::DebugIndex::new(functions.into_iter().map(|(file, line, id, code)| {
        let offset = if code.trim_start().starts_with('#')
            && let Ok(item) = syn::parse_str::<syn::ImplItemFn>(code)
            && item.sig.ident.to_string().trim_start_matches("r#")
                == id
                    .rsplit("::")
                    .next()
                    .unwrap_or(id)
                    .trim_start_matches("r#")
        {
            item.sig.fn_token.span.start().line.saturating_sub(1) as u32
        } else {
            0
        };
        (file, line, id, code, offset)
    }))
}

fn track_impl_headers(index: &mut mono_ir::DebugIndex, ctx: &Ctx, by_def: &HashMap<usize, usize>) {
    for (doc, syntax) in ctx.syntax.iter().enumerate() {
        let file = &ctx.ix.documents[doc].path;
        for im in syntax.iter().flat_map(|s| &s.trait_impls) {
            for (at, name, _) in &im.methods {
                if let Some(&id) = ctx.def_at(doc, *at).and_then(|i| by_def.get(&i)) {
                    for line in im.range.start.line..=im.trait_at.line {
                        index.register_impl_header(file, line + 1, name, id);
                    }
                }
            }
        }
    }
}

pub(super) fn mono_sites(
    ctx: &Ctx,
    ir: &mono_ir::Input,
    narrowed: &mut ImplsBySite,
    timings: &mut Vec<PhaseTiming>,
) -> Option<(mono_ir::Scan, bool)> {
    let graph: Vec<_> = (0..ctx.defs.len()).filter(|&i| ctx.is_graph(i)).collect();
    let mut index = rust_debug_index(graph.iter().map(|&i| {
        let def = &ctx.defs[i];
        (
            ctx.ix.documents[def.doc].path.as_str(),
            def.item.line,
            ctx.ids[i].as_str(),
            def.item.code.as_str(),
        )
    }));
    let by_def: HashMap<_, _> = graph.iter().enumerate().map(|(n, &i)| (i, n)).collect();
    track_impl_headers(&mut index, ctx, &by_def);
    let caller = |doc, at| by_def.get(&ctx.enclosing(doc, at)?).copied();
    if ir.complete {
        index.track_trait_lines(
            narrowed
                .keys()
                .filter_map(|&(doc, at)| caller(doc, at).map(|from| (from, at.line + 1))),
        );
    }
    let scan = match mono_ir::scan_ir_files(&ir.workspace, &ir.files, &index) {
        Ok(scan) => scan,
        Err(err) => {
            eprintln!("LLVM IR: {err}");
            return None;
        }
    };
    let complete = ir.complete && scan.mapped_units() == ir.files.len();
    if complete {
        for (&(doc, at), site) in narrowed {
            let targets = &mut site.overrides;
            let Some(from) = caller(doc, at) else {
                continue;
            };
            let calls = scan
                .trait_calls((from, at.line + 1))
                .filter(|(dynamic, calls)| {
                    !dynamic
                        && targets
                            .iter()
                            .any(|to| by_def.get(to).is_some_and(|i| calls.contains(i)))
                });
            targets.retain(|to| {
                let id = &ctx.ids[*to];
                scan.unresolved_targets.contains(id)
                    || match calls {
                        Some((_, calls)) => by_def.get(to).is_some_and(|i| calls.contains(i)),
                        None => scan.vtable_targets.contains(id) || scan.mono_targets.contains(id),
                    }
            });
        }
    }
    timings.extend([
        PhaseTiming {
            phase: "mono_ir.parse",
            wall_ms: scan.parse_ms,
            work: BTreeMap::from([
                ("targetsCollected", ir.files.len()),
                ("targetsExpected", ir.expected_targets),
                ("workspaceUnits", scan.mapped_units()),
            ]),
        },
        PhaseTiming {
            phase: "mono_ir.contract",
            wall_ms: scan.contract_ms,
            work: BTreeMap::from([("pairs", scan.pairs.len())]),
        },
    ]);
    Some((scan, complete))
}

pub(super) fn add_mono_sites(
    ctx: &Ctx,
    outgoing: &mut [Vec<Site>],
    scan: mono_ir::Scan,
    exec: &callable::ExecEvidence,
    members: &HashSet<&str>,
) {
    let confirmed = |outgoing: &[Vec<Site>], from: usize, to: usize| {
        outgoing[from]
            .iter()
            .any(|site| matches!(site.kind, EdgeKind::Call | EdgeKind::Spawn) && site.to == to)
    };
    // A named function passed to a higher-order function already has an edge from its caller.
    let attributed: HashSet<_> = exec
        .hof_fn_args()
        .iter()
        .filter(|&&(caller, _, target)| confirmed(outgoing, caller, target))
        .map(|&(_, hof, target)| (hof, target))
        .collect();
    let by_id: HashMap<_, _> = ctx
        .ids
        .iter()
        .enumerate()
        .filter(|(i, _)| ctx.is_graph(*i))
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    for pair in scan.pairs {
        let (from, to) = (by_id[pair.from.as_str()], by_id[pair.to.as_str()]);
        if !attributed.contains(&(from, to)) && !confirmed(outgoing, from, to) {
            outgoing[from].push(Site {
                to,
                kind: EdgeKind::Call,
                cond: None,
                via: Some("mono".into()),
                inferred: true,
                site: None,
            });
        }
    }
    let registered = scan.registrations.into_iter().filter_map(|(from, to)| {
        let (from, to) = (by_id[from.as_str()], by_id[to.as_str()]);
        let trait_path = ctx.impl_lib_trait(to, members)?;
        let def = &ctx.defs[to];
        ctx.syntax[def.doc].as_ref()?.fn_sig_at(def.at)?;
        let site = Site {
            to,
            kind: EdgeKind::Dyn,
            cond: None,
            via: Some(format!("vtable as {trait_path}")),
            inferred: true,
            site: None,
        };
        Some((from, site))
    });
    implicit_drop::registered::append(registered.collect(), outgoing);
}
