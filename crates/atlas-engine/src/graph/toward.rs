use super::*;

impl<'s> Graph<'s> {
    /// Distances toward a set of targets, following edges backwards: for every node, the
    /// fewest steps to any target, then the fewest indirect crossings, then the earliest target in
    /// list order. Edges that searches skip are skipped here too.
    pub fn toward(&self, targets: &[Node]) -> Toward {
        self.toward_until(targets, |_| false)
    }

    /// [`Graph::toward`] that stops before going past a layer for which `enough` is true. Each
    /// layer (the targets first, then the nodes one step further each time) is handed to
    /// `enough` once its labels are final; the nodes beyond it stay unreached (`u32::MAX`).
    pub fn toward_until(&self, targets: &[Node], enough: impl FnMut(&[Node]) -> bool) -> Toward {
        match &self.ctx {
            Some(cg) => self.toward_with_context(cg, targets, enough),
            None => self.toward_plain(targets, enough),
        }
    }

    fn toward_plain(&self, targets: &[Node], mut enough: impl FnMut(&[Node]) -> bool) -> Toward {
        let n = self.ids.len();
        let mut t = Toward {
            hops: vec![u32::MAX; n],
            ind: vec![0; n],
            first: vec![u32::MAX; n],
        };
        let mut layer: Vec<Node> = Vec::new();
        for (i, &x) in targets.iter().enumerate() {
            if t.hops[x as usize] == u32::MAX {
                t.hops[x as usize] = 0;
                t.first[x as usize] = i as u32;
                layer.push(x);
            }
        }
        let mut next = Vec::new();
        let mut h = 0;
        while !layer.is_empty() {
            if enough(&layer) {
                break;
            }
            next.clear();
            for &v in &layer {
                let (iv, fv) = (t.ind[v as usize], t.first[v as usize]);
                for &a in self.incoming(v) {
                    let a = a as usize;
                    if !self.follow[a] {
                        continue;
                    }
                    let u = self.from[a] as usize;
                    let ni = iv + u32::from(self.indirect[a]);
                    if t.hops[u] == u32::MAX {
                        t.hops[u] = h + 1;
                        t.ind[u] = ni;
                        t.first[u] = fv;
                        next.push(u as Node);
                    } else if t.hops[u] == h + 1 && (ni, fv) < (t.ind[u], t.first[u]) {
                        t.ind[u] = ni;
                        t.first[u] = fv;
                    }
                }
            }
            std::mem::swap(&mut layer, &mut next);
            h += 1;
        }
        t
    }

    fn toward_with_context(
        &self,
        cg: &CtxGraph<'s>,
        targets: &[Node],
        mut enough: impl FnMut(&[Node]) -> bool,
    ) -> Toward {
        let n = self.ids.len();
        let s_len = cg.state_node.len();
        let mut t = Toward {
            hops: vec![u32::MAX; s_len],
            ind: vec![0; s_len],
            first: vec![u32::MAX; s_len],
        };
        let mut layer: Vec<u32> = Vec::new();
        for (i, &x) in targets.iter().enumerate() {
            for &st in cg.states_of(x) {
                if t.hops[st as usize] == u32::MAX {
                    t.hops[st as usize] = 0;
                    t.first[st as usize] = i as u32;
                    layer.push(st);
                }
            }
        }
        let mut next = Vec::new();
        let mut base_layer = Vec::new();
        let mut h = 0;
        while !layer.is_empty() {
            base_layer.clear();
            base_layer.extend(layer.iter().copied().filter(|&st| (st as usize) < n));
            if !base_layer.is_empty() && enough(&base_layer) {
                break;
            }
            next.clear();
            for &v in &layer {
                let (iv, fv) = (t.ind[v as usize], t.first[v as usize]);
                for &a in cg.incoming(v) {
                    let a = a as usize;
                    if !cg.follow[a] {
                        continue;
                    }
                    let u = cg.from[a] as usize;
                    let ni = iv + u32::from(cg.indirect[a]);
                    if t.hops[u] == u32::MAX {
                        t.hops[u] = h + 1;
                        t.ind[u] = ni;
                        t.first[u] = fv;
                        next.push(u as u32);
                    } else if t.hops[u] == h + 1 && (ni, fv) < (t.ind[u], t.first[u]) {
                        t.ind[u] = ni;
                        t.first[u] = fv;
                    }
                }
            }
            std::mem::swap(&mut layer, &mut next);
            h += 1;
        }
        t
    }

    /// The path `bfs(start)` gives to the target `toward` picks for `start`: from the start, the
    /// first arc in data order that stays on a best path. None when no target is reachable.
    pub fn walk(&self, start: Node, t: &Toward) -> Option<(Vec<Node>, Vec<&'s Edge>)> {
        if t.hops[start as usize] == u32::MAX {
            return None;
        }
        let Some(cg) = &self.ctx else {
            let (mut nodes, mut edges) = (vec![start], Vec::new());
            let mut u = start as usize;
            while t.hops[u] > 0 {
                let a = self
                    .arcs(u as Node)
                    .find(|&a| {
                        let v = self.to[a] as usize;
                        self.follow[a]
                            && t.hops[v] != u32::MAX
                            && t.hops[v] + 1 == t.hops[u]
                            && t.ind[v] + u32::from(self.indirect[a]) == t.ind[u]
                            && t.first[v] == t.first[u]
                    })
                    .expect("a node on a best path has an arc that continues it");
                u = self.to[a] as usize;
                nodes.push(u as Node);
                edges.push(self.edges[a]);
            }
            return Some((nodes, edges));
        };
        let (mut nodes, mut edges) = (vec![start], Vec::new());
        let mut u = start as usize;
        while t.hops[u] > 0 {
            let a = cg
                .arcs(u as u32)
                .find(|&a| {
                    let v = cg.to[a] as usize;
                    cg.follow[a]
                        && t.hops[v] != u32::MAX
                        && t.hops[v] + 1 == t.hops[u]
                        && t.ind[v] + u32::from(cg.indirect[a]) == t.ind[u]
                        && t.first[v] == t.first[u]
                })
                .expect("a state on a best path has an arc that continues it");
            u = cg.to[a] as usize;
            nodes.push(cg.state_node[u]);
            edges.push(cg.edges[a]);
        }
        Some((nodes, edges))
    }
}
