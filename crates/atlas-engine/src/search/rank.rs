use super::terms::query_words;
use super::*;

/// Natural logarithm from + - * / only, the same on every target (std's `ln` comes from the
/// platform's math library). Relative error below 1e-14 for normal positive numbers.
pub(super) fn ln(x: f64) -> f64 {
    const LN2: f64 = std::f64::consts::LN_2;
    debug_assert!(x > 0.0 && x.is_finite());
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let mut m = f64::from_bits((bits & ((1u64 << 52) - 1)) | (1023u64 << 52)); // [1, 2)
    if m > std::f64::consts::SQRT_2 {
        m /= 2.0;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let (mut term, mut sum) = (s, 0.0);
    let mut k = 1.0;
    while k < 40.0 {
        sum += term / k;
        term *= s2;
        k += 2.0;
    }
    2.0 * sum + (e as f64) * LN2
}

impl<'s> SearchIndex<'s> {
    /// The index terms a query term finds: itself, and for ASCII words the shorter terms of four
    /// letters or more that begin it, and (from three letters) up to [`PREFIX_MAX`] longer terms it
    /// begins, in sorted order; a word ending in `ed` or `ing` also finds the terms its root begins.
    fn expand(&self, t: &str) -> Vec<(u32, f64)> {
        let mut out: Vec<(u32, f64)> = self.t.ids.get(t).map(|&id| (id, 1.0)).into_iter().collect();
        if !t.bytes().all(|b| b.is_ascii_lowercase()) {
            return out;
        }
        let mut roots = vec![t];
        for end in ["ing", "ed"] {
            if let Some(r) = t.strip_suffix(end).filter(|r| r.len() > PREFIX_MIN) {
                roots.push(r);
            }
        }
        // shorter index terms that begin the word (`compaction` finds `compact`)
        for k in (PREFIX_MIN + 1..t.len()).rev() {
            if let Some(&id) = self.t.ids.get(&t[..k])
                && !out.iter().any(|(o, _)| *o == id)
            {
                out.push((id, PREFIX));
            }
        }
        for root in roots {
            let Some(&[a, b, c]) = root.as_bytes().get(..PREFIX_MIN) else {
                continue;
            };
            let Some(bucket) = self.t.prefix.get(&[a, b, c]) else {
                continue;
            };
            let mut found: Vec<&str> = bucket
                .iter()
                .map(|&id| &*self.t.terms[id as usize])
                .filter(|v| v.len() > root.len() && v.starts_with(root))
                .collect();
            found.sort_unstable();
            for v in found.into_iter().take(PREFIX_MAX) {
                let id = self.t.ids[v];
                if !out.iter().any(|(o, _)| *o == id) {
                    out.push((id, PREFIX));
                }
            }
        }
        out
    }

    fn score_term(&self, t: &str, avg: &[f64; FIELDS], best: &mut [f64], now: &mut Vec<u32>) {
        let n = self.functions.len();
        for (id, w) in self.expand(t) {
            let list = &self.t.postings[id as usize];
            let df = list.len() as f64;
            let idf = ln(1.0 + (n as f64 - df + 0.5) / (df + 0.5));
            for (d, tf) in list {
                let len = &self.t.lens[*d as usize];
                let mut x = 0.0;
                for f in 0..FIELDS {
                    if tf[f] > 0 {
                        let norm = 1.0 - B[f] + B[f] * f64::from(len[f]) / avg[f];
                        x += WEIGHT[f] * f64::from(tf[f]) / norm;
                    }
                }
                let s = w * idf * x * (K1 + 1.0) / (x + K1);
                let b = &mut best[*d as usize];
                if *b == 0.0 {
                    now.push(*d);
                }
                if s > *b {
                    *b = s;
                }
            }
        }
    }

    /// BM25F of the query's terms; for each query term a function counts its best expansion. A
    /// Hangul word of k bigrams counts only for the functions that have at least half of them, so
    /// one shared syllable pair (`레이` of `레이트리밋` in `마이그레이션`) is not a match. The scores,
    /// and the functions with one, in function order.
    fn bm25(&self, query: &str) -> (Vec<f64>, Vec<u32>) {
        let n = self.functions.len();
        let avg = self.t.total.map(|t| t / n.max(1) as f64);
        let mut score = vec![0f64; n];
        let mut best = vec![0f64; n];
        let mut word = vec![0f64; n];
        let mut hits = vec![0u16; n];
        let mut touched: Vec<u32> = Vec::new();
        let mut seen = vec![false; n];
        let (mut now, mut in_word): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
        for (terms, korean) in query_words(query) {
            let need = if korean { terms.len().div_ceil(2) } else { 1 };
            for t in &terms {
                self.score_term(t, &avg, &mut best, &mut now);
                for d in now.drain(..) {
                    let i = d as usize;
                    if hits[i] == 0 {
                        in_word.push(d);
                    }
                    hits[i] += 1;
                    word[i] += best[i];
                    best[i] = 0.0;
                }
            }
            for d in in_word.drain(..) {
                let i = d as usize;
                if usize::from(hits[i]) >= need {
                    score[i] += word[i];
                    if !std::mem::replace(&mut seen[i], true) {
                        touched.push(d);
                    }
                }
                (word[i], hits[i]) = (0.0, 0);
            }
        }
        touched.sort_unstable();
        (score, touched)
    }

    /// BM25F, times `UNREACHED` for a function no command reaches; then each of the top `TOP`
    /// gains `NEAR1` of the best other top candidate's score one call step away (either
    /// direction), or `NEAR2` of one two steps away through a function that is not a hub. Top 6
    /// by the corrected score × 100 rounded, ties in function order. The index must be complete
    /// ([`SearchIndex::is_built`]).
    pub fn search(&self, query: &str, graph: &Graph<'_>) -> Vec<SearchHit<'s>> {
        self.search_in(query, graph, |_| true)
    }

    /// [`Self::search`] among the functions `keep` passes, left out before the top candidates are
    /// taken. A destructor or operator the query names as written (`~Foo`, `operator|=`) comes
    /// before every function not named so.
    pub fn search_in(
        &self,
        query: &str,
        graph: &Graph<'_>,
        keep: impl Fn(&Function) -> bool,
    ) -> Vec<SearchHit<'s>> {
        let g = self.graphed.as_ref().expect("a complete search index");
        let (mut score, touched) = self.bm25(query);
        for &d in &touched {
            if !g.reached[d as usize] {
                score[d as usize] *= UNREACHED;
            }
        }
        let symbols = tokens(query)
            .into_iter()
            .filter(|t| t.contains(|c: char| c.is_ascii_punctuation() && c != '_'));
        let named: Vec<u32> = (symbols.filter_map(|t| self.t.ids.get(t.as_str())))
            .flat_map(|&id| self.t.postings[id as usize].iter())
            .filter(|(_, count)| count[0] > 0)
            .map(|(d, _)| *d)
            .collect();
        if !named.is_empty() {
            let best = touched
                .iter()
                .map(|&d| score[d as usize])
                .fold(0.0, f64::max);
            named.iter().for_each(|&d| score[d as usize] += best);
        }
        let mut top: Vec<u32> = touched
            .into_iter()
            .filter(|&d| score[d as usize] > 0.0 && keep(self.functions[d as usize]))
            .collect();
        let order = |a: &u32, b: &u32| {
            score[*b as usize]
                .total_cmp(&score[*a as usize])
                .then(a.cmp(b))
        };
        if top.len() > TOP {
            top.select_nth_unstable_by(TOP - 1, order);
            top.truncate(TOP);
        }
        top.sort_unstable_by(order);
        let at = |n: Node| -> Option<usize> {
            let d = g.of_node.get(n as usize).copied().flatten()?;
            top.iter().position(|&t| t == d)
        };
        let mut hits: Vec<(u32, u32)> = top
            .iter()
            .enumerate()
            .map(|(i, &d)| {
                let (mut near1, mut near2) = (0f64, 0f64);
                if let Some(n) = g.nodes[d as usize] {
                    for m in graph.adjacent(n) {
                        if let Some(j) = at(m).filter(|&j| j != i) {
                            near1 = near1.max(score[top[j] as usize]);
                        }
                        if g.hub[m as usize] {
                            continue;
                        }
                        for k in graph.adjacent(m) {
                            if let Some(j) = at(k).filter(|&j| j != i) {
                                near2 = near2.max(score[top[j] as usize]);
                            }
                        }
                    }
                }
                let s = score[d as usize] + (NEAR1 * near1).max(NEAR2 * near2);
                (d, (s * 100.0).round() as u32)
            })
            .collect();
        hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        hits.truncate(SHOWN);
        hits.into_iter()
            .filter(|(_, s)| *s > 0)
            .map(|(d, score)| SearchHit {
                function: self.functions[d as usize],
                score,
            })
            .collect()
    }
}
