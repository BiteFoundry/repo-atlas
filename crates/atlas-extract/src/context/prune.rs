use super::*;

/// Phases 3–4: evaluates per-context edge permissions and transitions, keeps the contexts that
/// reach a direct edge guard, and labels them. `None` when no context survives.
pub(super) fn collect_and_prune_transitions(
    eval: &ContextEval<'_>,
    discovered: &DiscoverResult,
    edges: &[Edge],
    start: Instant,
    transitions_timing: &mut PhaseTiming,
    prune_timing: &mut PhaseTiming,
) -> Option<PrunedTransitions> {
    let graph = eval.input.graph;
    let out_edges = &eval.ix.out_edges;
    let fn_contexts = &discovered.fn_contexts;
    // 3. Evaluate per-context edge permissions and transitions.
    // Index transitions by edge and collect incoming links for liveness.
    let mut useful = HashSet::<ContextKey>::new();
    let mut reverse = HashMap::<ContextKey, Vec<ContextKey>>::new();
    let mut ctx_trans = HashMap::new();
    let mut base_trans = vec![Vec::new(); edges.len()];
    let mut transitions = 0;

    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            base_trans[ei] = eval
                .eval_call_targets(edges, u, v, ei, None)
                .into_iter()
                .map(|t| discovered.lookup_ctx_idx(v, t))
                .collect();
        }

        let Some(list) = fn_contexts.get(&u) else {
            continue;
        };
        for (cidx, fc) in list.iter().enumerate() {
            let key = (u, cidx);
            let mut entries = Vec::with_capacity(outs.len());
            for &(ei, v) in outs {
                transitions += 1;
                if !eval.edge_allowed_in(edges, u, ei, fc) {
                    useful.insert(key);
                    entries.push(None);
                    continue;
                }
                let targets: Vec<_> = eval
                    .eval_call_targets(edges, u, v, ei, Some(fc))
                    .into_iter()
                    .map(|t| discovered.lookup_ctx_idx(v, t))
                    .collect();
                if targets.is_empty() {
                    useful.insert(key);
                }
                for &target in targets.iter().flatten() {
                    reverse.entry((v, target)).or_default().push(key);
                }
                entries.push(Some(targets));
            }
            ctx_trans.insert(key, entries);
        }
    }
    *transitions_timing = PhaseTiming::new(
        "context.transitions",
        start,
        &[("transitions", transitions + edges.len())],
    );

    propagate_useful(&mut useful, &reverse, prune_timing);
    if useful.is_empty() {
        return None;
    }

    let mut pruned = PrunedTransitions {
        label_of: HashMap::new(),
        useful_by_fn: HashMap::new(),
        base_trans,
        ctx_trans,
    };
    pruned.assign_labels(graph, fn_contexts, &useful);
    Some(pruned)
}

fn propagate_useful(
    useful: &mut HashSet<ContextKey>,
    reverse: &HashMap<ContextKey, Vec<ContextKey>>,
    prune_timing: &mut PhaseTiming,
) {
    // 4. Backward liveness: propagate from direct edge guards to their predecessors.
    let start = Instant::now();
    let mut queue: VecDeque<_> = useful.iter().copied().collect();
    let mut queue_pops = 0;
    while let Some(key) = queue.pop_front() {
        queue_pops += 1;
        for &pred in reverse.get(&key).into_iter().flatten() {
            if useful.insert(pred) {
                queue.push_back(pred);
            }
        }
    }

    *prune_timing = PhaseTiming::new(
        "context.prune",
        start,
        &[("contextSweeps", 0), ("queuePops", queue_pops)],
    );
}

impl PrunedTransitions {
    fn assign_labels(
        &mut self,
        graph: &[usize],
        fn_contexts: &HashMap<usize, Vec<FnContext>>,
        useful: &HashSet<ContextKey>,
    ) {
        let Self {
            label_of,
            useful_by_fn,
            ..
        } = self;
        // Assign compact deterministic context labels `"c0"`, `"c1"`, … per function for surviving
        // useful contexts.
        for &u in graph {
            let Some(list) = fn_contexts.get(&u) else {
                continue;
            };
            let mut next_no = 0usize;
            let mut kept = Vec::new();
            for cidx in 0..list.len() {
                if useful.contains(&(u, cidx)) {
                    let lbl = format!("c{next_no}");
                    next_no += 1;
                    label_of.insert((u, cidx), lbl.clone());
                    kept.push((cidx, lbl));
                }
            }
            if !kept.is_empty() {
                useful_by_fn.insert(u, kept);
            }
        }
    }
}
