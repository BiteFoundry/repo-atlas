use super::*;
use crate::tests_for::{Start, UnmatCache};
use atlas_model::fx::FxHashSet;

impl NearestStates {
    pub(crate) fn has(&self, state: u32) -> bool {
        self.hops[state as usize] != NONE
    }
}

impl Graph<'_> {
    pub(crate) fn state_count(&self) -> usize {
        self.ctx
            .as_ref()
            .map_or(self.len(), |cg| cg.state_node.len())
    }

    pub(crate) fn test_start<'a>(
        &self,
        node: Node,
        ctx: &'a str,
        cache: &mut UnmatCache<'a>,
    ) -> Start<'a> {
        let Some(cg) = &self.ctx else {
            return Start::State(node);
        };
        if let Some(&st) = cg.state_map.get(&(node, ctx)) {
            return Start::State(st);
        }
        cache
            .entry((node, ctx))
            .or_insert_with(|| self.unmat_next_states(cg, node, ctx));
        Start::Unmaterialized(node, ctx)
    }

    // As in query_nearest, only the first step can lack a state. Deduplicate across
    // all outgoing edges in one pass, including edges with many output contexts.
    fn unmat_next_states(&self, cg: &CtxGraph<'_>, node: Node, ctx: &str) -> Vec<u32> {
        #[cfg(test)]
        crate::tests_for::tests::BUILDS.update(|n| n + 1);
        let mut next = FxHashSet::default();
        for a in self.arcs(node).filter(|&a| self.follow[a]) {
            let v = self.to[a];
            let Some(rules) = &self.edges[a].ctx else {
                next.insert(v);
                continue;
            };
            let any = rules.iter().all(|r| r.from.is_none());
            for r in rules {
                if any || r.from.as_deref() == Some(ctx) {
                    next.insert(r.to.as_deref().map_or(v, |c| cg.state_map[&(v, c)]));
                }
            }
        }
        next.into_iter().collect()
    }

    /// Edges into and out of `n`, followed or not.
    pub(crate) fn degrees(&self, n: Node) -> (u32, u32) {
        (self.incoming(n).len() as u32, self.arcs(n).len() as u32)
    }

    /// For each target, the weights of the sources that reach it added up. One search is for 64
    /// sources, each a bit of the marks. Reaching several states of a node still adds the source's
    /// weight only once. `proceed` is asked once for each source, before the search it is part of.
    pub(crate) fn counts_from_starts<'a, I: Iterator<Item = Start<'a>>>(
        &self,
        targets: &[Node],
        sources: impl Iterator<Item = (usize, I)>,
        cache: &UnmatCache<'a>,
        mut proceed: impl FnMut() -> bool,
    ) -> Option<Vec<usize>> {
        let mut counts = vec![0; targets.len()];
        let mut marks = Marks {
            seen: vec![0; self.state_count()],
            fresh: vec![0; self.state_count()],
            queue: VecDeque::new(),
        };
        let mut reached = vec![0u64; self.len()];
        let mut sources = sources.peekable();
        while sources.peek().is_some() {
            marks.seen.fill(0);
            reached.fill(0);
            let (mut weights, mut single) = ([0; 64], 0u64);
            for (bit, (weight, starts)) in sources.by_ref().take(64).enumerate() {
                if !proceed() {
                    return None;
                }
                weights[bit] = weight;
                single |= u64::from(weight == 1) << bit;
                for start in starts {
                    match start {
                        Start::State(st) => marks.add(st, 1 << bit),
                        Start::Unmaterialized(n, c) => {
                            // Zero hops reaches the entry without enabling its unconstrained arcs.
                            reached[n as usize] |= 1 << bit;
                            for &st in &cache[&(n, c)] {
                                marks.add(st, 1 << bit);
                            }
                        }
                    }
                }
            }
            while let Some((st, bits)) = marks.next() {
                if let Some(cg) = &self.ctx {
                    reached[cg.state_node[st as usize] as usize] |= bits;
                    for a in cg.arcs(st).filter(|&a| cg.follow[a]) {
                        marks.add(cg.to[a], bits);
                    }
                } else {
                    reached[st as usize] |= bits;
                    for a in self.arcs(st).filter(|&a| self.follow[a]) {
                        marks.add(self.to[a], bits);
                    }
                }
            }
            for (&n, count) in targets.iter().zip(&mut counts) {
                let bits = reached[n as usize];
                *count += (bits & single).count_ones() as usize;
                let mut heavy = bits & !single;
                while heavy != 0 {
                    *count += weights[heavy.trailing_zeros() as usize];
                    heavy &= heavy - 1;
                }
            }
        }
        Some(counts)
    }

    pub(crate) fn forward_from_starts<'a>(
        &self,
        starts: impl Iterator<Item = Start<'a>>,
        cache: &UnmatCache<'a>,
        seen: &mut [usize],
        reached: &mut [usize],
        generation: usize,
    ) {
        let mut queue = VecDeque::new();
        let mut enqueue = |st: u32, q: &mut VecDeque<u32>| {
            if seen[st as usize] != generation {
                seen[st as usize] = generation;
                q.push_back(st);
            }
        };
        let mut expanded = FxHashSet::default();
        for start in starts {
            match start {
                Start::State(st) => enqueue(st, &mut queue),
                Start::Unmaterialized(n, c) => {
                    // Zero hops reaches the entry without enabling its unconstrained arcs.
                    reached[n as usize] = generation;
                    if expanded.insert((n, c)) {
                        for &st in &cache[&(n, c)] {
                            enqueue(st, &mut queue);
                        }
                    }
                }
            }
        }
        while let Some(st) = queue.pop_front() {
            if let Some(cg) = &self.ctx {
                reached[cg.state_node[st as usize] as usize] = generation;
                for a in cg.arcs(st).filter(|&a| cg.follow[a]) {
                    enqueue(cg.to[a], &mut queue);
                }
            } else {
                reached[st as usize] = generation;
                for a in self.arcs(st).filter(|&a| self.follow[a]) {
                    enqueue(self.to[a], &mut queue);
                }
            }
        }
    }
}

/// The sources, one bit each, that reached each state in a search for up to 64 of them.
struct Marks {
    seen: Vec<u64>,
    /// Those of `seen` that the state has not passed on yet; not 0 for the states in `queue`.
    fresh: Vec<u64>,
    queue: VecDeque<u32>,
}

impl Marks {
    fn add(&mut self, st: u32, bits: u64) {
        let i = st as usize;
        let new = bits & !self.seen[i];
        if new != 0 {
            self.seen[i] |= new;
            if self.fresh[i] == 0 {
                self.queue.push_back(st);
            }
            self.fresh[i] |= new;
        }
    }

    fn next(&mut self) -> Option<(u32, u64)> {
        let st = self.queue.pop_front()?;
        Some((st, std::mem::take(&mut self.fresh[st as usize])))
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::View;
    use atlas_model::Atlas;
    use serde_json::json;

    /// More than two batches of commands, some with the same handler, on graphs with cycles, hidden
    /// edges and (every second one) contexts: each count is what a search for one source gives.
    #[test]
    fn counts_of_64_sources_at_a_time_are_those_of_one_at_a_time() {
        const N: usize = 180;
        let mut x = 1u64;
        let mut rand = |n: usize| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (x >> 33) as usize % n
        };
        for round in 0..6 {
            let functions: Vec<_> = (0..N)
                .map(|i| {
                    json!({"id": i.to_string(), "crate": "t", "name": "f", "file": "a.rs",
                        "line": 1, "code": "", "hash": "0"})
                })
                .collect();
            let edges: Vec<_> = (0..N + 40 * round)
                .map(|_| {
                    let kind = if rand(9) == 0 { "chan" } else { "call" };
                    let mut e = json!({"from": rand(N).to_string(), "to": rand(N).to_string(),
                        "kind": kind});
                    if round % 2 == 1 && rand(3) == 0 {
                        let c = |i: usize| ["x", "y", "z"].get(i).copied();
                        let rules = (0..1 + rand(3)).map(|_| {
                            let mut rule = json!({});
                            for key in ["from", "to"] {
                                if let Some(c) = c(rand(4)) {
                                    rule[key] = json!(c);
                                }
                            }
                            rule
                        });
                        e["ctx"] = rules.collect();
                    }
                    e
                })
                .collect();
            let commands: Vec<_> = (0..190)
                .map(|i| {
                    json!({"id": i.to_string(), "group": "g", "verb": "v", "label": "l",
                        "root": rand(N + 5).to_string()})
                })
                .collect();
            let atlas = Atlas::from_value(json!({
                "schema": atlas_model::SCHEMA, "repo": {"name": "t"},
                "crates": [{"id": "t", "name": "t"}],
                "base": {"commit": {"sha": "0"}, "functions": functions, "edges": edges,
                    "commands": commands},
            }))
            .unwrap();
            let snapshot = atlas_model::History::new(&atlas).snapshot(0);
            let view = View::with_hidden(snapshot, |e| e.kind.is_indirect());
            let g = &view.graph;
            assert_eq!(g.ctx.is_some(), round % 2 == 1);
            let nodes: Vec<Node> = (0..g.len() as Node).collect();
            let mut want = vec![0; nodes.len()];
            for c in &view.snapshot.commands {
                if let Some(root) = g.node(&c.root) {
                    let reached = g.reached_from(&[root]);
                    want.iter_mut()
                        .zip(reached)
                        .for_each(|(n, r)| *n += usize::from(r));
                }
            }
            let mut asked = 0;
            let mut ask = || {
                asked += 1;
                true
            };
            assert_eq!(
                view.command_counts_while(&nodes, &mut ask).as_ref(),
                Some(&want)
            );
            assert!((65..=190).contains(&asked), "{asked}");
            // the search from the targets
            let few = view.command_counts_while(&nodes[..9], || true);
            assert_eq!(few.unwrap(), want[..9]);
            for &n in &nodes {
                assert_eq!(view.kinship(g.id(n)).len(), want[n as usize]);
                assert_eq!(view.command_count_for(g.id(n)), want[n as usize]);
            }
            let mut left = 70;
            let stop = || {
                left -= 1;
                left > 0
            };
            assert_eq!(view.command_counts_while(&nodes, stop), None);
        }
    }
}
