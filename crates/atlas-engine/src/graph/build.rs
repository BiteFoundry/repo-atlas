use super::*;

impl<'s> CtxGraph<'s> {
    pub(super) fn build(
        n: usize,
        start: &[u32],
        to: &[Node],
        indirect: &[bool],
        follow: &[bool],
        edges: &[&'s Edge],
    ) -> Option<Self> {
        if !edges.iter().any(|e| e.ctx.is_some()) {
            return None;
        }
        let mut state_node: Vec<Node> = (0..n).map(|i| i as Node).collect();
        let mut state_map: FxHashMap<(Node, &'s str), u32> = FxHashMap::default();
        let mut state = |u: Node, c: &'s str| {
            *state_map.entry((u, c)).or_insert_with(|| {
                let id = u32::try_from(state_node.len()).expect("fewer than 4 billion states");
                state_node.push(u);
                id
            })
        };
        // The rules of all arcs as states (NONE: without `from`), each once per arc.
        let mut rules: Vec<(u32, u32)> = Vec::new();
        let mut rule_start = Vec::with_capacity(edges.len() + 1);
        for u in 0..n {
            for a in start[u] as usize..start[u + 1] as usize {
                let first = rules.len();
                rule_start.push(first);
                for r in edges[a].ctx.iter().flatten() {
                    let from = r.from.as_deref().map_or(NONE, |c| state(u as Node, c));
                    let rule = (from, r.to.as_deref().map_or(to[a], |c| state(to[a], c)));
                    if !rules[first..].contains(&rule) {
                        rules.push(rule);
                    }
                }
            }
        }
        rule_start.push(rules.len());
        let s_len = state_node.len();
        let (ns_start, ns_list) = grouped(n, state_node.iter().copied());

        // (source state, target state, canonical arc) in canonical arc order, and for each arc what
        // `Edge::step_ctx` gives for each state of its source, in that order
        let mut arcs: Vec<(u32, u32, u32)> = Vec::with_capacity(edges.len());
        for u in 0..n {
            let states = &ns_list[ns_start[u] as usize..ns_start[u + 1] as usize];
            for a in start[u] as usize..start[u + 1] as usize {
                let (base, arc) = (u as u32, a as u32);
                if edges[a].ctx.is_none() {
                    arcs.extend(states.iter().map(|&st| (st, to[a], arc)));
                    continue;
                }
                let rules = &rules[rule_start[a]..rule_start[a + 1]];
                let specific = rules.iter().any(|r| r.0 != NONE);
                if rules.iter().all(|r| r.0 != NONE) {
                    arcs.push((base, to[a], arc));
                }
                for &(from, next) in rules {
                    if from != NONE {
                        arcs.push((from, next, arc));
                    } else if specific {
                        arcs.push((base, next, arc));
                    } else {
                        arcs.extend(states.iter().map(|&st| (st, next, arc)));
                    }
                }
            }
        }
        let (s_start, order) = grouped(s_len, arcs.iter().map(|a| a.0));
        let arcs: Vec<_> = order.into_iter().map(|i| arcs[i as usize]).collect();
        let s_to: Vec<u32> = arcs.iter().map(|a| a.1).collect();
        let (s_rstart, s_rarc) = grouped(s_len, s_to.iter().copied());
        Some(CtxGraph {
            state_node,
            state_map,
            ns_start,
            ns_list,
            start: s_start,
            to: s_to,
            indirect: arcs.iter().map(|a| indirect[a.2 as usize]).collect(),
            follow: arcs.iter().map(|a| follow[a.2 as usize]).collect(),
            edges: arcs.iter().map(|a| edges[a.2 as usize]).collect(),
            canon_arc: arcs.iter().map(|a| a.2).collect(),
            from: arcs.iter().map(|a| a.0).collect(),
            rstart: s_rstart,
            rarc: s_rarc,
        })
    }
}

/// The positions of `keys` (each less than `n`) by key, in order within a key: those of key k are
/// `list[start[k]..start[k + 1]]`.
fn grouped(n: usize, keys: impl ExactSizeIterator<Item = u32> + Clone) -> (Vec<u32>, Vec<u32>) {
    let mut start = vec![0u32; n + 1];
    let mut list = vec![0u32; keys.len()];
    u32::try_from(list.len()).expect("fewer than 4 billion state arcs");
    for k in keys.clone() {
        start[k as usize + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    for (i, k) in keys.enumerate() {
        list[fill[k as usize] as usize] = i as u32;
        fill[k as usize] += 1;
    }
    (start, list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every state's arcs are what `Edge::step_ctx` gives for its context, arc by arc.
    #[test]
    fn state_arcs_are_the_steps_of_each_state() {
        let rule = |from: Option<&str>, to: Option<&str>| match (from, to) {
            (None, None) => json!({}),
            (Some(f), None) => json!({"from": f}),
            (None, Some(t)) => json!({"to": t}),
            (Some(f), Some(t)) => json!({"from": f, "to": t}),
        };
        let any = [
            rule(None, Some("x")),
            rule(None, None),
            rule(None, Some("x")),
        ];
        let own = [
            rule(Some("x"), Some("y")),
            rule(Some("y"), None),
            rule(Some("x"), Some("x")),
            rule(Some("x"), Some("y")),
        ];
        let mixed = [rule(None, Some("y")), rule(Some("x"), Some("y"))];
        let lists = [
            None,
            Some(json!([])),
            Some(json!(any)),
            Some(json!(own)),
            Some(json!(mixed)),
        ];
        let mut edges: Vec<Edge> = Vec::new();
        let (mut start, mut to) = (vec![0u32], Vec::new());
        for u in 0..3u32 {
            for (i, ctx) in lists.iter().enumerate() {
                let v = (u + i as u32) % 3;
                let mut e = json!({"from": u.to_string(), "to": v.to_string(), "kind": "call"});
                if let Some(ctx) = ctx {
                    e["ctx"] = ctx.clone();
                }
                edges.push(serde_json::from_value(e).unwrap());
                to.push(v);
            }
            start.push(to.len() as u32);
        }
        let listed: Vec<&Edge> = edges.iter().collect();
        let flags = vec![true; to.len()];
        let g = CtxGraph::build(3, &start, &to, &flags, &flags, &listed).unwrap();
        assert_eq!(g.state_node.len(), 9);
        let mut ctx_of = vec![None; g.state_node.len()];
        for (&(u, c), &st) in &g.state_map {
            assert_eq!(g.state_node[st as usize], u);
            ctx_of[st as usize] = Some(c);
        }
        for (st, &u) in g.state_node.iter().enumerate() {
            let mut want = Vec::new();
            for a in start[u as usize]..start[u as usize + 1] {
                for next in edges[a as usize].step_ctx(ctx_of[st]) {
                    let v = to[a as usize];
                    want.push((a, next.map_or(v, |c| g.state_map[&(v, c)])));
                }
            }
            let got: Vec<_> = g
                .arcs(st as u32)
                .map(|i| (g.canon_arc[i], g.to[i]))
                .collect();
            assert_eq!(got, want, "{u} {:?}", ctx_of[st]);
            for i in g.arcs(st as u32) {
                assert_eq!(g.from[i], st as u32);
                assert!(g.incoming(g.to[i]).contains(&(i as u32)));
            }
            assert!(g.incoming(st as u32).is_sorted());
            assert!(g.states_of(u).contains(&(st as u32)) && g.states_of(u).is_sorted());
        }
    }
}
