use super::*;

pub(super) fn drop_sites(
    drop_index: &DropIndex,
    mir: &[MirUnit],
    parsed_units: &[ParsedUnit],
    stats: &mut AnalysisStats,
) -> Vec<(usize, Site)> {
    let weight = |i: usize| mir[i].text.len();
    let has_drops = !drop_index.drop_impls.is_empty();
    let mut pairs = DropPairs::default();
    let crate_names: Vec<String> = mir
        .iter()
        .map(|u| u.target_name.replace('-', "_"))
        .collect();
    let nounwind = has_drops.then(|| {
        compute_nounwind_summary(
            parsed_units
                .iter()
                .zip(crate_names.iter())
                .map(|(unit, cname)| (Some(cname.as_str()), unit.2.as_slice())),
        )
    });
    let analyses = atlas_common::par::map(if has_drops { mir.len() } else { 0 }, weight, |i| {
        let cname = Some(crate_names[i].as_str());
        parsed_units[i]
            .2
            .iter()
            .map(|f| analyze_fn_drops_with(f, nounwind.as_ref(), cname))
            .collect::<Vec<_>>()
    });
    for ((target_key, _, fns), analyses) in parsed_units.iter().zip(analyses) {
        let Some((pkg_idx, target_idx)) = *target_key else {
            continue;
        };
        for (func, analysis) in fns.iter().zip(analyses) {
            pairs.record_function(drop_index, (pkg_idx, target_idx), func, &analysis, stats);
        }
    }
    pairs.into_sites(stats)
}

// Track per-(caller, callee) whether normal and/or unwind paths exist; preserve deterministic order.
#[derive(Default)]
struct DropPairs {
    pair_order: Vec<(usize, usize)>,
    pair_kinds: HashMap<(usize, usize), (bool, bool)>,
}

impl DropPairs {
    fn record(&mut self, caller_idx: usize, callee_idx: usize, path_kind: DropPathKind) {
        if callee_idx == caller_idx {
            return;
        }
        let pair = (caller_idx, callee_idx);
        let entry = self.pair_kinds.entry(pair).or_insert_with(|| {
            self.pair_order.push(pair);
            (false, false)
        });
        match path_kind {
            DropPathKind::NormalOnly => entry.0 = true,
            DropPathKind::UnwindOnly => entry.1 = true,
            DropPathKind::NormalAndUnwind => {
                entry.0 = true;
                entry.1 = true;
            }
        }
    }

    fn record_function(
        &mut self,
        drop_index: &DropIndex,
        (pkg_idx, target_idx): (usize, usize),
        func: &ParsedMirFn,
        analysis: &FnDropAnalysis,
        stats: &mut AnalysisStats,
    ) {
        stats.dead_drops_pruned += analysis.dead_drops.len();
        if analysis.live.is_empty() && analysis.live_projections.is_empty() {
            return;
        }
        let Some(caller_idx) = func.caller else {
            match func.caller_error {
                Some(CallerError::Ambiguous) => stats.ambiguous_callers += 1,
                Some(CallerError::ShortArity) => stats.unresolved_short_callers += 1,
                None => {}
            }
            return;
        };
        for drop in &analysis.live {
            // 1. Direct type's own `Drop` impl + recursively owned workspace struct fields.
            if let Some(owned) = drop_index
                .resolve_drop_owned_type(pkg_idx, target_idx, caller_idx, func, drop, stats)
            {
                self.record_owned(drop_index, caller_idx, &owned, drop.path_kind, stats);
            }
            // 2. Proven live `Vec<T>` contents and proven `Option`/`Result` variant inners.
            for (elem_ty, elem_path_kind) in drop
                .proven_vec_elems
                .iter()
                .chain(drop.proven_enum_inners.iter())
            {
                if let Some(elem_owned) =
                    drop_index.resolve_mir_owned_type(pkg_idx, target_idx, elem_ty, 0, false, stats)
                {
                    self.record_owned(drop_index, caller_idx, &elem_owned, *elem_path_kind, stats);
                }
            }
        }
        // 3. Concrete typed projection drops (`local_field`, `deref_field`, `variant_downcast`).
        for proj in &analysis.live_projections {
            if let Some(owned) =
                drop_index.resolve_mir_owned_type(pkg_idx, target_idx, &proj.ty, 0, false, stats)
            {
                self.record_owned(drop_index, caller_idx, &owned, proj.path_kind, stats);
            }
        }
    }

    fn record_owned(
        &mut self,
        drop_index: &DropIndex,
        caller_idx: usize,
        owned: &OwnedTy,
        path_kind: DropPathKind,
        stats: &mut AnalysisStats,
    ) {
        let mut callees = Vec::new();
        let mut visited = HashSet::new();
        drop_index.collect_drop_callees(owned, &mut visited, 0, stats, &mut callees);
        for callee_idx in callees {
            self.record(caller_idx, callee_idx, path_kind);
        }
    }

    fn into_sites(self, stats: &mut AnalysisStats) -> Vec<(usize, Site)> {
        let Self {
            pair_order,
            pair_kinds,
        } = self;
        let mut out = Vec::with_capacity(pair_order.len());
        for (from, to) in pair_order {
            let (has_normal, has_unwind) = pair_kinds[&(from, to)];
            stats.resolved_edges += 1;
            if has_normal {
                stats.normal_edges += 1;
            } else if has_unwind {
                stats.unwind_only_edges += 1;
            }
            out.push((
                from,
                Site {
                    to,
                    kind: EdgeKind::Call,
                    cond: None,
                    via: Some("implicit Drop".to_string()),
                    inferred: true,
                    site: None,
                },
            ));
        }
        out
    }
}
