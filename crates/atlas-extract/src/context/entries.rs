use super::*;

/// Phase 6: computes per-test entry contexts for every Role::Test reaching a graph function with
/// surviving useful contexts. Any unconstrained path to an entry falls back to base `None`.
pub(super) fn compute_test_entry_contexts(
    eval: &ContextEval<'_>,
    discovered: &DiscoverResult,
    pruned: &PrunedTransitions,
    test_timing: &mut PhaseTiming,
) -> HashMap<(usize, usize), Vec<String>> {
    let defs = eval.input.ctx.defs;
    let start = Instant::now();
    let mut entry_states = 0;
    let mut test_entry_ctxs: HashMap<(usize, usize), Vec<String>> = HashMap::new();
    for (t, d) in defs.iter().enumerate() {
        if d.role != Role::Test {
            continue;
        }

        let entry_map = test_entries(eval, discovered, pruned, t, &mut entry_states);
        for (entry, maybe_set) in entry_map {
            if let Some(set) = maybe_set
                && !set.is_empty()
            {
                test_entry_ctxs.insert((t, entry), set.into_iter().collect());
            }
        }
    }

    *test_timing = PhaseTiming::new(
        "context.test_entries",
        start,
        &[("entryStates", entry_states)],
    );
    test_entry_ctxs
}

fn test_entries(
    eval: &ContextEval<'_>,
    discovered: &DiscoverResult,
    pruned: &PrunedTransitions,
    t: usize,
    entry_states: &mut usize,
) -> HashMap<usize, Option<BTreeSet<String>>> {
    let ContextInput {
        ctx,
        process_res,
        test_targets,
        ..
    } = *eval.input;
    let defs = ctx.defs;
    let helper_collapsed = &discovered.helper_collapsed;
    let PrunedTransitions {
        label_of,
        useful_by_fn,
        ..
    } = pruned;
    // `(entry_def) -> Option<BTreeSet<String>>` where `None` means unconstrained base state.
    let mut entry_map: HashMap<usize, Option<BTreeSet<String>>> = HashMap::new();
    let mut add_entry = |entry: usize, lbl: Option<String>| {
        let slot = entry_map
            .entry(entry)
            .or_insert_with(|| Some(BTreeSet::new()));
        match (slot, lbl) {
            (s, None) => *s = None,
            (Some(set), Some(l)) => {
                set.insert(l);
            }
            (None, _) => {}
        }
    };

    let mut visited: HashSet<(usize, Option<FnContext>)> = HashSet::new();
    let mut stack: Vec<(usize, Option<FnContext>)> = vec![(t, None)];
    visited.insert((t, None));

    while let Some((f, fc_opt)) = stack.pop() {
        *entry_states += 1;
        for &to in &test_targets[f] {
            match defs[to].role {
                Role::Test => {}
                Role::TestOnly => {
                    for next_fc in test_call_targets(eval, f, to, fc_opt.as_ref()) {
                        let bounded = next_fc.filter(|_| !helper_collapsed.contains(&to));
                        if visited.insert((to, bounded.clone())) {
                            stack.push((to, bounded));
                        }
                    }
                }
                Role::Graph => {
                    if !useful_by_fn.contains_key(&to) {
                        continue;
                    }

                    if process_res.exec_sites.contains(&(f, to)) {
                        add_entry(to, None);
                    } else {
                        for target_fc in test_call_targets(eval, f, to, fc_opt.as_ref()) {
                            let lbl = discovered
                                .lookup_ctx_idx(to, target_fc)
                                .and_then(|cidx| label_of.get(&(to, cidx)).cloned());
                            add_entry(to, lbl);
                        }
                    }
                }
            }
        }
    }

    entry_map
}

fn test_call_targets(
    eval: &ContextEval<'_>,
    f: usize,
    to: usize,
    fc: Option<&FnContext>,
) -> Vec<Option<FnContext>> {
    let IndexedEdges {
        test_calls,
        test_unconditional,
        ..
    } = eval.ix;
    if !test_unconditional.contains(&(f, to))
        && let Some(calls) = test_calls.get(&(f, to))
    {
        return eval.eval_direct_calls(f, to, calls, fc);
    }
    vec![None]
}
