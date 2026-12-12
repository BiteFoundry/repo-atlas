use super::*;

impl<'s> Reach<'s> {
    fn state_of(&self, n: Node) -> Option<u32> {
        match &self.ctx {
            None => self.steps.get(n as usize).filter(|s| s.d > 0).map(|_| n),
            Some(c) => c
                .best_state
                .get(n as usize)
                .copied()
                .filter(|&st| st != NONE),
        }
    }

    fn node_of(&self, st: u32) -> Node {
        match &self.ctx {
            None => st,
            Some(c) => c.state_node[st as usize],
        }
    }

    pub fn get(&self, n: Node) -> Option<Step<'s>> {
        let st = self.state_of(n)?;
        let s = self.steps.get(st as usize).filter(|s| s.d > 0)?;
        Some(Step {
            d: s.d,
            ind: s.ind,
            prev: (s.prev != NONE).then(|| self.node_of(s.prev)),
            edge: s.edge,
        })
    }

    /// Reached canonical nodes, first reached first. The start comes first.
    pub fn order(&self) -> &[Node] {
        &self.order
    }

    pub fn has(&self, n: Node) -> bool {
        self.state_of(n).is_some()
    }

    /// Nodes and edges from the start to `n`, like `chainOf` in viewer/src/engine.ts.
    pub fn chain(&self, n: Node) -> (Vec<Node>, Vec<&'s Edge>) {
        let (mut ids, mut edges) = (Vec::new(), Vec::new());
        let Some(mut cur) = self.state_of(n) else {
            return (ids, edges);
        };
        while let Some(s) = self.steps.get(cur as usize).filter(|s| s.d > 0) {
            ids.push(self.node_of(cur));
            edges.extend(s.edge);
            if s.prev == NONE {
                break;
            }
            cur = s.prev;
        }
        ids.reverse();
        edges.reverse();
        (ids, edges)
    }

    /// Number of indirect outgoing edges leaving reached states of this search (deduplicated per
    /// canonical edge), for the command summary header.
    pub fn active_indirect_count(&self, g: &Graph<'s>) -> usize {
        let Some(cg) = &g.ctx else {
            return self
                .order
                .iter()
                .map(|&n| g.out(n).filter(|(_, e)| e.kind.is_indirect()).count())
                .sum();
        };
        let mut seen = vec![false; g.edges.len()];
        let mut count = 0;
        for (st, slot) in self.steps.iter().enumerate() {
            if slot.d == 0 {
                continue;
            }
            for a in cg.arcs(st as u32) {
                let ca = cg.canon_arc[a] as usize;
                if cg.indirect[a] && !std::mem::replace(&mut seen[ca], true) {
                    count += 1;
                }
            }
        }
        count
    }
}

impl<'s> Graph<'s> {
    /// Every node that reaches `target` (the target included) over the edges searches follow.
    pub fn reaches(&self, target: Node) -> Vec<bool> {
        let mut st = self.reaches_states(target);
        st.seen.truncate(self.ids.len());
        st.seen
    }

    /// Like [`Graph::reaches`], retaining specialized context states (`>= n`) for
    /// [`Graph::query_reaches`].
    pub fn reaches_states(&self, target: Node) -> ReachesStates {
        let Some(cg) = &self.ctx else {
            let mut seen = vec![false; self.ids.len()];
            seen[target as usize] = true;
            let mut stack = vec![target];
            while let Some(u) = stack.pop() {
                for &a in self.incoming(u) {
                    let p = self.from[a as usize] as usize;
                    if self.follow[a as usize] && !std::mem::replace(&mut seen[p], true) {
                        stack.push(p as Node);
                    }
                }
            }
            return ReachesStates { target, seen };
        };
        let mut seen = vec![false; cg.state_node.len()];
        let mut stack: Vec<u32> = Vec::new();
        for &st in cg.states_of(target) {
            if !std::mem::replace(&mut seen[st as usize], true) {
                stack.push(st);
            }
        }
        while let Some(u) = stack.pop() {
            for &a in cg.incoming(u) {
                let p = cg.from[a as usize] as usize;
                if cg.follow[a as usize] && !std::mem::replace(&mut seen[p], true) {
                    stack.push(p as u32);
                }
            }
        }
        ReachesStates { target, seen }
    }

    /// Queries whether `(node, ctx)` reaches `r.target`.
    pub fn query_reaches(&self, r: &ReachesStates, node: Node, ctx: Option<&str>) -> bool {
        let (Some(c), Some(cg)) = (ctx, &self.ctx) else {
            return r.seen[node as usize];
        };
        if let Some(&st) = cg.state_map.get(&(node, c)) {
            return r.seen[st as usize];
        }
        if node == r.target {
            return true;
        }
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
                if r.seen[vst as usize] {
                    return true;
                }
            }
        }
        false
    }

    /// Every node some start reaches (the starts included) over the edges searches follow.
    pub fn reached_from(&self, starts: &[Node]) -> Vec<bool> {
        let Some(cg) = &self.ctx else {
            let mut seen = vec![false; self.ids.len()];
            let mut stack: Vec<Node> = Vec::new();
            for &s in starts {
                if !std::mem::replace(&mut seen[s as usize], true) {
                    stack.push(s);
                }
            }
            while let Some(u) = stack.pop() {
                for a in self.arcs(u) {
                    let v = self.to[a];
                    if self.follow[a] && !std::mem::replace(&mut seen[v as usize], true) {
                        stack.push(v);
                    }
                }
            }
            return seen;
        };
        let mut seen_st = vec![false; cg.state_node.len()];
        let mut seen_node = vec![false; self.ids.len()];
        let mut stack: Vec<u32> = Vec::new();
        for &s in starts {
            if !std::mem::replace(&mut seen_st[s as usize], true) {
                seen_node[s as usize] = true;
                stack.push(s);
            }
        }
        while let Some(u) = stack.pop() {
            for a in cg.arcs(u) {
                let v = cg.to[a];
                if cg.follow[a] && !std::mem::replace(&mut seen_st[v as usize], true) {
                    seen_node[cg.state_node[v as usize] as usize] = true;
                    stack.push(v);
                }
            }
        }
        seen_node
    }

    /// Every canonical node reachable from `start` over all listed edges (removed ones included),
    /// depth first, respecting call contexts.
    pub fn reach_all_nodes(&self, start: Node) -> Vec<Node> {
        let Some(cg) = &self.ctx else {
            let mut mark = vec![false; self.ids.len()];
            mark[start as usize] = true;
            let (mut seen, mut stack) = (vec![start], vec![start]);
            while let Some(u) = stack.pop() {
                for (v, _) in self.out(u) {
                    if !std::mem::replace(&mut mark[v as usize], true) {
                        seen.push(v);
                        stack.push(v);
                    }
                }
            }
            return seen;
        };
        let mut mark_st = vec![false; cg.state_node.len()];
        let mut mark_node = vec![false; self.ids.len()];
        mark_st[start as usize] = true;
        mark_node[start as usize] = true;
        let (mut seen, mut stack) = (vec![start], vec![start]);
        while let Some(u) = stack.pop() {
            for a in cg.arcs(u) {
                let v = cg.to[a];
                if !std::mem::replace(&mut mark_st[v as usize], true) {
                    let cn = cg.state_node[v as usize];
                    if !std::mem::replace(&mut mark_node[cn as usize], true) {
                        seen.push(cn);
                    }
                    stack.push(v);
                }
            }
        }
        seen
    }

    /// Breadth-first over all listed edges (removed ones included) from `root`, respecting call
    /// contexts. Returns `(min_hops_per_node, function_bfs_order, active_edges)` where
    /// `active_edges` (present when context rules exist) holds the `Edge` pointers active from at
    /// least one reached function state.
    pub(crate) fn scene_reach(
        &self,
        root: Node,
    ) -> (
        Vec<u32>,
        Vec<Node>,
        Option<atlas_model::fx::FxHashSet<usize>>,
    ) {
        let Some(cg) = &self.ctx else {
            let mut hops = vec![0u32; self.ids.len()];
            let mut bfs_order = Vec::new();
            let mut queue = VecDeque::from([root]);
            hops[root as usize] = 1;
            while let Some(u) = queue.pop_front() {
                if !self.is_function(u) {
                    continue;
                }
                bfs_order.push(u);
                let h = hops[u as usize];
                for (v, _) in self.out(u) {
                    if hops[v as usize] == 0 {
                        hops[v as usize] = h + 1;
                        queue.push_back(v);
                    }
                }
            }
            return (hops, bfs_order, None);
        };
        let mut hops_st = vec![0u32; cg.state_node.len()];
        let mut hops_node = vec![0u32; self.ids.len()];
        let mut bfs_order = Vec::new();
        let mut active_edges = atlas_model::fx::FxHashSet::default();
        let mut queue = VecDeque::from([root]);
        hops_st[root as usize] = 1;
        hops_node[root as usize] = 1;
        while let Some(u) = queue.pop_front() {
            let un = cg.state_node[u as usize];
            if !self.is_function(un) {
                continue;
            }
            if hops_node[un as usize] == hops_st[u as usize] && !bfs_order.contains(&un) {
                bfs_order.push(un);
            }
            let h = hops_st[u as usize];
            for a in cg.arcs(u) {
                active_edges.insert(std::ptr::from_ref(cg.edges[a]) as usize);
                let v = cg.to[a];
                if hops_st[v as usize] == 0 {
                    hops_st[v as usize] = h + 1;
                    let vn = cg.state_node[v as usize];
                    if hops_node[vn as usize] == 0 {
                        hops_node[vn as usize] = h + 1;
                    }
                    queue.push_back(v);
                }
            }
        }
        (hops_node, bfs_order, Some(active_edges))
    }
}
