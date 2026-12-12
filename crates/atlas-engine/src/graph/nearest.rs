use super::*;

impl<'s> Graph<'s> {
    /// Breadth-first against the edges from all `targets` at once. For each node: the fewest steps
    /// to any target, and the earliest target in list order among those that close. This equals
    /// running `bfs` from the node and taking the first target with the fewest steps.
    pub fn nearest(&self, targets: &[Node]) -> Nearest {
        let mut st = self.nearest_states(targets);
        let n = self.ids.len();
        st.hops.truncate(n);
        st.first.truncate(n);
        Nearest {
            hops: st.hops,
            first: st.first,
        }
    }

    /// Like [`Graph::nearest`], retaining specialized context states (`>= n`) for
    /// [`Graph::query_nearest`].
    pub fn nearest_states(&self, targets: &[Node]) -> NearestStates {
        match &self.ctx {
            Some(cg) => self.nearest_with_context(cg, targets),
            None => self.nearest_plain(targets),
        }
    }

    fn nearest_plain(&self, targets: &[Node]) -> NearestStates {
        let n = self.ids.len();
        let (mut hops, mut first) = (vec![u32::MAX; n], vec![u32::MAX; n]);
        let mut q = VecDeque::new();
        for (i, &t) in targets.iter().enumerate() {
            if hops[t as usize] == u32::MAX {
                hops[t as usize] = 0;
                first[t as usize] = i as u32;
                q.push_back(t);
            }
        }
        while let Some(u) = q.pop_front() {
            let (hu, fu) = (hops[u as usize], first[u as usize]);
            for p in self.callers_of(u) {
                let p = p as usize;
                if hops[p] == u32::MAX {
                    hops[p] = hu + 1;
                    first[p] = fu;
                    q.push_back(p as Node);
                } else if hops[p] == hu + 1 && fu < first[p] {
                    first[p] = fu;
                }
            }
        }
        NearestStates { hops, first }
    }

    fn nearest_with_context(&self, cg: &CtxGraph<'s>, targets: &[Node]) -> NearestStates {
        let s_len = cg.state_node.len();
        let (mut hops, mut first) = (vec![u32::MAX; s_len], vec![u32::MAX; s_len]);
        let mut q = VecDeque::new();
        for (i, &t) in targets.iter().enumerate() {
            for &st in cg.states_of(t) {
                if hops[st as usize] == u32::MAX {
                    hops[st as usize] = 0;
                    first[st as usize] = i as u32;
                    q.push_back(st);
                }
            }
        }
        while let Some(u) = q.pop_front() {
            let (hu, fu) = (hops[u as usize], first[u as usize]);
            for &a in cg.incoming(u) {
                if !cg.follow[a as usize] {
                    continue;
                }
                let p = cg.from[a as usize] as usize;
                if hops[p] == u32::MAX {
                    hops[p] = hu + 1;
                    first[p] = fu;
                    q.push_back(p as u32);
                } else if hops[p] == hu + 1 && fu < first[p] {
                    first[p] = fu;
                }
            }
        }
        NearestStates { hops, first }
    }

    /// Queries `(node, ctx)` in a `NearestStates` table. When `(node, c)` is not a materialized
    /// state in `CtxGraph` (e.g. a context that is blocked on every guarded outgoing edge of
    /// `node`), evaluates one forward step via `Edge::step_ctx(Some(c))` against `near`.
    pub fn query_nearest(
        &self,
        near: &NearestStates,
        node: Node,
        ctx: Option<&str>,
    ) -> Option<(u32, u32)> {
        let base = |n: Node| {
            let h = near.hops[n as usize];
            (h != u32::MAX).then(|| (h, near.first[n as usize]))
        };
        let (Some(c), Some(cg)) = (ctx, &self.ctx) else {
            return base(node);
        };
        if let Some(&st) = cg.state_map.get(&(node, c)) {
            let h = near.hops[st as usize];
            return (h != u32::MAX).then(|| (h, near.first[st as usize]));
        }
        if near.hops[node as usize] == 0 {
            return Some((0, near.first[node as usize]));
        }
        let mut best: Option<(u32, u32)> = None;
        for a in self.arcs(node) {
            if !self.follow[a] {
                continue;
            }
            let v = self.to[a];
            for next in self.edges[a].step_ctx(Some(c)) {
                let vst = match next {
                    None => v,
                    Some(ct) => cg.state_map.get(&(v, ct)).copied().unwrap_or(v),
                };
                let h = near.hops[vst as usize];
                if h != u32::MAX {
                    let cand = (h + 1, near.first[vst as usize]);
                    if best.is_none_or(|b| cand < b) {
                        best = Some(cand);
                    }
                }
            }
        }
        best
    }
}
