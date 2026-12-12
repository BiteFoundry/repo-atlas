use super::*;

fn visit_contexts<'s>(
    start: &[u32],
    to: &[Node],
    edges: &[&'s Edge],
    mut intern_state: impl FnMut(Node, &'s str),
) {
    for (u, bounds) in start.windows(2).enumerate() {
        for a in bounds[0] as usize..bounds[1] as usize {
            let v = to[a];
            if let Some(rules) = edges[a].ctx.as_deref() {
                for r in rules {
                    if let Some(cf) = r.from.as_deref() {
                        intern_state(u as Node, cf);
                    }
                    if let Some(ct) = r.to.as_deref() {
                        intern_state(v, ct);
                    }
                }
            }
        }
    }
}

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
        let mut state_ctx: Vec<Option<&'s str>> = vec![None; n];
        let mut state_map: FxHashMap<(Node, &'s str), u32> = FxHashMap::default();
        let mut per_node: Vec<Vec<u32>> = (0..n).map(|i| vec![i as u32]).collect();
        visit_contexts(start, to, edges, |u, c| {
            state_map.entry((u, c)).or_insert_with(|| {
                let id = u32::try_from(state_node.len()).expect("fewer than 4 billion states");
                state_node.push(u);
                state_ctx.push(Some(c));
                per_node[u as usize].push(id);
                id
            });
        });
        let s_len = state_node.len();
        let mut ns_start = Vec::with_capacity(n + 1);
        let mut ns_list = Vec::with_capacity(s_len);
        for list in per_node {
            ns_start.push(ns_list.len() as u32);
            ns_list.extend(list);
        }
        ns_start.push(ns_list.len() as u32);

        let mut s_start = Vec::with_capacity(s_len + 1);
        let mut s_to = Vec::with_capacity(edges.len());
        let mut s_indirect = Vec::with_capacity(edges.len());
        let mut s_follow = Vec::with_capacity(edges.len());
        let mut s_edges = Vec::with_capacity(edges.len());
        let mut s_canon_arc = Vec::with_capacity(edges.len());
        let mut indeg = vec![0u32; s_len + 1];

        for st in 0..s_len {
            s_start.push(u32::try_from(s_to.len()).expect("fewer than 4 billion state arcs"));
            let u = state_node[st] as usize;
            let cur = state_ctx[st];
            for a in start[u] as usize..start[u + 1] as usize {
                let v = to[a];
                let e = edges[a];
                for next in e.step_ctx(cur) {
                    let vst = match next {
                        None => v,
                        Some(ct) => state_map[&(v, ct)],
                    };
                    s_to.push(vst);
                    s_indirect.push(indirect[a]);
                    s_follow.push(follow[a]);
                    s_edges.push(e);
                    s_canon_arc.push(a as u32);
                    indeg[vst as usize + 1] += 1;
                }
            }
        }
        s_start.push(s_to.len() as u32);
        for i in 0..s_len {
            indeg[i + 1] += indeg[i];
        }
        let s_rstart = indeg.clone();
        let mut fill = indeg;
        let sm = s_to.len();
        let mut s_rarc = vec![0u32; sm];
        let mut s_from = vec![0u32; sm];
        for st in 0..s_len {
            for a in s_start[st]..s_start[st + 1] {
                let t = s_to[a as usize] as usize;
                s_rarc[fill[t] as usize] = a;
                s_from[a as usize] = st as u32;
                fill[t] += 1;
            }
        }
        Some(CtxGraph {
            state_node,
            state_map,
            ns_start,
            ns_list,
            start: s_start,
            to: s_to,
            indirect: s_indirect,
            follow: s_follow,
            edges: s_edges,
            canon_arc: s_canon_arc,
            from: s_from,
            rstart: s_rstart,
            rarc: s_rarc,
        })
    }
}
