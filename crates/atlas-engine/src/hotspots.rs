//! On-the-fly static complexity/fan-in/fan-out metrics and weighted hotspot ranking (C9).
//! Static metrics are computed once per snapshot (cached in MCP `Session`'s `OnceCell`) without
//! adding any bytes to `atlas-data.json`.

use crate::View;
use crate::sidecar::{HistoryFileMetric, MetricsSidecar, ProfileMetric};
use atlas_model::fx::{FxHashMap, FxHashSet};
use atlas_model::schema::{Atlas, Function};
use serde::{Deserialize, Serialize};
use std::array::from_fn;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::path::Path;

/// Static metrics computed on the fly from `Function.code` and the call graph.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticMetrics {
    pub lines: u32,
    pub cyclomatic: u32,
    pub max_nesting: u32,
    pub params: u32,
    /// Deepest nesting of `for`, `while`, `loop` and `do` statements with a braced or
    /// single-statement body.
    pub loop_depth: u32,
    pub fan_in: u32,
    pub fan_out: u32,
}

impl StaticMetrics {
    /// One function's metrics from its code alone, or from its stored `metrics` when the code
    /// was stripped (fan-in and fan-out stay 0).
    pub fn of(f: &Function) -> Self {
        function_metrics(f)
    }
}

/// Precomputed per-function static metrics for one loaded snapshot.
#[derive(Debug, Clone, Default)]
pub struct StaticMetricsIndex {
    pub by_id: FxHashMap<String, StaticMetrics>,
    /// The functions whose code was read and has no loop, so that [`scan_loop_hot_ops`] finds
    /// nothing in it.
    pub(crate) loopless: FxHashSet<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotspotSort {
    #[default]
    Score,
    Complexity,
    FanIn,
    FanOut,
    Churn,
    Profile,
    Lines,
}

impl HotspotSort {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "score" => Some(Self::Score),
            "complexity" => Some(Self::Complexity),
            "fan_in" | "fanIn" => Some(Self::FanIn),
            "fan_out" | "fanOut" => Some(Self::FanOut),
            "churn" => Some(Self::Churn),
            "profile" => Some(Self::Profile),
            "lines" => Some(Self::Lines),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Score => "score",
            Self::Complexity => "complexity",
            Self::FanIn => "fan_in",
            Self::FanOut => "fan_out",
            Self::Churn => "churn",
            Self::Profile => "profile",
            Self::Lines => "lines",
        }
    }
}

/// Non-negative weights for hotspot composite scoring.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotspotWeights {
    pub complexity: f64,
    pub fan_in: f64,
    pub fan_out: f64,
    pub churn: f64,
    pub profile: f64,
}

impl Default for HotspotWeights {
    fn default() -> Self {
        Self {
            complexity: 0.30,
            fan_in: 0.25,
            fan_out: 0.15,
            churn: 0.15,
            profile: 0.15,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HotspotOptions {
    /// Optional repo-relative file prefix filter (e.g. `"src/db/"`).
    pub scope_prefix: Option<String>,
    /// Optional crate/target filter.
    pub krate: Option<String>,
    /// Optional minimum line count filter.
    pub min_lines: Option<u32>,
    pub sort_by: HotspotSort,
    pub weights: HotspotWeights,
}

impl Default for HotspotOptions {
    fn default() -> Self {
        Self {
            scope_prefix: None,
            krate: None,
            min_lines: None,
            sort_by: HotspotSort::Score,
            weights: HotspotWeights::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotspotFactor {
    pub name: String,
    pub normalized: f64,
    pub weight: f64,
    pub contribution: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotspotRow {
    pub id: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    #[serde(rename = "crate")]
    pub krate: String,
    pub score: f64,
    pub metrics: StaticMetrics,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryFileMetric>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<String>,
    pub factors: Vec<HotspotFactor>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotspotsResult {
    pub total_candidates: usize,
    pub rows: Vec<HotspotRow>,
    pub has_profile: bool,
    pub has_history: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_granularity: Option<String>,
}

/// Computes static complexity + fan-in/fan-out for every function in `view`: metrics read from
/// `Function.code` without comments and literals, and the snapshot's edges out of and into it.
pub fn compute_static_metrics(atlas: &Atlas, view: &View<'_>) -> StaticMetricsIndex {
    let _ = atlas;
    let functions = &view.snapshot.functions;
    let listed: Vec<&Function> = functions.values().copied().collect();
    let measured = map_functions(&listed, measure);
    let mut index = StaticMetricsIndex::default();
    index.by_id.reserve(listed.len());
    // the graph's nodes are the snapshot's functions, in this order, then other edge targets
    for (n, (id, (mut m, loops))) in (0..).zip(functions.keys().zip(measured)) {
        (m.fan_in, m.fan_out) = view.graph.degrees(n);
        if !loops {
            index.loopless.insert(id.to_string());
        }
        index.by_id.insert(id.to_string(), m);
    }
    index
}

/// `of` each function, in order. A long list is split between threads; where there are none
/// (WebAssembly) `available_parallelism` is an error.
pub(crate) fn map_functions<T: Send>(
    functions: &[&Function],
    of: impl Fn(&Function) -> T + Sync,
) -> Vec<T> {
    let all = |part: &[&Function]| -> Vec<T> { part.iter().map(|f| of(f)).collect() };
    if functions.len() < 256 {
        return all(functions);
    }
    static THREADS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let threads =
        *THREADS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8)));
    if threads == 1 {
        return all(functions);
    }
    let all = &all;
    std::thread::scope(|s| {
        let parts: Vec<_> = (functions.chunks(functions.len().div_ceil(threads)))
            .map(|part| s.spawn(move || all(part)))
            .collect();
        let join = |t: std::thread::ScopedJoinHandle<'_, _>| {
            t.join().unwrap_or_else(|p| std::panic::resume_unwind(p))
        };
        parts.into_iter().flat_map(join).collect()
    })
}

/// Ranks hotspot functions by composite static + optional profile/history/OWNERS score. Each
/// signal is divided by its largest value among the filtered candidates and the weights are spread
/// over the dimensions that have data, so a score runs 0..=100 with or without a sidecar. A
/// function missing from `static_index` is measured here, without fan-in or fan-out.
pub fn hotspots(
    atlas: &Atlas,
    view: &View<'_>,
    static_index: &StaticMetricsIndex,
    metrics: Option<&MetricsSidecar>,
    opts: &HotspotOptions,
) -> HotspotsResult {
    let _ = atlas;
    const FACTORS: [&str; 5] = ["complexity", "fan_in", "fan_out", "churn", "profile"];
    let weights = shares(&opts.weights, metrics);
    let rows: Vec<HotspotRow> = HotspotsResult::ranked(view, static_index, metrics, opts)
        .into_iter()
        .map(|r| HotspotRow {
            id: r.id.to_string(),
            name: r.f.name.clone(),
            file: r.f.file.clone(),
            line: r.f.line,
            krate: r.f.krate.clone(),
            score: r.score,
            metrics: r.metrics,
            profile: r.profile.cloned(),
            history: r.history.cloned(),
            owners: r.history.map(|h| h.owners.clone()).unwrap_or_default(),
            factors: (FACTORS.iter().zip(weights).zip(r.norms))
                .filter(|&((_, w), _)| w > 0.0)
                .map(|((name, w), n)| HotspotFactor {
                    name: (*name).to_string(),
                    normalized: round(n, 4),
                    weight: round(w, 4),
                    contribution: round(100.0 * w * n, 2),
                })
                .collect(),
        })
        .collect();
    let has_history = metrics.is_some_and(|m| !m.history.is_empty());
    HotspotsResult {
        total_candidates: rows.len(),
        rows,
        has_profile: metrics.is_some_and(|m| !m.profile.is_empty()),
        has_history,
        history_granularity: metrics
            .and_then(|m| m.history_granularity.clone())
            .or_else(|| has_history.then(|| "file".to_string())),
    }
}

/// A row of [`hotspots`] before anything is copied or its factors are written out.
#[derive(Debug, Clone)]
pub struct RankedHotspot<'a> {
    pub id: &'a str,
    pub score: f64,
    pub metrics: StaticMetrics,
    pub profile: Option<&'a ProfileMetric>,
    history: Option<&'a HistoryFileMetric>,
    f: &'a Function,
    /// Each factor's value, 0..=1.
    norms: [f64; 5],
}

impl HotspotsResult {
    /// The rows of [`hotspots`], in its order, for a caller that needs only what ranks them.
    pub fn ranked<'a>(
        view: &'a View<'_>,
        static_index: &StaticMetricsIndex,
        metrics: Option<&'a MetricsSidecar>,
        opts: &HotspotOptions,
    ) -> Vec<RankedHotspot<'a>> {
        let prefix = norm_path(opts.scope_prefix.as_deref().unwrap_or_default());
        let mut rows = Vec::new();
        for (&id, &f) in &view.snapshot.functions {
            let in_crate = opts.krate.as_ref().is_none_or(|k| f.krate == *k);
            let in_scope = || prefix.is_empty() || norm_path(&f.file).starts_with(&*prefix);
            if !in_crate || !in_scope() {
                continue;
            }
            let cached = static_index.by_id.get(id).copied();
            let m = cached.unwrap_or_else(|| function_metrics(f));
            if opts.min_lines.is_some_and(|min| m.lines < min) {
                continue;
            }
            let profile = metrics
                .and_then(|s| (s.profile.get(id)).or_else(|| s.profile.get(f.symbol.as_deref()?)));
            let history = metrics.and_then(|s| {
                (s.history.get(&f.file)).or_else(|| s.history.get(&*norm_path(&f.file)))
            });
            rows.push(RankedHotspot {
                id,
                score: 0.0,
                metrics: m,
                profile,
                history,
                f,
                norms: [0.0; 5],
            });
        }
        score(&mut rows, shares(&opts.weights, metrics));
        sort(&mut rows, opts.sort_by);
        rows
    }
}

/// One function's metrics from its code alone (fan-in and fan-out stay 0).
fn function_metrics(f: &Function) -> StaticMetrics {
    measure(f).0
}

/// [`function_metrics`], and whether the code has a loop.
fn measure(f: &Function) -> (StaticMetrics, bool) {
    let lines = match f.end_line {
        Some(end) if end >= f.line => (end - f.line).saturating_add(1),
        _ if f.code.is_empty() => 1,
        _ => f.code.lines().count() as u32,
    };
    // `--no-code` data: the body is gone and what was measured from it is stored
    if f.code.is_empty()
        && let Some(m) = &f.metrics
    {
        let stored = StaticMetrics {
            lines,
            cyclomatic: m.cyclomatic,
            max_nesting: m.max_nesting,
            params: m.params,
            loop_depth: m.loop_depth.unwrap_or(0),
            ..StaticMetrics::default()
        };
        return (stored, false);
    }
    let code = f.code.as_bytes();
    let (cyclomatic, max_nesting, loop_depth, body, loops) = branches_and_nesting(code);
    let params = params(code, body, &f.name);
    let metrics = StaticMetrics {
        lines,
        cyclomatic,
        max_nesting,
        params,
        loop_depth,
        ..StaticMetrics::default()
    };
    (metrics, loops)
}

pub(crate) fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// The first `pat` in `s` at or after `from`.
fn find(s: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    let k = s.get(from..)?.windows(pat.len()).position(|w| w == pat)?;
    Some(from + k)
}

/// The end (exclusive) of the comment, string literal or char literal that starts at `i`, which is
/// not inside of one. Every delimiter is ASCII, and no byte of a multi-byte UTF-8 character is.
fn literal_end(s: &[u8], i: usize) -> Option<usize> {
    match (s[i], s.get(i + 1)) {
        (b'/', Some(b'/')) => Some(find(s, i, b"\n").unwrap_or(s.len())),
        (b'/', Some(b'*')) => Some(find(s, i + 2, b"*/").map_or(s.len(), |k| k + 2)),
        (b'"', _) => Some(string_end(s, i)),
        (b'\'', _) => char_end(s, i),
        _ => None,
    }
}

/// The bytes of the code from `i` on, with a space for every byte of a comment, string literal or
/// char literal (a newline stays), so that what they spell is not counted and the tokens around
/// them stay apart.
#[derive(Clone)]
struct Code<'a> {
    s: &'a [u8],
    /// The next byte.
    i: usize,
    /// The end of the last literal.
    blank: usize,
}

impl<'a> Code<'a> {
    /// `i` is not inside of a literal.
    fn at(s: &'a [u8], i: usize) -> Self {
        Self { s, i, blank: i }
    }
}

impl Iterator for Code<'_> {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        let c = *self.s.get(self.i)?;
        if self.i >= self.blank {
            self.blank = literal_end(self.s, self.i).unwrap_or(self.i);
        }
        self.i += 1;
        Some(if self.i <= self.blank && c != b'\n' {
            b' '
        } else {
            c
        })
    }
}

/// `code` with its comments and literals blanked out, every byte at its old place.
pub(crate) fn blanked(code: &str) -> String {
    String::from_utf8_lossy(&Code::at(code.as_bytes(), 0).collect::<Vec<_>>()).into_owned()
}

/// The end (exclusive) of the string literal whose opening quote is at `q`: past the closing
/// delimiter of a raw string (Rust `r#"…"#`, `br`, `cr`; C++ `R"d(…)d"`, `u8R`, `uR`, `UR`, `LR`),
/// else past the next quote no backslash escapes. An unterminated one runs to the end.
fn string_end(s: &[u8], q: usize) -> usize {
    let hashes = s[..q].iter().rev().take_while(|&&c| c == b'#').count();
    let prefix_end = q - hashes;
    let before = s[..prefix_end].iter().rposition(|&c| !is_ident(c));
    let close = match &s[before.map_or(0, |k| k + 1)..prefix_end] {
        b"r" | b"br" | b"cr" => [vec![b'"'], vec![b'#'; hashes]].concat(),
        // the delimiter: at most 16 characters before `(`
        b"R" | b"u8R" | b"uR" | b"UR" | b"LR" if hashes == 0 => {
            match s[q + 1..].iter().take(17).position(|&c| c == b'(') {
                Some(d) if !s[q + 1..q + 1 + d].contains(&b'"') => {
                    [&b")"[..], &s[q + 1..q + 1 + d], &b"\""[..]].concat()
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    };
    if !close.is_empty() {
        return find(s, q + 1, &close).map_or(s.len(), |k| k + close.len());
    }
    let mut k = q + 1;
    while k < s.len() && s[k] != b'"' {
        k += if s[k] == b'\\' { 2 } else { 1 };
    }
    (k + 1).min(s.len())
}

/// The end (exclusive) of the char literal whose opening quote is at `q` (`'a'`, `'é'`, `'\n'`,
/// `'\''`, `'\x1b'`), or None for a quote that opens none: a Rust lifetime or label (`'a`,
/// `'static`), a C++14 digit separator (`1'000`).
fn char_end(s: &[u8], q: usize) -> Option<usize> {
    let c = *s.get(q + 1)?;
    if c == b'\\' {
        // the closing quote comes after the escaped character, on the same line
        let mut rest = s.get(q + 3..)?.iter().take_while(|&&b| b != b'\n');
        return Some(q + 4 + rest.position(|&b| b == b'\'')?);
    }
    let len = (c.leading_ones() as usize).max(1);
    let closed = !matches!(c, b'\'' | b'\n') && s.get(q + 1 + len) == Some(&b'\'');
    closed.then_some(q + 2 + len)
}

// Both scans consume identifiers and enter/leave loop bodies at the same positions.
#[derive(Default)]
struct Loops<'a> {
    parens: u32,
    depth: u32,
    // Loops awaiting a body: parenthesis depth, brace depth and keyword.
    waiting: Vec<(u32, u32, &'a [u8])>,
    // Open loop blocks: inner brace depth and whether the keyword was `do`.
    looping: Vec<(u32, bool)>,
    after_do: bool,
    // Whether there was a loop. Up to the first one every scan is in the same state, so all agree.
    any: bool,
}

impl<'a> Loops<'a> {
    fn word(&mut self, s: &'a [u8], i: &mut usize) -> &'a [u8] {
        let start = *i;
        while *i < s.len() && is_ident(s[*i]) {
            *i += 1;
        }
        let word = &s[start..*i];
        let next = |i| Code::at(s, i).find(|c| !c.is_ascii_whitespace());
        let is_loop = match word {
            b"for" => next(*i) != Some(b'<'),
            b"while" => !self.after_do,
            b"loop" => next(*i) == Some(b'{'),
            b"do" => true,
            _ => false,
        };
        if is_loop {
            self.waiting.push((self.parens, self.depth, word));
            self.any = true;
        }
        self.after_do = false;
        word
    }

    fn hot_op_depth(&self, rust: bool) -> u32 {
        let in_header = |w: &&(u32, u32, &[u8])| w.2 != b"for" || (!rust && w.0 == self.parens);
        (self.looping.len() + self.waiting.iter().filter(in_header).count()) as u32
    }

    /// Keeps the waiting loops for which `keep` is true; most of the time there are none.
    fn keep_waiting(&mut self, keep: impl Fn(&(u32, u32, &[u8])) -> bool) {
        if !self.waiting.is_empty() {
            self.waiting.retain(|w| keep(w));
        }
    }

    fn punctuation(&mut self, c: u8) {
        self.after_do &= c.is_ascii_whitespace();
        let (parens, depth) = (self.parens, self.depth);
        let here = |w: &(u32, u32, &[u8])| (w.0, w.1) == (parens, depth);
        match c {
            b'{' => {
                while let Some(w) = self.waiting.pop_if(|w| here(w)) {
                    self.looping.push((depth + 1, w.2 == b"do"));
                }
                self.depth += 1;
            }
            b'}' => {
                while let Some((_, was_do)) = self.looping.pop_if(|l| l.0 == depth) {
                    self.after_do = was_do;
                }
                let depth = depth.saturating_sub(1);
                self.depth = depth;
                self.keep_waiting(|w| w.1 <= depth);
            }
            b'(' | b'[' => self.parens += 1,
            b')' | b']' => {
                let parens = parens.saturating_sub(1);
                self.parens = parens;
                self.keep_waiting(|w| w.0 <= parens);
            }
            b';' => self.keep_waiting(|w| !here(w)),
            _ => {}
        }
    }
}

/// McCabe's number (1, plus one per `if`, `for`, `while`, `case`, `catch`, `&&`, `||` and `?`,
/// with `??` once), the deepest `{` nesting inside the body's own braces, the deepest nesting of
/// loops, where the first `{` is (the end without one), and whether there is any loop, counted or
/// not. Comments and literals are passed over.
///
/// A loop is `for` (not Rust's `for<'a>`), `while` (not the one closing a `do` block), `do`, or
/// `loop` right before `{`. Its body is the first `{` block at the keyword's own parenthesis
/// depth, so a closure in its header is not, or else the statement up to the first `;` there.
/// A `:` there first (Python, whose bodies have no braces) means it is not counted.
fn branches_and_nesting(s: &[u8]) -> (u32, u32, u32, usize, bool) {
    let (mut branches, mut deepest, mut loops, mut body) = (1, 0u32, 0, s.len());
    let mut state = Loops::default();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if is_ident(c) {
            let word = state.word(s, &mut i);
            if matches!(word, b"if" | b"for" | b"while" | b"case" | b"catch") {
                branches += 1;
            }
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if let Some(end) = literal_end(s, i) {
            i = end;
            continue;
        }
        let (parens, depth) = (state.parens, state.depth);
        let here = |w: &(u32, u32, &[u8])| (w.0, w.1) == (parens, depth);
        match (c, s.get(i + 1).copied()) {
            (b'&', Some(b'&')) | (b'|', Some(b'|')) | (b'?', Some(b'?')) => {
                branches += 1;
                i += 1;
            }
            (b'?', _) => branches += 1,
            (b';', _) => {
                let body = state.waiting.iter().filter(|w| here(w)).count();
                loops = loops.max(state.looping.len() + body);
            }
            (b':', Some(b':')) => i += 1,
            (b':', _) => state.keep_waiting(|w| !here(w)),
            _ => {}
        }
        state.punctuation(c);
        if c == b'{' {
            body = body.min(i);
            loops = loops.max(state.looping.len());
            deepest = deepest.max(state.depth);
        }
        i += 1;
    }
    (
        branches,
        deepest.saturating_sub(1),
        loops as u32,
        body,
        state.any,
    )
}

/// A heap allocation, a lock or blocking file I/O written inside a loop.
pub(crate) struct LoopHotOp {
    /// `alloc`, `lock` or `io`.
    pub kind: &'static str,
    /// What was matched, without its opening delimiter: `.clone`, `format!`, `malloc`, `new`.
    pub op: &'static str,
    pub line: u32,
    pub loop_depth: u32,
}

type HotOps = [(&'static str, &'static [&'static str])];

const RUST_HOT_OPS: &HotOps = &[
    (
        "alloc",
        &[
            ".clone(",
            ".to_string(",
            ".to_owned(",
            "format!(",
            "vec![",
            "Vec::new(",
            "Vec::with_capacity(",
            "String::new(",
            "String::from(",
            "Box::new(",
            "Regex::new(",
        ],
    ),
    ("lock", &[".lock(", ".try_lock("]),
    (
        "io",
        &[
            "File::open(",
            "File::create(",
            "fs::read(",
            "fs::read_to_string(",
            "fs::write(",
            "OpenOptions::new(",
        ],
    ),
];

/// Calls written with their `.`.
const C_MEMBER_OPS: &HotOps = &[
    (
        "alloc",
        &[
            ".push_back(",
            ".emplace_back(",
            ".insert(",
            ".resize(",
            ".append(",
        ],
    ),
    ("lock", &[".lock("]),
];

/// C functions: only the global ones, also when written `std::malloc` or `::fopen`.
const C_FREE_OPS: &HotOps = &[
    ("alloc", &["malloc(", "calloc(", "realloc(", "strdup("]),
    (
        "lock",
        &[
            "pthread_mutex_lock(",
            "pthread_rwlock_rdlock(",
            "pthread_rwlock_wrlock(",
        ],
    ),
    (
        "io",
        &[
            "fopen(",
            "fread(",
            "fwrite(",
            "fsync(",
            "fdatasync(",
            "stat(",
            "lstat(",
            "access(",
            "gzopen(",
            "gzread(",
            "uncompress(",
            "inflate(",
            "realpath(",
            "unzOpen(",
        ],
    ),
];

/// C++ library types and functions, after any namespace.
const CPP_HOT_OPS: &HotOps = &[
    (
        "alloc",
        &[
            "make_shared<",
            "make_unique<",
            "std::string(",
            "std::vector<",
            "std::to_string(",
            "std::ostringstream",
            "std::stringstream",
            "std::regex",
        ],
    ),
    ("lock", &["lock_guard<", "unique_lock<", "scoped_lock<"]),
    (
        "io",
        &[
            "ifstream(",
            "ofstream(",
            "std::filesystem::exists(",
            "std::filesystem::status(",
        ],
    ),
];

/// The hot operation that starts at `i`, a `.` or the first byte of a word. In C/C++ that is also
/// `new` before a type, but not placement `new (` nor a member named `new`.
fn hot_op(s: &[u8], i: usize, rust: bool) -> Option<(&'static str, &'static str)> {
    if !rust && word_at(s, i, b"new") {
        let (before, mut after) = (&s[..i], Code::at(s, i + 3));
        let member = [&b"."[..], b"->", b"::"]
            .iter()
            .any(|m| before.ends_with(m));
        let type_start = |c: u8| c.is_ascii_alphabetic() || c == b'_' || c == b':';
        let typed = after.next().is_some_and(|c| c.is_ascii_whitespace())
            && (after.find(|c| !c.is_ascii_whitespace())).is_some_and(type_start);
        return (typed && !member).then_some(("alloc", "new"));
    }
    let listed = |table: &HotOps| {
        table.iter().find_map(|(kind, pats)| {
            pats.iter().find_map(|p| {
                let after = s[i..].strip_prefix(p.as_bytes())?;
                let name = p.strip_suffix(['(', '<', '[']);
                // a name without its delimiter has to end there
                let whole = name.is_some() || !after.first().is_some_and(|&c| is_ident(c));
                whole.then_some((*kind, name.unwrap_or(p)))
            })
        })
    };
    if rust {
        return listed(RUST_HOT_OPS);
    }
    if s[i] == b'.' {
        return listed(C_MEMBER_OPS);
    }
    let before = &s[..i];
    if before.ends_with(b".") || before.ends_with(b">") {
        return None;
    }
    listed(CPP_HOT_OPS).or_else(|| {
        let global = before.strip_suffix(b"::").is_none_or(|scope| {
            let word = scope.iter().rev().take_while(|&&c| is_ident(c)).count();
            match &scope[scope.len() - word..] {
                b"" => !scope.ends_with(b">"),
                name => name == b"std",
            }
        });
        global.then(|| listed(C_FREE_OPS)).flatten()
    })
}

/// Where the path `a.b->c::name` starts, `k` being the start of its last name. None when it hangs on
/// something that is no name (`f().name`, `v[i].name`).
pub(crate) fn path_start(s: &[u8], mut k: usize) -> Option<usize> {
    loop {
        let before = &s[..k];
        let scope = before.ends_with(b"::");
        let end = match k {
            _ if scope || before.ends_with(b"->") => k - 2,
            _ if before.ends_with(b".") => k - 1,
            _ => return Some(k),
        };
        k = word_start(s, end);
        if k == end {
            return scope.then_some(end);
        }
    }
}

fn word_start(s: &[u8], end: usize) -> usize {
    end - s[..end].iter().rev().take_while(|&&c| is_ident(c)).count()
}

/// Whether the directive at the `#` at `i` is `#pragma omp critical`.
fn omp_critical(s: &[u8], i: usize) -> bool {
    let line = s[i + 1..].split(|&c| c == b'\n').next().unwrap_or_default();
    let mut words = (line.split(|&c| !is_ident(c))).filter(|w| !w.is_empty());
    [&b"pragma"[..], b"omp", b"critical"]
        .iter()
        .all(|w| words.next() == Some(w))
}

/// Whether `file` is Rust (true) or C/C++ (false) by its extension; None for any other language.
pub(crate) fn is_rust(file: &str) -> Option<bool> {
    let ext = Path::new(file).extension().and_then(|e| e.to_str());
    match ext.unwrap_or_default().to_ascii_lowercase().as_str() {
        "rs" => Some(true),
        "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => Some(false),
        _ => None,
    }
}

/// The heap allocations, locks and blocking file I/O written inside the loops of `code`, in source
/// order, each with its line (`base_line` is the first line's) and how many loops are around it.
/// The language is read from the extension of `file`: Rust or C/C++, nothing for any other.
///
/// A loop's body is found as in [`branches_and_nesting`]. What runs on every pass is inside too:
/// a `while` condition, and the single statement after a C `for (…)`. A Rust `for` header runs
/// once and a C `for (…)` header is left out whole. Growing `v` is left out where `v.reserve(…)`
/// stands before the loop, in a block around it, and no other `v` still in scope was declared since.
pub(crate) fn scan_loop_hot_ops(code: &str, base_line: u32, file: &str) -> Vec<LoopHotOp> {
    let Some(rust) = is_rust(file) else {
        return Vec::new();
    };
    // Not `loop_depth`, which is 0 for `while (p) q = p ? new T : r;`: only the count ends a loop at
    // the `:`. Without any of the keywords there is no loop for either.
    if !["for", "while", "do", "loop"]
        .iter()
        .any(|w| code.contains(w))
    {
        return Vec::new();
    }
    let s = code.as_bytes();
    let mut state = Loops::default();
    let mut line = base_line;
    let mut out = Vec::new();
    let mut reserved: Vec<Reserved> = Vec::new();
    let has_reserve = code.contains(".reserve(");
    let blank = if has_reserve {
        Code::at(s, 0).collect()
    } else {
        Vec::new()
    };
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'.' || is_ident(c) || (c == b'#' && !rust) {
            // what came after the header's name was in its statement too
            reserved.retain(|r| r.end > i);
            let loop_depth = state.hot_op_depth(rust);
            let receiver =
                || Some(&s[path_start(s, word_start(s, i))?..i]).filter(|r| !r.is_empty());
            if s[i..].starts_with(b".reserve(")
                && let Some(r) = receiver()
            {
                let end = reserved
                    .iter()
                    .rev()
                    .find(|v| v.outside.is_none() && v.name == first_name(r))
                    .map_or(usize::MAX, |v| v.end);
                reserved.push(Reserved {
                    name: r,
                    depth: state.depth,
                    end,
                    outside: Some(loop_depth),
                });
            }
            let grown = |op| {
                matches!(op, ".push_back" | ".emplace_back" | ".insert")
                    && receiver().is_some_and(|r| {
                        let of_r = |v: &Reserved| match v.outside {
                            Some(outside) => (v.name == r).then_some(Some(outside)),
                            None => (v.name == first_name(r)).then_some(None),
                        };
                        (reserved.iter().rev().filter_map(of_r))
                            .map_while(|outside| outside)
                            .any(|outside| outside < loop_depth)
                    })
            };
            let found = if c == b'#' {
                omp_critical(s, i).then_some(("lock", "#pragma omp critical"))
            } else {
                hot_op(s, i, rust)
            };
            if loop_depth > 0
                && let Some((kind, op)) = found
                && !grown(op)
            {
                out.push(LoopHotOp {
                    kind,
                    op,
                    line,
                    loop_depth,
                });
            }
        }
        if is_ident(c) {
            let start = i;
            let word = state.word(s, &mut i);
            if has_reserve && let Some(end) = declared_until(&blank, start, i) {
                reserved.push(Reserved {
                    name: word,
                    depth: state.depth,
                    end,
                    outside: None,
                });
            }
            continue;
        }
        if let Some(end) = literal_end(s, i) {
            line += s[i..end].iter().filter(|&&c| c == b'\n').count() as u32;
            i = end;
            continue;
        }
        if c == b'\n' {
            line += 1;
        }
        state.punctuation(c);
        if c == b'}' {
            reserved.retain(|r| r.depth <= state.depth);
        }
        i += 1;
    }
    out
}

/// What `.reserve(` was called on, or a name declared anew, which hides those before it.
struct Reserved<'a> {
    name: &'a [u8],
    /// The braces around it: it is gone when they close.
    depth: u32,
    /// Where it is gone before that: the end of the statement whose header declares it.
    end: usize,
    /// The loops around the `reserve`; none for a declaration.
    outside: Option<u32>,
}

/// The `(` that the code at `at` stands in, with no block of its own in between.
fn enclosing_paren(s: &[u8], at: usize) -> Option<usize> {
    let mut closed = 0u32;
    for (k, c) in s[..at].iter().enumerate().rev() {
        match c {
            b')' | b']' | b'}' => closed += 1,
            b'(' | b'[' | b'{' if closed > 0 => closed -= 1,
            b'(' => return Some(k),
            b'[' | b'{' => return None,
            _ => {}
        }
    }
    None
}

/// Where a name declared in the parentheses at `open` goes out of scope: at the end of the control
/// statement they are the header of, else of the block or statement after them (a parameter, a
/// macro that loops).
fn header_scope_end(s: &[u8], open: usize) -> usize {
    let word_before = |end: usize| {
        let end = s[..end].trim_ascii_end().len();
        word_start(s, end)
    };
    let mut start = word_before(open);
    if word_at(s, start, b"constexpr") {
        start = word_before(start);
    }
    if [&b"if"[..], b"for", b"while", b"switch"]
        .iter()
        .any(|w| word_at(s, start, w))
    {
        return statement_end(s, start);
    }
    let mut k = group_end(s, open);
    while k < s.len() {
        match s[k] {
            b'{' => return group_end(s, k),
            b';' => return k + 1,
            _ => k += 1,
        }
    }
    k
}

/// The end (exclusive) of the C/C++ statement at `at` of `s`, code [`blanked`] of literals, with
/// the statements it controls: `if (a) for (;;) f(); else { g(); }`.
fn statement_end(s: &[u8], mut at: usize) -> usize {
    let skip_space = |k: usize| s.len() - s[k..].trim_ascii_start().len();
    // the `if`s that may still have an `else` and the `do`s before their `while`
    let mut open: Vec<&[u8]> = Vec::new();
    loop {
        at = skip_space(at);
        let len = s[at..].iter().take_while(|&&c| is_ident(c)).count();
        let word = &s[at..at + len];
        if matches!(word, b"if" | b"do") {
            open.push(word);
        }
        match word {
            b"do" | b"else" | b"try" => {
                at += len;
                continue;
            }
            b"if" | b"for" | b"while" | b"switch" | b"catch" => {
                at = skip_space(at + len);
                if word_at(s, at, b"constexpr") {
                    at = skip_space(at + b"constexpr".len());
                }
                if s.get(at) == Some(&b'(') {
                    at = group_end(s, at);
                }
                continue;
            }
            _ => {}
        }
        // an attribute or a directive before the statement
        if s[at..].starts_with(b"[[") {
            at = group_end(s, at);
            continue;
        }
        if s.get(at) == Some(&b'#') {
            at = find(s, at, b"\n").unwrap_or(s.len());
            continue;
        }
        at = match s.get(at) {
            Some(b'{') => group_end(s, at),
            _ => simple_statement_end(s, at),
        };
        loop {
            let next = skip_space(at);
            if word_at(s, next, b"catch") {
                break;
            }
            let has_else = word_at(s, next, b"else");
            match open.pop() {
                None => return at,
                Some(b"if") if has_else => break,
                Some(b"if") => {}
                // the `while (…);` of a `do`
                Some(_) => at = simple_statement_end(s, next),
            }
        }
    }
}

/// Past the first `;` at or after `at` that is in no brackets, or up to the bracket that closes
/// around it.
fn simple_statement_end(s: &[u8], mut at: usize) -> usize {
    while let Some(c) = s.get(at) {
        match c {
            b';' => return at + 1,
            b'(' | b'[' | b'{' => at = group_end(s, at),
            b')' | b']' | b'}' => return at,
            _ => at += 1,
        }
    }
    at
}

/// Past the bracket that closes the one at `open`; the end of `s` when none does.
fn group_end(s: &[u8], open: usize) -> usize {
    let close = match s[open] {
        b'(' => b')',
        b'[' => b']',
        _ => b'}',
    };
    let mut depth = 0u32;
    for (k, &c) in s.iter().enumerate().skip(open) {
        if c == s[open] {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return k + 1;
            }
        }
    }
    s.len()
}

/// The variable a receiver starts with: `p` of `p->v`.
fn first_name(receiver: &[u8]) -> &[u8] {
    let len = receiver.iter().take_while(|&&c| is_ident(c)).count();
    &receiver[..len]
}

/// Whether the name at `start..end` of `s`, code [`blanked`] of literals, is declared there: only a
/// type stands between it and the start of its statement (`std::vector<int> &v = w;`,
/// `let mut v = w;`, `for (auto &v : vs)`). Gives where a name declared in parentheses goes out of
/// scope (see [`header_scope_end`]), and `usize::MAX` for one that stays as long as its block.
fn declared_until(s: &[u8], start: usize, end: usize) -> Option<usize> {
    const STATEMENTS: [&[u8]; 14] = [
        b"return",
        b"else",
        b"do",
        b"case",
        b"goto",
        b"new",
        b"delete",
        b"throw",
        b"co_return",
        b"co_yield",
        b"co_await",
        b"not",
        b"and",
        b"or",
    ];
    let head = s[..start].trim_ascii_end();
    let typed = |&c: &u8| is_ident(c) || matches!(c, b'>' | b'*' | b'&');
    if !head.last().is_some_and(typed) {
        return None;
    }
    let (mut angles, mut k) = (0u32, head.len());
    let before = loop {
        let Some(at) = k.checked_sub(1) else {
            break b';';
        };
        match head[at] {
            c @ (b';' | b'{' | b'}') => break c,
            b'(' if angles == 0 => break b'(',
            b'>' => angles += 1,
            b'<' => angles = angles.checked_sub(1)?,
            c if angles > 0
                || is_ident(c)
                || c.is_ascii_whitespace()
                || matches!(c, b':' | b'*' | b'&' | b'[' | b']') => {}
            _ => return None,
        }
        k = at;
    };
    let mut words = (head[k..].split(|&c| !is_ident(c))).filter(|w| !w.is_empty());
    let named = words.clone().next().is_some() && !words.any(|w| STATEMENTS.contains(&w));
    if angles > 0 || !named {
        return None;
    }
    let header = enclosing_paren(s, start);
    let after = s[end..].trim_ascii_start();
    let ends = match after.first()? {
        b'=' => after.get(1) != Some(&b'='),
        b':' => header.is_some() && after.get(1) != Some(&b':'),
        b',' => before != b'(',
        c => matches!(c, b';' | b'(' | b'{'),
    };
    ends.then(|| header.map_or(usize::MAX, |open| header_scope_end(s, open)))
}

/// How many parameters the function's own list holds (see [`list_start`]): `()` and `(void)` hold
/// none, and a trailing comma adds none. `body` is where the first `{` is.
fn params(s: &[u8], body: usize, name: &str) -> u32 {
    let Some(open) = list_start(&s[..body], name) else {
        return 0;
    };
    let list = Code::at(s, open + 1);
    let (mut parens, mut nest, mut count, mut item) = (0u32, 0u32, 0, false);
    let (mut len, mut last) = (s.len(), b'(');
    for (k, c) in list.clone().enumerate() {
        let before = std::mem::replace(&mut last, c);
        match c {
            b')' if parens == 0 => {
                len = k;
                break;
            }
            b'(' => parens += 1,
            b')' => parens -= 1,
            b'[' | b'{' | b'<' => nest += 1,
            b']' | b'}' => nest = nest.saturating_sub(1),
            b'>' if before != b'-' => nest = nest.saturating_sub(1),
            b',' if parens == 0 && nest == 0 => {
                count += u32::from(item);
                item = false;
                continue;
            }
            _ => {}
        }
        item |= !c.is_ascii_whitespace();
    }
    let mut text = list.take(len).skip_while(u8::is_ascii_whitespace);
    if b"void".iter().all(|&c| text.next() == Some(c)) && text.all(|c| c.is_ascii_whitespace()) {
        return 0;
    }
    count + u32::from(item)
}

/// Where the parameter list opens in the signature `head` (the code before the body's `{`): the
/// first `(` after the function's name, or after `operator` and its symbol, outside `<…>` and
/// `[…]` (template arguments, a lambda's captures); from the start when the name is not there.
pub(crate) fn list_start(head: &[u8], name: &str) -> Option<usize> {
    let is_operator = name.contains("operator")
        && (0..name.len()).any(|k| word_at(name.as_bytes(), k, b"operator"));
    if is_operator && let Some(mut code) = after_word(head, b"operator") {
        // past the symbol, which for `operator()` is a `()` of its own
        let first = code.find(|c| !c.is_ascii_whitespace())?;
        let open = code.i - 1;
        if first == b'(' && code.next() != Some(b')') {
            return Some(open);
        }
        code.find(|&c| c == b'(')?;
        return Some(code.i - 1);
    }
    let named = after_word(head, base_name(name).as_bytes());
    let mut code = named.unwrap_or(Code::at(head, 0));
    let (mut depth, mut last) = (0u32, b' ');
    while let Some(c) = code.next() {
        match c {
            b'(' if depth == 0 => return Some(code.i - 1),
            b'<' | b'[' => depth += 1,
            b']' => depth = depth.saturating_sub(1),
            b'>' if last != b'-' => depth = depth.saturating_sub(1),
            _ => {}
        }
        last = c;
    }
    None
}

/// The code after the first `word` that stands in `head` as a whole identifier.
fn after_word<'a>(head: &'a [u8], word: &[u8]) -> Option<Code<'a>> {
    let mut code = Code::at(head, 0);
    let mut last = b' ';
    loop {
        let mut rest = code.clone();
        let c = code.next()?;
        if !is_ident(last) && word.iter().all(|&w| rest.next() == Some(w)) {
            let after = rest.clone().next();
            if after.is_none_or(|c| !is_ident(c)) {
                return Some(rest);
            }
        }
        last = c;
    }
}

/// Whether `word` stands at `k` in `s` as a whole identifier.
fn word_at(s: &[u8], k: usize, word: &[u8]) -> bool {
    s[k..].starts_with(word)
        && (k == 0 || !is_ident(s[k - 1]))
        && s.get(k + word.len()).is_none_or(|&c| !is_ident(c))
}

/// The bare name: `ns::Cache<K>::get(const K &)` -> `get`, `Foo::~Foo` -> `Foo`.
pub(crate) fn base_name(name: &str) -> &str {
    let name = name.find('(').map_or(name, |k| &name[..k]);
    let last = name.rsplit([':', '.']).next().unwrap_or(name);
    last.trim_start_matches('~')
}

/// The weights spread over the factors that count, which add up to 1. A weight that is negative or
/// not finite counts as 0, churn and profile only with data.
fn shares(w: &HotspotWeights, metrics: Option<&MetricsSidecar>) -> [f64; 5] {
    let has_history = metrics.is_some_and(|m| !m.history.is_empty());
    let has_profile = metrics.is_some_and(|m| !m.profile.is_empty());
    let on = [true, true, true, has_history, has_profile];
    let raw = [w.complexity, w.fan_in, w.fan_out, w.churn, w.profile];
    let ok = |k: usize| on[k] && raw[k].is_finite();
    let raw: [f64; 5] = from_fn(|k| if ok(k) { raw[k].max(0.0) } else { 0.0 });
    let total: f64 = raw.iter().sum();
    raw.map(|w| if total > 0.0 { w / total } else { 0.0 })
}

/// Fills each row's score and the values it is made of.
fn score(rows: &mut [RankedHotspot<'_>], weights: [f64; 5]) {
    let mut top = [0.0_f64; 7];
    for r in rows.iter() {
        for (t, v) in top.iter_mut().zip(signals(r)) {
            *t = t.max(v);
        }
    }
    for r in rows.iter_mut() {
        let v = signals(r);
        let x: [f64; 7] = from_fn(|k| if top[k] > 0.0 { v[k] / top[k] } else { 0.0 });
        let complexity = 0.60 * x[0] + 0.25 * x[1] + 0.15 * x[2];
        r.norms = [complexity, x[3], x[4], x[5], x[6]];
        let sum: f64 = weights.iter().zip(r.norms).map(|(w, n)| w * n).sum();
        r.score = round(100.0 * sum, 2);
    }
}

/// Cyclomatic, nesting, lines, fan-in, fan-out, commits, self %.
fn signals(r: &RankedHotspot<'_>) -> [f64; 7] {
    let m = &r.metrics;
    let commits = r.history.map_or(0, |h| h.commits);
    let [a, b, c] = [m.cyclomatic, m.max_nesting, m.lines].map(f64::from);
    let [d, e, f] = [m.fan_in, m.fan_out, commits].map(f64::from);
    [a, b, c, d, e, f, r.profile.map_or(0.0, |p| p.self_pct)]
}

/// Largest first by `by`, then by score, then by id.
fn sort(rows: &mut [RankedHotspot<'_>], by: HotspotSort) {
    let commits = |r: &RankedHotspot<'_>| r.history.map_or(0, |h| h.commits);
    let self_pct = |r: &RankedHotspot<'_>| r.profile.map_or(0.0, |p| p.self_pct);
    let complexity =
        |r: &RankedHotspot<'_>| (r.metrics.cyclomatic, r.metrics.max_nesting, r.metrics.lines);
    rows.sort_by(|a, b| {
        let (ma, mb) = (&a.metrics, &b.metrics);
        match by {
            HotspotSort::Score => Ordering::Equal,
            HotspotSort::Complexity => complexity(b).cmp(&complexity(a)),
            HotspotSort::FanIn => mb.fan_in.cmp(&ma.fan_in),
            HotspotSort::FanOut => mb.fan_out.cmp(&ma.fan_out),
            HotspotSort::Churn => commits(b).cmp(&commits(a)),
            HotspotSort::Profile => self_pct(b).total_cmp(&self_pct(a)),
            HotspotSort::Lines => mb.lines.cmp(&ma.lines),
        }
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| a.id.cmp(b.id))
    });
}

fn round(x: f64, places: i32) -> f64 {
    let p = 10_f64.powi(places);
    (x * p).round() / p
}

/// A path with `/` separators and no leading `./`.
pub(crate) fn norm_path(p: &str) -> Cow<'_, str> {
    if p.contains('\\') {
        return Cow::Owned(p.replace('\\', "/").trim_start_matches("./").to_string());
    }
    Cow::Borrowed(p.trim_start_matches("./"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use atlas_model::schema::FunctionMetrics;

    #[test]
    fn stripped_function_keeps_its_metrics() {
        let code =
            "int pick(int a, int b) {\n  if (a > b) {\n    while (b) { b--; }\n  }\n  return a;\n}";
        let mut f: Function = serde_json::from_value(serde_json::json!({
            "id": "pick", "crate": "app", "name": "pick", "file": "a.cc", "line": 20, "endLine": 25,
            "hash": "0123456789abcdef", "code": code,
        }))
        .unwrap();
        let full = StaticMetrics::of(&f);
        assert_eq!(
            (full.lines, full.cyclomatic, full.max_nesting, full.params),
            (6, 3, 2, 2)
        );
        f.metrics = Some(FunctionMetrics {
            cyclomatic: full.cyclomatic,
            max_nesting: full.max_nesting,
            params: full.params,
            loop_depth: Some(full.loop_depth),
        });
        f.code.clear();
        assert_eq!(StaticMetrics::of(&f), full);
    }

    fn function(name: &str, code: &str) -> Function {
        serde_json::from_value(serde_json::json!({
            "id": name, "crate": "app", "name": name, "file": "a.cc", "line": 1, "hash": "0",
            "code": code,
        }))
        .unwrap()
    }

    #[test]
    fn literals_and_comments_are_passed_over() {
        let code = "int /* f(a, b, c) */ f(char q = '{', S s = {1, 2}, // if (\n T t) {\n\
            auto r = R\"x(for (;;) { \" )x\"; for/* < */(;;) { if (r && '\\'') g(\"}\"); }\n}";
        let m = StaticMetrics::of(&function("f", code));
        assert_eq!(
            (m.cyclomatic, m.max_nesting, m.params, m.loop_depth),
            (4, 1, 3, 1)
        );
        let code = "bool operator()(int a, /* , */ int b) { return a < b; }";
        assert_eq!(
            StaticMetrics::of(&function("T::operator()", code)).params,
            2
        );
    }

    #[test]
    fn a_hot_op_counts_where_a_ternary_hides_its_loop_from_the_depth() {
        let code = "void f() {\n  /* \n */ while (p) q = p ? 0 : new/**/T;\n}";
        assert_eq!(StaticMetrics::of(&function("f", code)).loop_depth, 0);
        let ops = scan_loop_hot_ops(code, 1, "a.cc");
        let ops: Vec<_> = ops.iter().map(|o| (o.op, o.line, o.loop_depth)).collect();
        assert_eq!(ops, [("new", 3, 1)]);
    }

    #[test]
    fn a_function_without_a_loop_has_no_hot_op() {
        let read = |code: &str| {
            let f = function("f", code);
            let ops = [
                scan_loop_hot_ops(code, 1, "a.cc"),
                scan_loop_hot_ops(code, 1, "a.rs"),
            ];
            (measure(&f).1, ops.iter().any(|ops| !ops.is_empty()))
        };
        for code in [
            "void f() { format(window, before); done(new T); } // for (;;)",
            "fn f() { let s = \"while\"; g::<dyn for<'a> Fn(&'a T)>(x.clone()) }",
        ] {
            assert_eq!(read(code), (false, false), "{code}");
        }
        // each kind of loop, also where the branch count does not see its end as this scan does
        for code in [
            "void f() { for (;;) { g(new T); } }",
            "void f() { while (p) q = p ? 0 : new T; }",
            "void f() { do { malloc(1); } while (p); }",
            "void f() { a ? b : c; do x: malloc(1); while (p); }",
            "fn f() { loop { x.clone(); } }",
        ] {
            assert_eq!(read(code), (true, true), "{code}");
        }
    }

    #[test]
    fn c_hot_ops_are_named_whole_and_only_where_they_are_the_library_ones() {
        let ops = |line: &str| -> Vec<_> {
            let code = format!("void f() {{ for (;;) {{ {line} }} }}");
            let ops = scan_loop_hot_ops(&code, 1, "a.cc");
            ops.iter().map(|o| (o.kind, o.op)).collect()
        };
        for (kind, names) in [
            (
                "alloc",
                &[
                    ".push_back",
                    ".emplace_back",
                    ".insert",
                    ".resize",
                    ".append",
                ][..],
            ),
            ("lock", &[".lock"]),
        ] {
            for name in names {
                assert_eq!(ops(&format!("v{name}(x);")), [(kind, *name)]);
                assert_eq!(ops(&format!("v{name}_all(x);")), []);
            }
        }
        for (kind, names) in [
            ("alloc", &["malloc", "calloc", "realloc", "strdup"][..]),
            (
                "lock",
                &[
                    "pthread_mutex_lock",
                    "pthread_rwlock_rdlock",
                    "pthread_rwlock_wrlock",
                ],
            ),
            (
                "io",
                &[
                    "fopen",
                    "fread",
                    "fwrite",
                    "fsync",
                    "fdatasync",
                    "stat",
                    "lstat",
                    "access",
                    "gzopen",
                    "gzread",
                    "uncompress",
                    "inflate",
                    "realpath",
                    "unzOpen",
                ],
            ),
        ] {
            for name in names {
                for before in ["", "x = ", "return ::", "(::", "std::", "::std::"] {
                    let line = format!("{before}{name}(p);");
                    assert_eq!(ops(&line), [(kind, *name)], "{line}");
                }
                for before in ["obj.", "p->", "myns::", "mystd::", "T<int>::", "my_"] {
                    let line = format!("{before}{name}(p);");
                    assert_eq!(ops(&line), [], "{line}");
                }
            }
        }
        for (line, want) in [
            ("std::make_shared<T>();", ("alloc", "make_shared")),
            ("make_unique<T>();", ("alloc", "make_unique")),
            ("std::lock_guard<M> g(m);", ("lock", "lock_guard")),
            ("std::unique_lock<M> g(m);", ("lock", "unique_lock")),
            ("absl::scoped_lock<M> g(m);", ("lock", "scoped_lock")),
            ("g(std::string(p));", ("alloc", "std::string")),
            ("std::vector<int> v;", ("alloc", "std::vector")),
            ("g(std::to_string(i));", ("alloc", "std::to_string")),
            ("std::ostringstream oss;", ("alloc", "std::ostringstream")),
            ("g(std::ostringstream());", ("alloc", "std::ostringstream")),
            ("std::stringstream{};", ("alloc", "std::stringstream")),
            ("std::ifstream(p) >> x;", ("io", "ifstream")),
            ("std::ofstream(p) << x;", ("io", "ofstream")),
            ("std::regex re(p);", ("alloc", "std::regex")),
            (
                "if (std::filesystem::exists(p)) g();",
                ("io", "std::filesystem::exists"),
            ),
            (
                "s = std::filesystem::status(p);",
                ("io", "std::filesystem::status"),
            ),
        ] {
            assert_eq!(ops(line), [want], "{line}");
        }
        for line in [
            "std::ostringstream_like s;",
            "std::stringstreams s;",
            "p->make_shared<T>();",
            "p.lock_guard<T>();",
            "struct stat st;",
            "std::regex_match(s, re);",
        ] {
            assert_eq!(ops(line), [], "{line}");
        }
    }

    fn hot(code: &str, file: &str) -> Vec<(&'static str, &'static str, u32, u32)> {
        let ops = scan_loop_hot_ops(code, 1, file);
        (ops.iter())
            .map(|o| (o.kind, o.op, o.line, o.loop_depth))
            .collect()
    }

    #[test]
    fn a_regex_built_in_a_rust_loop_is_an_allocation() {
        let code = "fn f() { loop { let r = regex::Regex::new(p); } }";
        assert_eq!(hot(code, "a.rs"), [("alloc", "Regex::new", 1, 1)]);
    }

    #[test]
    fn omp_critical_is_a_lock_inside_a_loop_only() {
        let critical = ("lock", "#pragma omp critical", 3, 1);
        let code = "void f() {\n for (;;) {\n #pragma omp critical\n { g(); }\n }\n}";
        assert_eq!(hot(code, "a.cc"), [critical]);
        let named = "void f() {\n while (p)\n #  pragma omp critical(q)\n g();\n}";
        assert_eq!(hot(named, "a.cc"), [critical]);
        for code in [
            "void f() {\n#pragma omp critical\n for (;;) { g(); }\n}",
            "void f() { for (;;) {\n#pragma omp atomic\n x++; } }",
            "void f() { for (;;) {\n// #pragma omp critical\n g(); } }",
        ] {
            assert_eq!(hot(code, "a.cc"), [], "{code}");
        }
        let rust = "fn f() { loop {\n#pragma omp critical\n } }";
        assert_eq!(hot(rust, "a.rs"), []);
    }

    #[test]
    fn a_reserve_before_the_loop_leaves_out_what_grows_the_same_receiver() {
        let grown = |code: &str| hot(code, "a.cc").len();
        for code in [
            "void f() { v.reserve(n); for (;;) { v.push_back(1); v.emplace_back(2); v.insert(e); } }",
            "void f() { p->v.reserve(n); for (;;) p->v.push_back(1); }",
            "void f() { for (;;) { v.reserve(n); while (q) { v.push_back(1); } } }",
        ] {
            assert_eq!(grown(code), 0, "{code}");
        }
        for code in [
            // another receiver, too late, in the loop itself, in a block closed before the loop
            "void f() { w.reserve(n); for (;;) { v.push_back(1); } }",
            "void f() { p->v.reserve(n); for (;;) { q->v.push_back(1); } }",
            "void f() { for (;;) { v.push_back(1); } v.reserve(n); }",
            "void f() { for (;;) { v.reserve(n); v.push_back(1); } }",
            "void f() { { v.reserve(n); } for (;;) { v.push_back(1); } }",
            // no name to compare, and an operation a reserve does not pay for
            "void f() { v[i].reserve(n); for (;;) { v[j].push_back(1); } }",
            "void f() { v.reserve(n); for (;;) { v.resize(9); } }",
        ] {
            assert_eq!(grown(code), 1, "{code}");
        }
    }

    #[test]
    fn a_reserve_does_not_reach_another_variable_of_its_name() {
        let grown = |body: &str| hot(&format!("void f() {{ v.reserve(8); {body} }}"), "a.cc").len();
        for body in [
            "{ std::vector<int> v; for (;;) { v.push_back(1); } }",
            "{ std::vector<int> v = g(); for (;;) { v.push_back(1); } }",
            "{ std::vector<int> v(3); for (;;) { v.push_back(1); } }",
            "{ std::vector<int> v{3}; for (;;) { v.push_back(1); } }",
            "{ std::map<int, std::function<void(int)>> &v = w; for (;;) { v.insert(1); } }",
            "{ g(); /* a; b */ auto *v = w; for (;;) { v.push_back(1); } }",
            "for (;;) { T v; v.push_back(1); }",
            "for (auto &v : vs) { v.push_back(1); }",
            "for (auto &v : vs) v.push_back(1);",
            "for (auto v = std::vector<int>{}; check(v);) { v.push_back(1); }",
            "for (T a = T{}; T v = g(a);) { v.push_back(1); }",
            "for (auto &v : vs) if (a) { g(v); } else for (;;) v.push_back(1);",
            "for (auto &v : vs) for (;;) { if (a) g(v); v.push_back(1); }",
            "if (T v = g(); a) { h(v); } else for (;;) { v.push_back(1); }",
            // reserved on the inner one, which is gone
            "for (auto &v : vs) { T v; } { T v; for (auto &v : vs) v.reserve(8); \
             for (;;) for (;;) v.push_back(1); }",
            "{ T v; { for (;;) { v.push_back(1); } } }",
        ] {
            assert_eq!(grown(body), 1, "{body}");
        }
        for body in [
            // the inner one is gone, or has a reserve of its own
            "{ std::vector<int> v; } for (;;) { v.push_back(1); }",
            "for (auto &v : vs) { g(v); } for (;;) { v.push_back(1); }",
            "for (auto &v : vs) g(v); for (int i = 0; i < 8; ++i) { v.push_back(i); }",
            "for (int i = 0; auto &v : vs) g(v); for (;;) { v.push_back(1); }",
            "for (auto &v : vs) if (a) { g(v); } else h({v}); for (;;) { v.push_back(1); }",
            "for (auto &v : vs) do g(v); while (a); for (;;) { v.push_back(1); }",
            "for (auto &v : vs) try { g(v); } catch (E) { h(); } for (;;) { v.push_back(1); }",
            "if (T v = g(); v.ok()) { h(v); } else { h(v); } for (;;) { v.push_back(1); }",
            "{ std::vector<int> v; v.reserve(8); for (;;) { v.push_back(1); } }",
            // another name, and uses that declare nothing
            "{ std::vector<int> w; for (;;) { v.push_back(1); } }",
            "if (g(v)) return v; else v = w; for (;;) { v.push_back(1); }",
            "x = n * v; std::cout << v; ns::v = w; p->v = w; *v = 1; for (;;) { v.push_back(1); }",
            "if (a && v == w) g(a, v); for (;;) { v.push_back(1); }",
        ] {
            assert_eq!(grown(body), 0, "{body}");
        }
        let through = "void f() { p->v.reserve(8); { P *p = g(); for (;;) p->v.push_back(1); } }";
        assert_eq!(hot(through, "a.cc").len(), 1);
        for code in [
            "void f(std::vector<int>& alt) { std::vector<int> v; \
             if (auto& v = alt; v.empty()) v.reserve(8); \
             for (int i = 0; i < 8; ++i) v.push_back(i); }",
            "void f() { std::vector<int> v; \
             for (auto& v : vs) v.reserve(8); \
             for (int i = 0; i < 8; ++i) v.push_back(i); }",
        ] {
            assert_eq!(hot(code, "a.cc").len(), 1, "{code}");
        }
    }

    #[test]
    fn threads_keep_the_order() {
        let functions: Vec<_> = (0..1000)
            .map(|i| function("f", &"if (a) b;\n".repeat(i % 7)))
            .collect();
        let listed: Vec<_> = functions.iter().collect();
        let one_by_one: Vec<_> = functions.iter().map(StaticMetrics::of).collect();
        assert_eq!(map_functions(&listed, function_metrics), one_by_one);
    }
}
