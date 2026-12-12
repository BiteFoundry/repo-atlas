use super::terms::{ascii_terms, hangul_terms};
use super::*;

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
    /// work is cut and wherever it is done. Where there are threads, from twice `PART_MIN`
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
    pub(super) fn add_parts(&mut self, end: usize, parts: usize) {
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
    pub(super) fn add(
        &mut self,
        book: &mut impl Book,
        functions: &[&'s Function],
        from: usize,
        to: usize,
    ) {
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

    /// The term numbers of `text` (`terms::analyze`) onto `out`, each run's (but a lowercase word's)
    /// found again when it was seen before. A run seen for the first time numbers its new terms in
    /// order, as `terms::analyze` with [`Book::number`] would.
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
}
