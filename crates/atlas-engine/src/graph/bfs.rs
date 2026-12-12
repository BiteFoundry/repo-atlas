use super::*;

impl<'s> Graph<'s> {
    /// Shortest paths from `start`. A node's path has the fewest steps, then the fewest indirect
    /// crossings; among paths equal in both, the first when paths are compared arc by arc from the
    /// start in data order. Steps are settled one layer at a time, so a layer's labels are final
    /// before the next layer reads them.
    pub fn bfs(&self, start: Node) -> Reach<'s> {
        match &self.ctx {
            Some(cg) => self.bfs_with_context(cg, start),
            None => self.bfs_plain(start),
        }
    }

    fn bfs_plain(&self, start: Node) -> Reach<'s> {
        let mut steps = vec![EMPTY; self.ids.len()];
        steps[start as usize] = Slot {
            d: 1,
            ind: 0,
            prev: NONE,
            edge: None,
        };
        // position of each reached node in `order` (the rank of its path), and the arc taken to it
        let mut pos = vec![0u32; self.ids.len()];
        let mut via = vec![0u32; self.ids.len()];
        let mut order = vec![start];
        let mut layer_start = 0;
        let mut next: Vec<Node> = Vec::new();
        while layer_start < order.len() {
            let layer_end = order.len();
            next.clear();
            for &u in &order[layer_start..layer_end] {
                let bu = steps[u as usize];
                for a in self.arcs(u) {
                    if !self.follow[a] {
                        continue;
                    }
                    let v = self.to[a] as usize;
                    let ni = bu.ind + u32::from(self.indirect[a]);
                    let bv = &mut steps[v];
                    if bv.d == 0 || (bv.d == bu.d + 1 && ni < bv.ind) {
                        if bv.d == 0 {
                            next.push(v as Node);
                        }
                        *bv = Slot {
                            d: bu.d + 1,
                            ind: ni,
                            prev: u,
                            edge: Some(self.edges[a]),
                        };
                        via[v] = a as u32;
                    }
                }
            }
            // the next layer in the order of its paths: by the rank of the node before, then the arc
            next.sort_unstable_by_key(|&v| {
                (u64::from(pos[steps[v as usize].prev as usize]) << 32) | u64::from(via[v as usize])
            });
            layer_start = layer_end;
            for &v in &next {
                pos[v as usize] = order.len() as u32;
                order.push(v);
            }
        }
        Reach {
            steps,
            ctx: None,
            order,
        }
    }

    fn bfs_with_context(&self, cg: &CtxGraph<'s>, start: Node) -> Reach<'s> {
        let s_len = cg.state_node.len();
        let mut steps = vec![EMPTY; s_len];
        steps[start as usize] = Slot {
            d: 1,
            ind: 0,
            prev: NONE,
            edge: None,
        };
        let mut pos = vec![0u32; s_len];
        let mut via = vec![0u32; s_len];
        let mut s_order = vec![start];
        let mut best_state = vec![NONE; self.ids.len()];
        best_state[start as usize] = start;
        let mut order = vec![start];
        let mut layer_start = 0;
        let mut next: Vec<u32> = Vec::new();
        let mut new_nodes: Vec<Node> = Vec::new();
        while layer_start < s_order.len() {
            let layer_end = s_order.len();
            next.clear();
            for &u in &s_order[layer_start..layer_end] {
                let bu = steps[u as usize];
                for a in cg.arcs(u) {
                    if !cg.follow[a] {
                        continue;
                    }
                    let v = cg.to[a] as usize;
                    let ni = bu.ind + u32::from(cg.indirect[a]);
                    let bv = &mut steps[v];
                    if bv.d == 0 || (bv.d == bu.d + 1 && ni < bv.ind) {
                        if bv.d == 0 {
                            next.push(v as u32);
                        }
                        *bv = Slot {
                            d: bu.d + 1,
                            ind: ni,
                            prev: u,
                            edge: Some(cg.edges[a]),
                        };
                        via[v] = a as u32;
                    }
                }
            }
            next.sort_unstable_by_key(|&v| {
                (u64::from(pos[steps[v as usize].prev as usize]) << 32) | u64::from(via[v as usize])
            });
            layer_start = layer_end;
            new_nodes.clear();
            for &v in &next {
                pos[v as usize] = s_order.len() as u32;
                s_order.push(v);
                let cn = cg.state_node[v as usize];
                let slot = &mut best_state[cn as usize];
                if *slot == NONE {
                    *slot = v;
                    new_nodes.push(cn);
                } else {
                    let cur = steps[*slot as usize];
                    let cand = steps[v as usize];
                    if cand.d == cur.d && cand.ind < cur.ind {
                        *slot = v;
                    }
                }
            }
            new_nodes.sort_unstable_by_key(|&cn| pos[best_state[cn as usize] as usize]);
            order.extend_from_slice(&new_nodes);
        }
        Reach {
            steps,
            ctx: Some(ReachCtx {
                state_node: cg.state_node.clone(),
                best_state,
            }),
            order,
        }
    }
}
