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
/// one part, the whole word. A destructor or operator name ([`runs`]) is first one term as it is
/// written (`~foo`, `operator|=`), then its word.
fn ascii_terms(word: &str, buf: &mut String, emit: &mut impl FnMut(&str)) {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let word = match word.find(|c| !plain(c)) {
        None => word,
        Some(at) => {
            buf.clear();
            buf.push_str(word);
            buf.make_ascii_lowercase();
            emit(buf);
            if at == 0 { &word[1..] } else { &word[..at] }
        }
    };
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

/// The operator symbols that stay in one run with the word `operator` before them, longest first.
const OPERATORS: [&str; 26] = [
    "<=>", "|=", "==", "!=", "<=", ">=", "<<", ">>", "+=", "-=", "*=", "/=", "()", "[]", "->", "+",
    "-", "*", "/", "<", ">", "=", "!", "&", "|", "^",
];

/// The runs of `text` that [`analyze`] makes terms of, in order: an ASCII word (letters, digits,
/// `_`) or a Hangul run (`true`). A `~` right before a word is part of it (`~Foo`), and so is an
/// operator symbol right after the word `operator` (`operator|=`). A run's terms depend on the run
/// alone.
fn runs<'t>(text: &'t str, each: &mut impl FnMut(&'t str, bool)) {
    // the current run: its start, and whether it is Hangul
    let mut run: Option<(usize, bool)> = None;
    let mut flush = |from: Option<(usize, bool)>, to: usize| {
        if let Some((s, korean)) = from {
            each(&text[s..to], korean);
        }
    };
    // where the operator symbol that ended the last run ends
    let mut symbol_end = 0;
    for (i, ch) in text.char_indices() {
        if i < symbol_end {
            continue;
        }
        let rest = &text[i..];
        let word_next = |at: usize| {
            (rest[at..].bytes().next()).is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        };
        let k = if ch.is_ascii_alphanumeric() || ch == '_' {
            Some(false)
        } else if hangul(ch) {
            Some(true)
        } else if ch == '~' && word_next(1) {
            flush(run, i);
            run = Some((i, false));
            continue;
        } else {
            if let Some((s, false)) = run
                && &text[s..i] == "operator"
                && let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op))
            {
                symbol_end = i + op.len();
                flush(run.take(), symbol_end);
                continue;
            }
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
    // each run is a word: `fsync한다` is an ASCII word and a Hangul one
    runs(query, &mut |w, korean| {
        let mut terms: Vec<String> = Vec::new();
        analyze(w, &mut buf, &mut |t| {
            if !terms.iter().any(|o| o == t) {
                terms.push(t.to_string());
            }
        });
        if !terms.is_empty() {
            words.push((terms, korean));
        }
    });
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

/// The terms of the functions added so far and their postings, numbered in the order they are
/// first seen, function by function.
#[derive(Default)]
#[cfg_attr(test, derive(PartialEq))]
struct Terms {
    ids: FxHashMap<Box<str>, u32>,
    /// term of each number
    terms: Vec<Box<str>>,
    /// numbers of the lowercase ASCII terms by their first three letters, for prefix matches
    prefix: FxHashMap<[u8; 3], Vec<u32>>,
    postings: Vec<Vec<Posting>>,
    lens: Vec<[u16; FIELDS]>,
    total: [f64; FIELDS],
}

/// What [`Seen::add`] makes of functions: numbers of terms, their counts, the fields' lengths.
trait Book {
    /// The number of a term, given on first sight.
    fn number(&mut self, t: &str) -> u32;
    /// One more count of term `id` in `field` of function `d`; functions come in order.
    fn count(&mut self, id: u32, d: u32, field: usize);
    /// The field lengths of the function counted last.
    fn lengths(&mut self, len: [u16; FIELDS]);
}

/// The term numbers of texts seen so far while functions are added, as ranges of `terms`.
#[derive(Default)]
struct Seen<'s> {
    /// of each file (many functions share a file)
    files: FxHashMap<&'s str, (u32, u32)>,
    /// of each id prefix, up to the id's last `::` (the functions of a module or a type share it)
    prefixes: FxHashMap<&'s str, (u32, u32)>,
    /// of each run ([`runs`]): a word comes back many times over the functions, and its terms are
    /// the same each time
    words: FxHashMap<&'s str, (u32, u32)>,
    terms: Vec<u32>,
}

/// The terms of every function of one snapshot, and what the rank correction needs from the graph.
/// Built once (at once with [`SearchIndex::new`], or a few functions at a time with
/// [`SearchIndex::build_some`]), it serves any number of queries.
pub struct SearchIndex<'s> {
    functions: Vec<&'s Function>,
    /// functions indexed so far, in snapshot order
    done: usize,
    t: Terms,
    seen: Seen<'s>,
    graphed: Option<Graphed>,
}

/// Where there are threads (not WebAssembly), the least functions one of them adds when
/// [`SearchIndex::add_functions`] shares them out.
#[cfg(not(target_arch = "wasm32"))]
const PART_MIN: usize = 1024;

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
            t: Terms::default(),
            seen: Seen::default(),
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
    /// work is cut and wherever it is done. Where there are threads, from twice [`PART_MIN`]
    /// functions on they are shared out among the machine's threads.
    pub fn add_functions(&mut self, n: usize) -> bool {
        if self.graphed.is_some() || self.done == self.functions.len() {
            return true;
        }
        let end = self.done.saturating_add(n).min(self.functions.len());
        #[cfg(not(target_arch = "wasm32"))]
        {
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
            self.add_parts(end, threads.min((end - self.done) / PART_MIN));
        }
        #[cfg(target_arch = "wasm32")]
        (self.seen).add(&mut self.t, &self.functions, self.done, end);
        self.done = end;
        if end < self.functions.len() {
            return false;
        }
        // only needed while functions are added: freed here, on the thread that adds them
        self.seen = Seen::default();
        true
    }

    /// Adds the functions up to `end` in `parts` ranges of about the same size, the first on this
    /// thread and each other on a thread of its own ([`Part`]), put in after it in order.
    #[cfg(not(target_arch = "wasm32"))]
    fn add_parts(&mut self, end: usize, parts: usize) {
        let (from, functions) = (self.done, &self.functions);
        let (t, seen) = (&mut self.t, &mut self.seen);
        if parts <= 1 {
            seen.add(t, functions, from, end);
            return;
        }
        let cut = |i: usize| from + (end - from) * i / parts;
        std::thread::scope(|s| {
            let others: Vec<_> = (1..parts)
                .map(|i| {
                    s.spawn(move || {
                        let mut part = Part::default();
                        Seen::default().add(&mut part, functions, cut(i), cut(i + 1));
                        part.sorted()
                    })
                })
                .collect();
            seen.add(t, functions, from, cut(1));
            for part in others {
                t.append(&part.join().expect("a search index thread"));
            }
        });
    }
}

impl Book for Terms {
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

    fn count(&mut self, id: u32, d: u32, field: usize) {
        let list = &mut self.postings[id as usize];
        if list.last().is_none_or(|(at, _)| *at != d) {
            list.push((d, [0; FIELDS]));
        }
        if let Some((_, c)) = list.last_mut() {
            c[field] = c[field].saturating_add(1);
        }
    }

    fn lengths(&mut self, len: [u16; FIELDS]) {
        for (t, l) in self.total.iter_mut().zip(len) {
            *t += f64::from(l);
        }
        self.lens.push(len);
    }
}

impl<'s> Seen<'s> {
    /// Adds functions `from..to` of `functions` (the snapshot's, numbered in its order) to `book`.
    fn add(&mut self, book: &mut impl Book, functions: &[&'s Function], from: usize, to: usize) {
        let mut buf = String::new();
        let mut terms: Vec<u32> = Vec::new();
        for (d, &f) in functions.iter().enumerate().take(to).skip(from) {
            let mut len = [0u16; FIELDS];
            for (field, l) in len.iter_mut().enumerate() {
                terms.clear();
                match field {
                    0 => self.text_terms(book, &f.name, &mut buf, &mut terms),
                    1 => {
                        for k in f.keywords.as_deref().unwrap_or_default() {
                            self.text_terms(book, k, &mut buf, &mut terms);
                        }
                    }
                    2 => {
                        let summary = f.summary.as_deref().unwrap_or("");
                        self.text_terms(book, summary, &mut buf, &mut terms);
                    }
                    3 => {
                        self.text_terms(book, f.doc.as_deref().unwrap_or(""), &mut buf, &mut terms)
                    }
                    _ => {
                        // a `:` separates terms, so the id's terms are those of the part before its
                        // last `::` and then those of the rest
                        let cut = f.id.rfind("::").unwrap_or(0);
                        let (head, tail) = f.id.split_at(cut);
                        self.text_terms_kept(book, Kept::Prefix, head, &mut buf, &mut terms);
                        self.text_terms(book, tail, &mut buf, &mut terms);
                        self.text_terms_kept(book, Kept::File, &f.file, &mut buf, &mut terms);
                    }
                }
                *l = u16::try_from(terms.len()).unwrap_or(u16::MAX);
                for &id in &terms {
                    book.count(id, d as u32, field);
                }
            }
            book.lengths(len);
        }
    }

    /// [`Self::text_terms`] of an id prefix or a file, found again when it was seen before.
    fn text_terms_kept(
        &mut self,
        book: &mut impl Book,
        kept: Kept,
        text: &'s str,
        buf: &mut String,
        out: &mut Vec<u32>,
    ) {
        let map = match kept {
            Kept::Prefix => &self.prefixes,
            Kept::File => &self.files,
        };
        if let Some(&(at, n)) = map.get(text) {
            out.extend_from_slice(&self.terms[at as usize..(at + n) as usize]);
            return;
        }
        let from = out.len();
        self.text_terms(book, text, buf, out);
        let at = self.terms.len() as u32;
        self.terms.extend_from_slice(&out[from..]);
        let range = (at, (out.len() - from) as u32);
        match kept {
            Kept::Prefix => self.prefixes.insert(text, range),
            Kept::File => self.files.insert(text, range),
        };
    }

    /// The term numbers of `text` ([`analyze`]) onto `out`, each run's (but a lowercase word's)
    /// found again when it was seen before. A run seen for the first time numbers its new terms in
    /// order, as [`analyze`] with [`Book::number`] would.
    fn text_terms(
        &mut self,
        book: &mut impl Book,
        text: &'s str,
        buf: &mut String,
        out: &mut Vec<u32>,
    ) {
        runs(text, &mut |run, korean| {
            // a lowercase word is one term (or none): remembering it saves nothing
            if !korean
                && run
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            {
                ascii_terms(run, buf, &mut |t| out.push(book.number(t)));
                return;
            }
            if let Some(&(at, n)) = self.words.get(run) {
                out.extend_from_slice(&self.terms[at as usize..(at + n) as usize]);
                return;
            }
            let at = self.terms.len();
            let mut emit = |t: &str| {
                let id = book.number(t);
                self.terms.push(id);
                out.push(id);
            };
            if korean {
                hangul_terms(run, &mut emit);
            } else {
                ascii_terms(run, buf, &mut emit);
            }
            let n = self.terms.len() - at;
            self.words.insert(run, (at as u32, n as u32));
        });
    }
}

/// The texts [`Seen::text_terms_kept`] keeps the terms of.
#[derive(Clone, Copy)]
enum Kept {
    Prefix,
    File,
}

/// The terms of a range of functions added on a thread of its own, numbered in the order they are
/// first seen, in a few large buffers rather than an allocation per term and per posting list: the
/// thread that puts it in after the others copies each term's postings in one piece, and frees a
/// few buffers rather than one per term.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Part {
    /// a term's hash → its number, for the first term with that hash
    by_hash: FxHashMap<u64, u32>,
    /// the terms whose hash a term before them has
    clash: FxHashMap<Box<str>, u32>,
    /// the terms one after another, and where each ends
    text: String,
    ends: Vec<u32>,
    /// (term, its counts in a function), in function order
    counts: Vec<(u32, Posting)>,
    /// where in `counts` each term's last is (`u32::MAX` before the first)
    last: Vec<u32>,
    lens: Vec<[u16; FIELDS]>,
    total: [f64; FIELDS],
}

/// A [`Part`] with its counts in term order: term `k`'s postings are
/// `postings[starts[k]..starts[k + 1]]`.
#[cfg(not(target_arch = "wasm32"))]
struct Sorted {
    text: String,
    ends: Vec<u32>,
    starts: Vec<u32>,
    postings: Vec<Posting>,
    lens: Vec<[u16; FIELDS]>,
    total: [f64; FIELDS],
}

#[cfg(not(target_arch = "wasm32"))]
impl Part {
    fn term(&self, k: u32) -> &str {
        let k = k as usize;
        let start = if k == 0 { 0 } else { self.ends[k - 1] as usize };
        &self.text[start..self.ends[k] as usize]
    }

    /// The counts by term, each term's in function order.
    fn sorted(self) -> Sorted {
        let mut starts = vec![0u32; self.ends.len() + 1];
        for (k, _) in &self.counts {
            starts[*k as usize + 1] += 1;
        }
        for k in 1..starts.len() {
            starts[k] += starts[k - 1];
        }
        let mut at = starts.clone();
        let mut postings = vec![(0, [0; FIELDS]); self.counts.len()];
        for &(k, p) in &self.counts {
            let i = &mut at[k as usize];
            postings[*i as usize] = p;
            *i += 1;
        }
        Sorted {
            text: self.text,
            ends: self.ends,
            starts,
            postings,
            lens: self.lens,
            total: self.total,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Book for Part {
    fn number(&mut self, t: &str) -> u32 {
        use std::hash::BuildHasher;
        let h = atlas_model::fx::FxBuild::default().hash_one(t);
        let next = self.ends.len() as u32;
        if let Some(&k) = self.by_hash.get(&h) {
            if self.term(k) == t {
                return k;
            }
            if let Some(&k) = self.clash.get(t) {
                return k;
            }
            self.clash.insert(t.into(), next);
        } else {
            self.by_hash.insert(h, next);
        }
        self.text.push_str(t);
        self.ends.push(self.text.len() as u32);
        self.last.push(u32::MAX);
        next
    }

    fn count(&mut self, k: u32, d: u32, field: usize) {
        let last = &mut self.last[k as usize];
        if *last == u32::MAX || self.counts[*last as usize].1.0 != d {
            *last = self.counts.len() as u32;
            self.counts.push((k, (d, [0; FIELDS])));
        }
        let c = &mut self.counts[*last as usize].1.1[field];
        *c = c.saturating_add(1);
    }

    fn lengths(&mut self, len: [u16; FIELDS]) {
        for (t, l) in self.total.iter_mut().zip(len) {
            *t += f64::from(l);
        }
        self.lens.push(len);
    }
}

impl Terms {
    /// Puts `part`, the terms of the functions right after this one's, after them. Its terms are
    /// taken in its order, so those new here are numbered in the order they are first seen over
    /// both; a term's postings are this one's and then the part's, in function order. The lengths
    /// are whole numbers, so their totals are exact in any order.
    #[cfg(not(target_arch = "wasm32"))]
    fn append(&mut self, part: &Sorted) {
        let mut start = 0;
        for (k, &end) in part.ends.iter().enumerate() {
            let id = self.number(&part.text[start..end as usize]);
            start = end as usize;
            let (a, b) = (part.starts[k] as usize, part.starts[k + 1] as usize);
            self.postings[id as usize].extend_from_slice(&part.postings[a..b]);
        }
        self.lens.extend_from_slice(&part.lens);
        for (a, b) in self.total.iter_mut().zip(part.total) {
            *a += b;
        }
    }
}

impl<'s> SearchIndex<'s> {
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
    fn destructors_and_operators_are_one_run() {
        assert_eq!(tokens("~Foo"), ["~foo", "foo"]);
        assert_eq!(
            tokens("Cache::~BlockCache()"),
            ["cache", "~blockcache", "block", "blockcache"]
        );
        assert_eq!(tokens("operator|="), ["operator|=", "operator"]);
        assert_eq!(
            tokens("Mask::operator<=>(const Mask&)"),
            ["mask", "operator<=>", "operator", "const"]
        );
        for op in OPERATORS {
            assert_eq!(
                tokens(&format!("operator{op}x")),
                [&format!("operator{op}"), "operator"],
                "{op}"
            );
        }
        // not a name: a ~ or a symbol away from its word, and other words before a symbol
        assert_eq!(
            tokens("a ~ b, ~1 operator == cooperator=="),
            ["operator", "cooperator"]
        );
        let words: Vec<Vec<String>> = query_words("~Foo operator|=")
            .into_iter()
            .map(|w| w.0)
            .collect();
        assert_eq!(words, [["~foo", "foo"], ["operator|=", "operator"]]);
    }

    /// Functions `(name, file)`, each its own id, with no edges and no commands.
    fn named(names: &[(&str, &str)]) -> atlas_model::Atlas {
        let functions: Vec<serde_json::Value> = (names.iter().enumerate())
            .map(|(i, (name, file))| {
                serde_json::json!({"id": format!("f{i}"), "crate": "app", "name": name, "file": file,
                                   "line": 1, "code": "", "hash": ""})
            })
            .collect();
        atlas_model::Atlas::from_value(serde_json::json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": [], "commands": []},
        }))
        .expect("atlas")
    }

    fn first<'a>(atlas: &'a atlas_model::Atlas, query: &str) -> &'a str {
        let hits = search(atlas_model::History::new(atlas).snapshot(0), query);
        &hits
            .first()
            .unwrap_or_else(|| panic!("no hit: {query}"))
            .function
            .name
    }

    #[test]
    fn a_destructor_or_operator_asked_by_name_comes_first() {
        let mut names = vec![("Foo::Foo", "a.cc"), ("Foo", "a.cc"), ("foo", "a.cc")];
        names.extend((0..20).map(|_| ("Foo::operator==", "a.cc")));
        names.extend([
            ("FooBar::~FooBar", "a.cc"),
            ("Foo::operator|", "a.cc"),
            ("Foo::operator|=", "a.cc"),
        ]);
        names.push(("LongerNameOf::Foo::~Foo", "a.cc"));
        let atlas = named(&names);
        assert_eq!(first(&atlas, "~Foo"), "LongerNameOf::Foo::~Foo");
        assert_eq!(first(&atlas, "operator|="), "Foo::operator|=");
        assert_eq!(first(&atlas, "Foo operator|"), "Foo::operator|");
    }

    #[test]
    fn search_in_filters_before_the_top_candidates_are_taken() {
        let mut names: Vec<(&str, &str)> = (0..30).map(|_| ("flush", "src/a.cc")).collect();
        names.push(("flush_all_of_the_pending_buffers", "lib/b.cc"));
        let atlas = named(&names);
        let view = crate::View::new(atlas_model::History::new(&atlas).snapshot(0));
        assert!(
            view.search("flush")
                .iter()
                .all(|h| h.function.file == "src/a.cc")
        );
        let lib = view.search_in("flush", |f| f.file.starts_with("lib/"));
        let found: Vec<&str> = lib.iter().map(|h| h.function.name.as_str()).collect();
        assert_eq!(found, ["flush_all_of_the_pending_buffers"]);
        assert_eq!(view.search_in("flush", |_| true), view.search("flush"));
    }

    /// The terms and postings of the functions added from `atlas`'s last snapshot in `parts` ranges
    /// at a time, `step` functions at a time.
    fn terms_in_parts(path: &str, atlas: &atlas_model::Atlas, cases: &[(usize, usize)]) {
        let engine = crate::Engine::new(atlas).expect("engine");
        let h = engine.history();
        let snapshot = h.snapshot(h.len() - 1);
        let n = snapshot.functions.len();
        let mut one = SearchIndex::empty(&snapshot);
        (one.seen).add(&mut one.t, &one.functions, 0, n);
        for &(parts, step) in cases {
            let mut ix = SearchIndex::empty(&snapshot);
            while ix.done < n {
                let end = (ix.done + step).min(n);
                ix.add_parts(end, parts);
                ix.done = end;
            }
            assert!(ix.t == one.t, "{path}: {parts} parts, {step} at a time");
        }
    }

    /// Functions shared out among threads, in any number of parts and steps, are numbered and
    /// posted as when one thread adds them one after another.
    #[test]
    fn functions_added_in_parts_index_the_same() {
        let cases = [
            (2, usize::MAX),
            (3, usize::MAX),
            (7, usize::MAX),
            (2, 5),
            (4, 7),
            (9, 3),
        ];
        // destructors and operators: runs remembered per part, the same terms in the same order
        let names = [
            "Foo::~Foo",
            "Foo::operator|=",
            "Bar::~Bar",
            "Bar::operator|=",
            "Foo::operator()",
            "~Foo",
        ];
        let names: Vec<(&str, &str)> = (0..60).map(|i| (names[i % names.len()], "a.cc")).collect();
        terms_in_parts("symbols", &named(&names), &cases);
        for name in [
            "strata",
            "synth-small",
            "extract-svc",
            "cpp-synth",
            "statechart-strata",
        ] {
            let path = format!(
                "{}/../../fixtures/{name}/atlas-data.json",
                env!("CARGO_MANIFEST_DIR")
            );
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            let atlas = atlas_model::Atlas::from_json(&text).expect("atlas");
            terms_in_parts(&path, &atlas, &cases);
        }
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
