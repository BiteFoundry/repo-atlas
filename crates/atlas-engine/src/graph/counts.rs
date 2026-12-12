use super::*;

impl<'s> Graph<'s> {
    /// For each of up to 64 starts at a time: how many nodes the searches from it reach (the start
    /// included) and the most steps any of them takes (the start is 1). Unknown starts give (0, 0).
    pub fn reach_counts(&self, starts: &[Option<Node>]) -> Vec<(u32, u32)> {
        match &self.ctx {
            Some(cg) => self.reach_counts_with_context(cg, starts),
            None => self.reach_counts_plain(starts),
        }
    }

    fn reach_counts_plain(&self, starts: &[Option<Node>]) -> Vec<(u32, u32)> {
        let n = self.ids.len();
        let mut out = vec![(0u32, 0u32); starts.len()];
        let (mut seen, mut front, mut next) = (vec![0u64; n], vec![0u64; n], vec![0u64; n]);
        for (chunk_no, chunk) in starts.chunks(64).enumerate() {
            seen.fill(0);
            front.fill(0);
            let mut active: Vec<Node> = Vec::new();
            for (bit, s) in chunk.iter().enumerate() {
                if let Some(s) = *s {
                    let o = &mut out[chunk_no * 64 + bit];
                    *o = (1, 1);
                    if seen[s as usize] == 0 {
                        active.push(s);
                    }
                    seen[s as usize] |= 1 << bit;
                    front[s as usize] |= 1 << bit;
                }
            }
            let mut steps = 1;
            let mut touched: Vec<Node> = Vec::new();
            while !active.is_empty() {
                steps += 1;
                touched.clear();
                for &u in &active {
                    let fu = front[u as usize];
                    for a in self.arcs(u) {
                        if self.follow[a] {
                            let v = self.to[a] as usize;
                            schedule(v, fu, &seen, &mut next, &mut touched);
                        }
                    }
                    front[u as usize] = 0;
                }
                active.clear();
                for &v in &touched {
                    let bits = std::mem::take(&mut next[v as usize]);
                    seen[v as usize] |= bits;
                    front[v as usize] = bits;
                    active.push(v);
                    record_counts(&mut out[chunk_no * 64..], bits, steps);
                }
            }
        }
        out
    }

    fn reach_counts_with_context(
        &self,
        cg: &CtxGraph<'s>,
        starts: &[Option<Node>],
    ) -> Vec<(u32, u32)> {
        let n = self.ids.len();
        let s_len = cg.state_node.len();
        let mut out = vec![(0u32, 0u32); starts.len()];
        let (mut seen_st, mut front, mut next) =
            (vec![0u64; s_len], vec![0u64; s_len], vec![0u64; s_len]);
        let mut seen_node = vec![0u64; n];
        for (chunk_no, chunk) in starts.chunks(64).enumerate() {
            seen_st.fill(0);
            seen_node.fill(0);
            front.fill(0);
            let mut active: Vec<u32> = Vec::new();
            for (bit, s) in chunk.iter().enumerate() {
                if let Some(s) = *s {
                    let o = &mut out[chunk_no * 64 + bit];
                    *o = (1, 1);
                    if seen_st[s as usize] == 0 {
                        active.push(s);
                    }
                    seen_st[s as usize] |= 1 << bit;
                    seen_node[s as usize] |= 1 << bit;
                    front[s as usize] |= 1 << bit;
                }
            }
            let mut steps = 1;
            let mut touched: Vec<u32> = Vec::new();
            while !active.is_empty() {
                steps += 1;
                touched.clear();
                for &u in &active {
                    let fu = front[u as usize];
                    for a in cg.arcs(u) {
                        if cg.follow[a] {
                            let v = cg.to[a] as usize;
                            schedule(v, fu, &seen_st, &mut next, &mut touched);
                        }
                    }
                    front[u as usize] = 0;
                }
                active.clear();
                for &v in &touched {
                    let bits = std::mem::take(&mut next[v as usize]);
                    seen_st[v as usize] |= bits;
                    front[v as usize] = bits;
                    active.push(v);
                    let cn = cg.state_node[v as usize] as usize;
                    let newly = bits & !seen_node[cn];
                    seen_node[cn] |= newly;
                    record_counts(&mut out[chunk_no * 64..], newly, steps);
                }
            }
        }
        out
    }
}

// Queue each destination once per layer, accumulating the starts that just reached it.
fn schedule(v: usize, from: u64, seen: &[u64], next: &mut [u64], touched: &mut Vec<u32>) {
    let add = from & !seen[v] & !next[v];
    if add != 0 {
        if next[v] == 0 {
            touched.push(v as u32);
        }
        next[v] |= add;
    }
}

fn record_counts(out: &mut [(u32, u32)], mut b: u64, steps: u32) {
    while b != 0 {
        let bit = b.trailing_zeros() as usize;
        let o = &mut out[bit];
        o.0 += 1;
        o.1 = steps;
        b &= b - 1;
    }
}
