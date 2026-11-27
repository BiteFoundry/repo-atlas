//! Search over the functions of one snapshot: BM25F over identifier parts, summaries, doc
//! comments and keywords, then a rank correction by entry-point reachability and by graph distance
//! among the top candidates (docs/BUILD-GUIDE.md 2.5).
//!
//! Terms ([`tokens`]):
//!
//! - ASCII words are split at `_` and at CamelCase boundaries (`BlockCache` → `block`, `cache`;
//!   `SSTable` → `ss`, `table`), and a word that splits also gives its whole lowercase form
//!   (`blockcache`, `wal_append`). Parts shorter than two characters and a few English stop words
//!   are dropped; a plural `s` is cut (`chapters` → `chapter`)
//! - Hangul runs lose one particle or ending (`삭제하면` → `삭제`) and become character bigrams
//!   (`디스크` → `디스`, `스크`); a run of one syllable stays as it is. So a Korean question meets a
//!   Korean summary without a dictionary
//! - other characters separate terms
//!
//! Scores are computed with + - * / only (the logarithm is [`ln`] below), so the native engine and
//! the WebAssembly one give the same bits, and the golden files hold them as integers (× 100).

use crate::graph::{Graph, Node};
use atlas_model::Snapshot;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::Function;

const SUFFIX: [&str; 21] = [
    "에서는",
    "에서",
    "으로",
    "하면",
    "되는",
    "하는",
    "어디야",
    "어디서",
    "까지",
    "부터",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "에",
    "의",
    "도",
    "로",
    "야",
];

const STOP: [&str; 44] = [
    "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "how", "if",
    "in", "into", "is", "it", "its", "me", "my", "of", "on", "or", "our", "rs", "so", "that",
    "the", "their", "them", "then", "there", "this", "to", "was", "we", "what", "when", "where",
    "which", "who", "why", "with",
];

/// Fields of a function, with their weights and length normalization.
const FIELDS: usize = 5; // name, keywords, summary, doc, path (id and file)
const WEIGHT: [f64; FIELDS] = [3.0, 2.0, 1.0, 0.7, 0.5];
const B: [f64; FIELDS] = [0.5, 0.5, 0.75, 0.75, 0.5];
const K1: f64 = 1.2;
/// A query word also finds the longer index terms it begins (`replay` → `replayed`), at this share.
const PREFIX: f64 = 0.5;
const PREFIX_MIN: usize = 3;
const PREFIX_MAX: usize = 64;
/// Score factor of a function no command reaches (when the snapshot has commands).
const UNREACHED: f64 = 0.75;
/// Candidates the graph correction looks at, and what a candidate gains from the best other
/// candidate one step away, or two steps away through a function that is not a hub.
const TOP: usize = 12;
const NEAR1: f64 = 0.2;
const NEAR2: f64 = 0.1;
const SHOWN: usize = 6;

fn hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// A Hangul run without one particle or ending, when at least two syllables are left. Every
/// syllable takes three bytes, so lengths are compared in bytes.
fn strip_particle(run: &str) -> &str {
    for s in SUFFIX {
        if run.len() > s.len() + 3 && run.ends_with(s) {
            return &run[..run.len() - s.len()];
        }
    }
    run
}

/// Cuts a plural `s` from the lowercase ASCII word in `buf` (`chapters` → `chapter`,
/// `entries` → `entry`; `class`, `status`, `analysis` stay).
fn stem(buf: &mut String) {
    let n = buf.len();
    if n > 3 && buf.bytes().all(|b| b.is_ascii_lowercase()) && buf.ends_with('s') {
        if buf.ends_with("ies") && n > 4 {
            buf.truncate(n - 3);
            buf.push('y');
        } else if !(buf.ends_with("ss") || buf.ends_with("us") || buf.ends_with("is")) {
            buf.truncate(n - 1);
        }
    }
}

fn push_ascii(word: &str, buf: &mut String, emit: &mut impl FnMut(&str)) {
    if word.len() < 2 {
        return;
    }
    buf.clear();
    buf.push_str(word);
    buf.make_ascii_lowercase();
    if STOP.binary_search(&buf.as_str()).is_ok() {
        return;
    }
    stem(buf);
    emit(buf);
}

/// One ASCII word (letters, digits, `_`): its `_` and CamelCase parts, then, when it has more than
/// one part, the whole word.
fn ascii_terms(word: &str, buf: &mut String, emit: &mut impl FnMut(&str)) {
    let mut parts = 0;
    for piece in word.split('_').filter(|p| !p.is_empty()) {
        let c = piece.as_bytes();
        let mut start = 0;
        for i in 1..c.len() {
            let lower_to_upper = !c[i - 1].is_ascii_uppercase() && c[i].is_ascii_uppercase();
            let acronym_end = c[i - 1].is_ascii_uppercase()
                && c[i].is_ascii_uppercase()
                && c.get(i + 1).is_some_and(u8::is_ascii_lowercase);
            if lower_to_upper || acronym_end {
                push_ascii(&piece[start..i], buf, emit);
                parts += 1;
                start = i;
            }
        }
        push_ascii(&piece[start..], buf, emit);
        parts += 1;
    }
    if parts > 1 {
        push_ascii(word.trim_matches('_'), buf, emit);
    }
}

/// One Hangul run without its particle: character bigrams, or the syllable when one is left (unless
/// it is a particle itself, as in `WAL은`).
fn hangul_terms(run: &str, emit: &mut impl FnMut(&str)) {
    let run = strip_particle(run);
    if run.len() == 3 && !SUFFIX.contains(&run) {
        emit(run);
    }
    for at in (0..run.len().saturating_sub(3)).step_by(3) {
        emit(&run[at..at + 6]);
    }
}

/// Every term of `text` in order, repeats kept. `buf` is scratch space for lowercase words.
fn analyze(text: &str, buf: &mut String, emit: &mut impl FnMut(&str)) {
    runs(text, &mut |run, korean| {
        if korean {
            hangul_terms(run, emit);
        } else {
            ascii_terms(run, buf, emit);
        }
    });
}

/// The runs of `text` that [`analyze`] makes terms of, in order: an ASCII word (letters, digits,
/// `_`) or a Hangul run (`true`). A run's terms depend on the run alone.
fn runs<'t>(text: &'t str, each: &mut impl FnMut(&'t str, bool)) {
    // the current run: its start, and whether it is Hangul
    let mut run: Option<(usize, bool)> = None;
    let mut flush = |from: Option<(usize, bool)>, to: usize| {
        if let Some((s, korean)) = from {
            each(&text[s..to], korean);
        }
    };
    for (i, ch) in text.char_indices() {
        let k = if ch.is_ascii_alphanumeric() || ch == '_' {
            Some(false)
        } else if hangul(ch) {
            Some(true)
        } else {
            None
        };
        match (run, k) {
            (Some((_, a)), Some(b)) if a == b => {}
            _ => {
                flush(run, i);
                run = k.map(|k| (i, k));
            }
        }
    }
    flush(run, text.len());
}

/// The query's words, each as its terms (each once in a word), and whether it is a Hangul word.
fn query_words(query: &str) -> Vec<(Vec<String>, bool)> {
    let mut words: Vec<(Vec<String>, bool)> = Vec::new();
    let mut buf = String::new();
    for piece in query.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || hangul(c))) {
        // a piece can hold an ASCII word and a Hangul one (`fsync한다`); each is a word
        let mut start = 0;
        let cut: Vec<usize> = piece
            .char_indices()
            .zip(piece.chars().skip(1))
            .filter(|((_, a), b)| hangul(*a) != hangul(*b))
            .map(|((i, a), _)| i + a.len_utf8())
            .chain([piece.len()])
            .collect();
        for end in cut {
            let w = &piece[start..end];
            start = end;
            let mut terms: Vec<String> = Vec::new();
            analyze(w, &mut buf, &mut |t| {
                if !terms.iter().any(|o| o == t) {
                    terms.push(t.to_string());
                }
            });
            if !terms.is_empty() {
                words.push((terms, w.chars().next().is_some_and(hangul)));
            }
        }
    }
    words
}

/// The query's terms, each once, in order of first appearance.
pub fn tokens(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    analyze(query, &mut String::new(), &mut |t| {
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    });
    out
}

/// Natural logarithm from + - * / only, the same on every target (std's `ln` comes from the
/// platform's math library). Relative error below 1e-14 for normal positive numbers.
fn ln(x: f64) -> f64 {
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

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit<'s> {
    pub function: &'s Function,
    /// the corrected score × 100, rounded
    pub score: u32,
}

/// One function's count of a term in each field.
type Posting = (u32, [u8; FIELDS]);

/// What the rank correction needs from the graph, found when the last function is indexed.
struct Graphed {
    /// graph node of each function
    nodes: Vec<Option<Node>>,
    /// function of each graph node, for the nodes that are functions of the snapshot
    of_node: Vec<Option<u32>>,
    /// graph nodes that are hubs (a two-step distance does not go through them)
    hub: Vec<bool>,
    /// whether some command reaches the function
    reached: Vec<bool>,
}

/// The terms of every function of one snapshot, and what the rank correction needs from the graph.
/// Built once (at once with [`SearchIndex::new`], or a few functions at a time with
/// [`SearchIndex::build_some`]), it serves any number of queries.
pub struct SearchIndex<'s> {
    functions: Vec<&'s Function>,
    /// functions indexed so far, in snapshot order
    done: usize,
    ids: FxHashMap<Box<str>, u32>,
    /// term of each number
    terms: Vec<Box<str>>,
    /// numbers of the lowercase ASCII terms by their first three letters, for prefix matches
    prefix: FxHashMap<[u8; 3], Vec<u32>>,
    postings: Vec<Vec<Posting>>,
    lens: Vec<[u16; FIELDS]>,
    total: [f64; FIELDS],
    /// term numbers of each file seen so far (many functions share a file)
    files: FxHashMap<&'s str, Vec<u32>>,
    /// term numbers of each id prefix seen so far, up to the id's last `::` (the functions of a
    /// module or a type share it)
    prefixes: FxHashMap<&'s str, Vec<u32>>,
    /// term numbers of each run ([`runs`]) seen so far, as a range of `run_terms`: a word comes
    /// back many times over the functions, and its terms are the same each time
    words: FxHashMap<&'s str, (u32, u32)>,
    run_terms: Vec<u32>,
    graphed: Option<Graphed>,
}

impl<'s> SearchIndex<'s> {
    pub fn new(snapshot: &Snapshot<'s>, graph: &Graph<'_>) -> Self {
        let mut ix = Self::empty(snapshot);
        while !ix.build_some(usize::MAX, snapshot, graph) {}
        ix
    }

    /// An index with no function in it yet.
    pub fn empty(snapshot: &Snapshot<'s>) -> Self {
        Self {
            functions: snapshot.functions.values().copied().collect(),
            done: 0,
            ids: FxHashMap::default(),
            terms: Vec::new(),
            prefix: FxHashMap::default(),
            postings: Vec::new(),
            lens: Vec::new(),
            total: [0.0; FIELDS],
            files: FxHashMap::default(),
            prefixes: FxHashMap::default(),
            words: FxHashMap::default(),
            run_terms: Vec::new(),
            graphed: None,
        }
    }

    pub fn is_built(&self) -> bool {
        self.graphed.is_some()
    }

    /// Indexes up to `n` more functions; once all are in, the next call reads the graph. True when
    /// the index is complete. The result is the same however the work is cut.
    pub fn build_some(&mut self, n: usize, snapshot: &Snapshot<'s>, graph: &Graph<'_>) -> bool {
        if self.graphed.is_some() {
            return true;
        }
        if self.done == self.functions.len() {
            self.graphed = Some(Self::read_graph(&self.functions, snapshot, graph));
            return true;
        }
        self.add_functions(n);
        false
    }

    /// Indexes up to `n` more functions without reading the graph, so another thread can do it
    /// (the index holds the snapshot's records, not the snapshot). True when all are in; the next
    /// [`Self::build_some`] (or [`View::prepare_search`](crate::View::prepare_search) of a view
    /// given it with `set_search_index`) then reads the graph. The result is the same however the
    /// work is cut and wherever it is done.
    pub fn add_functions(&mut self, n: usize) -> bool {
        if self.graphed.is_some() || self.done == self.functions.len() {
            return true;
        }
        let end = self.done.saturating_add(n).min(self.functions.len());
        let mut buf = String::new();
        let mut terms: Vec<u32> = Vec::new();
        for d in self.done..end {
            let f = self.functions[d];
            let mut len = [0u16; FIELDS];
            for (field, l) in len.iter_mut().enumerate() {
                terms.clear();
                match field {
                    0 => self.text_terms(&f.name, &mut buf, &mut terms),
                    1 => {
                        for k in f.keywords.as_deref().unwrap_or_default() {
                            self.text_terms(k, &mut buf, &mut terms);
                        }
                    }
                    2 => self.text_terms(f.summary.as_deref().unwrap_or(""), &mut buf, &mut terms),
                    3 => self.text_terms(f.doc.as_deref().unwrap_or(""), &mut buf, &mut terms),
                    _ => {
                        // a `:` separates terms, so the id's terms are those of the part before its
                        // last `::` and then those of the rest
                        let cut = f.id.rfind("::").unwrap_or(0);
                        let (head, tail) = f.id.split_at(cut);
                        if let Some(p) = self.prefixes.get(head) {
                            terms.extend_from_slice(p);
                        } else {
                            let at = terms.len();
                            self.text_terms(head, &mut buf, &mut terms);
                            self.prefixes.insert(head, terms[at..].to_vec());
                        }
                        self.text_terms(tail, &mut buf, &mut terms);
                        if let Some(file) = self.files.get(f.file.as_str()) {
                            terms.extend_from_slice(file);
                        } else {
                            let at = terms.len();
                            self.text_terms(&f.file, &mut buf, &mut terms);
                            self.files.insert(&f.file, terms[at..].to_vec());
                        }
                    }
                }
                *l = u16::try_from(terms.len()).unwrap_or(u16::MAX);
                self.total[field] += f64::from(*l);
                for &id in &terms {
                    let list = &mut self.postings[id as usize];
                    if list.last().is_none_or(|(at, _)| *at as usize != d) {
                        list.push((d as u32, [0; FIELDS]));
                    }
                    if let Some((_, c)) = list.last_mut() {
                        c[field] = c[field].saturating_add(1);
                    }
                }
            }
            self.lens.push(len);
        }
        self.done = end;
        if end < self.functions.len() {
            return false;
        }
        // only needed while functions are added: freed here, on the thread that adds them
        self.files = FxHashMap::default();
        self.prefixes = FxHashMap::default();
        self.words = FxHashMap::default();
        self.run_terms = Vec::new();
        true
    }

    /// The term numbers of `text` ([`analyze`]) onto `out`, each run's (but a lowercase word's)
    /// found again when it was seen before. A run seen for the first time numbers its new terms in order, as [`analyze`] with
    /// [`Self::number`] would.
    fn text_terms(&mut self, text: &'s str, buf: &mut String, out: &mut Vec<u32>) {
        runs(text, &mut |run, korean| {
            // a lowercase word is one term (or none): remembering it saves nothing
            if !korean
                && run
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            {
                ascii_terms(run, buf, &mut |t| out.push(self.number(t)));
                return;
            }
            if let Some(&(at, n)) = self.words.get(run) {
                out.extend_from_slice(&self.run_terms[at as usize..(at + n) as usize]);
                return;
            }
            let at = self.run_terms.len();
            let mut emit = |t: &str| {
                let id = self.number(t);
                self.run_terms.push(id);
                out.push(id);
            };
            if korean {
                hangul_terms(run, &mut emit);
            } else {
                ascii_terms(run, buf, &mut emit);
            }
            let n = self.run_terms.len() - at;
            self.words.insert(run, (at as u32, n as u32));
        });
    }

    /// The number of a term, given on first sight.
    fn number(&mut self, t: &str) -> u32 {
        if let Some(&id) = self.ids.get(t) {
            return id;
        }
        let id = self.terms.len() as u32;
        self.ids.insert(t.into(), id);
        self.terms.push(t.into());
        self.postings.push(Vec::new());
        if let Some(&[a, b, c]) = t.as_bytes().get(..3)
            && t.bytes().all(|b| b.is_ascii_lowercase())
        {
            self.prefix.entry([a, b, c]).or_default().push(id);
        }
        id
    }

    fn read_graph(functions: &[&Function], snapshot: &Snapshot<'_>, graph: &Graph<'_>) -> Graphed {
        let nodes: Vec<Option<Node>> = functions.iter().map(|f| graph.node(&f.id)).collect();
        let mut of_node = vec![None; graph.len()];
        let mut hub = vec![false; graph.len()];
        for (d, (f, n)) in functions.iter().zip(&nodes).enumerate() {
            if let Some(n) = *n {
                of_node[n as usize] = Some(d as u32);
                hub[n as usize] = f.hub.is_some();
            }
        }
        let roots: Vec<Node> = snapshot
            .commands
            .iter()
            .filter_map(|c| graph.node(&c.root))
            .collect();
        let reached = if roots.is_empty() {
            vec![true; functions.len()]
        } else {
            let seen = graph.reached_from(&roots);
            nodes
                .iter()
                .map(|n| n.is_some_and(|n| seen[n as usize]))
                .collect()
        };
        Graphed {
            nodes,
            of_node,
            hub,
            reached,
        }
    }

    /// The index terms a query term finds: itself, and for ASCII words the shorter terms of four
    /// letters or more that begin it, and (from three letters) up to [`PREFIX_MAX`] longer terms it
    /// begins, in sorted order; a word ending in `ed` or `ing` also finds the terms its root begins.
    fn expand(&self, t: &str) -> Vec<(u32, f64)> {
        let mut out: Vec<(u32, f64)> = self.ids.get(t).map(|&id| (id, 1.0)).into_iter().collect();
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
            if let Some(&id) = self.ids.get(&t[..k])
                && !out.iter().any(|(o, _)| *o == id)
            {
                out.push((id, PREFIX));
            }
        }
        for root in roots {
            let Some(&[a, b, c]) = root.as_bytes().get(..PREFIX_MIN) else {
                continue;
            };
            let Some(bucket) = self.prefix.get(&[a, b, c]) else {
                continue;
            };
            let mut found: Vec<&str> = bucket
                .iter()
                .map(|&id| &*self.terms[id as usize])
                .filter(|v| v.len() > root.len() && v.starts_with(root))
                .collect();
            found.sort_unstable();
            for v in found.into_iter().take(PREFIX_MAX) {
                let id = self.ids[v];
                if !out.iter().any(|(o, _)| *o == id) {
                    out.push((id, PREFIX));
                }
            }
        }
        out
    }

    /// BM25F of the query's terms; for each query term a function counts its best expansion. A
    /// Hangul word of k bigrams counts only for the functions that have at least half of them, so
    /// one shared syllable pair (`레이` of `레이트리밋` in `마이그레이션`) is not a match. The scores,
    /// and the functions with one, in function order.
    fn bm25(&self, query: &str) -> (Vec<f64>, Vec<u32>) {
        let n = self.functions.len();
        let avg = self.total.map(|t| t / n.max(1) as f64);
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
                for (id, w) in self.expand(t) {
                    let list = &self.postings[id as usize];
                    let df = list.len() as f64;
                    let idf = ln(1.0 + (n as f64 - df + 0.5) / (df + 0.5));
                    for (d, tf) in list {
                        let len = &self.lens[*d as usize];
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

    /// BM25F, times [`UNREACHED`] for a function no command reaches; then each of the top [`TOP`]
    /// gains [`NEAR1`] of the best other top candidate's score one call step away (either
    /// direction), or [`NEAR2`] of one two steps away through a function that is not a hub. Top 6
    /// by the corrected score × 100 rounded, ties in function order. The index must be complete
    /// ([`SearchIndex::is_built`]).
    pub fn search(&self, query: &str, graph: &Graph<'_>) -> Vec<SearchHit<'s>> {
        let g = self.graphed.as_ref().expect("a complete search index");
        let (mut score, touched) = self.bm25(query);
        for &d in &touched {
            if !g.reached[d as usize] {
                score[d as usize] *= UNREACHED;
            }
        }
        let mut top: Vec<u32> = touched
            .into_iter()
            .filter(|&d| score[d as usize] > 0.0)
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

/// A search over a snapshot, for one query (builds a view and its index).
pub fn search<'s>(snapshot: Snapshot<'s>, query: &str) -> Vec<SearchHit<'s>> {
    crate::view::View::new(snapshot).search(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particles_are_removed_once_and_hangul_becomes_bigrams() {
        assert_eq!(tokens("객체를 삭제하면 어디야?"), ["객체", "삭제", "어디"]);
        assert_eq!(tokens("부터까지"), ["부터"]);
        assert_eq!(tokens("디스크에서"), ["디스", "스크"]);
        assert_eq!(tokens("키 값"), ["키", "값"]);
        assert_eq!(tokens("x 😀 Put"), ["put"]);
        assert_eq!(tokens("fsync한다"), ["fsync", "한다"]);
        assert!(tokens("   ").is_empty());
    }

    #[test]
    fn identifiers_split_at_snake_and_camel_boundaries() {
        assert_eq!(tokens("wal_append"), ["wal", "append", "wal_append"]);
        assert_eq!(
            tokens("BlockCache::get_or_load"),
            ["block", "cache", "blockcache", "get", "load", "get_or_load"]
        );
        assert_eq!(tokens("SSTable"), ["ss", "table", "sstable"]);
        assert_eq!(tokens("HTMLRenderer"), ["html", "renderer", "htmlrenderer"]);
        assert_eq!(tokens("Where are the chapters"), ["chapter"]);
        assert_eq!(
            tokens("get_404_output_file"),
            ["get", "404", "output", "file", "get_404_output_file"]
        );
        assert_eq!(tokens("process status"), ["process", "status"]);
    }

    #[test]
    fn query_words_keep_hangul_runs_apart() {
        let w = query_words("레이트리밋은 fsync한다 WAL은");
        let terms: Vec<(Vec<&str>, bool)> = w
            .iter()
            .map(|(t, k)| (t.iter().map(String::as_str).collect(), *k))
            .collect();
        assert_eq!(
            terms,
            [
                (vec!["레이", "이트", "트리", "리밋"], true),
                (vec!["fsync"], false),
                (vec!["한다"], true),
                (vec!["wal"], false),
            ]
        );
    }

    #[test]
    fn stop_words_are_sorted_for_binary_search() {
        assert!(STOP.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn ln_matches_std_closely() {
        for x in [1e-300, 0.001, 0.5, 1.0, 1.5, 2.0, 3.0, 10.0, 56789.5, 1e300] {
            let (a, b) = (ln(x), x.ln());
            assert!((a - b).abs() <= 1e-14 * b.abs().max(1.0), "{x}: {a} {b}");
        }
        assert_eq!(ln(1.0), 0.0);
    }
}
