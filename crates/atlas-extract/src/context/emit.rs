use super::*;

/// Phase 5: emits minimal `Edge.ctx` rules on each edge that introduces, forwards, or guards a
/// useful context.
pub(super) fn emit_edge_ctx_rules(
    input: &ContextInput<'_>,
    out_edges: &HashMap<usize, Vec<(usize, usize)>>,
    pruned: &PrunedTransitions,
    edges: &mut [Edge],
) {
    let graph = input.graph;
    let PrunedTransitions {
        label_of,
        useful_by_fn,
        base_trans,
        ctx_trans,
    } = pruned;
    // Helper: deduplicated target labels for a transition list, mapping pruned contexts to `None`.
    let resolve_targets = |v: usize, raw: &[Option<usize>]| -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        for t in raw {
            let lbl = t.and_then(|tv| label_of.get(&(v, tv)).cloned());
            if !out.contains(&lbl) {
                out.push(lbl);
            }
        }
        // If unconstrained `None` is reachable alongside specialized contexts on the same edge,
        // `None` subsumes specialized contexts.
        if out.iter().any(Option::is_none) {
            return vec![None];
        }
        out.sort();
        out
    };

    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        let u_useful = useful_by_fn.get(&u);
        for (slot, &(ei, v)) in outs.iter().enumerate() {
            let v_useful = useful_by_fn.contains_key(&v);
            if u_useful.is_none() && !v_useful {
                continue;
            }
            let base_targets = resolve_targets(v, &base_trans[ei]);

            let Some(u_ctxs) = u_useful else {
                // `u` has no useful contexts of its own; only emit if `u -> v` enters a useful
                // context of `v`.
                if base_targets == [None] {
                    continue;
                }
                edges[ei].ctx = Some(
                    base_targets
                        .into_iter()
                        .map(|to| EdgeContext { from: None, to })
                        .collect(),
                );
                continue;
            };

            // `u` has useful contexts: compute targets per context of `u`.
            let mut per_ctx: Vec<(&str, Vec<Option<String>>)> = Vec::new();
            for (cidx, lbl) in u_ctxs {
                let targets = ctx_trans
                    .get(&(u, *cidx))
                    .and_then(|l| l[slot].as_ref())
                    .map(|raw| resolve_targets(v, raw))
                    .unwrap_or_default(); // empty = blocked in this context
                per_ctx.push((lbl.as_str(), targets));
            }

            if let Some(rules) = context_rules(base_targets, per_ctx) {
                edges[ei].ctx = Some(rules);
            }
        }
    }
}

fn context_rules(
    base_targets: Vec<Option<String>>,
    per_ctx: Vec<(&str, Vec<Option<String>>)>,
) -> Option<Vec<EdgeContext>> {
    let all_unconstrained =
        base_targets == [None] && per_ctx.iter().all(|(_, ts)| ts.as_slice() == [None]);
    if all_unconstrained {
        return None;
    }

    // If every context of `u` (and base `None`) enters the exact same non-empty target
    // set on `v`, emit compact wildcard rules `{ from: None, to }`.
    if !base_targets.is_empty() && per_ctx.iter().all(|(_, ts)| *ts == base_targets) {
        return Some(
            base_targets
                .into_iter()
                .map(|to| EdgeContext { from: None, to })
                .collect(),
        );
    }

    let mut rules: Vec<EdgeContext> = Vec::new();
    // Emit base (`from: None`) rules only when `base_targets` introduces specialized
    // target contexts on `v` (when `base_targets == [None]`, `step_ctx(None)` already
    // defaults to `[None]` whenever all rules have `from: Some(_)`).
    if base_targets != [None] {
        for to in base_targets {
            rules.push(EdgeContext { from: None, to });
        }
    }
    for (lbl, targets) in per_ctx {
        for to in targets {
            rules.push(EdgeContext {
                from: Some(lbl.to_string()),
                to,
            });
        }
    }
    Some(rules)
}
