//! On-the-fly static complexity/fan-in/fan-out metrics and weighted hotspot ranking (C9).
//! Static metrics are computed once per snapshot (cached in MCP `Session`'s `OnceCell`) without
//! adding any bytes to `atlas-data.json`.

use crate::View;
use crate::sidecar::{HistoryFileMetric, MetricsSidecar, ProfileMetric};
use atlas_model::schema::{Atlas, Function};
use serde::{Deserialize, Serialize};
use std::array::from_fn;
use std::cmp::Ordering;
use std::collections::HashMap;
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
    pub by_id: HashMap<String, StaticMetrics>,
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
    let functions = view.snapshot.functions.iter();
    let mut by_id: HashMap<String, StaticMetrics> = functions
        .map(|(&id, f)| (id.to_string(), function_metrics(f)))
        .collect();
    for e in view.snapshot.edges.values().flatten() {
        if let Some(m) = by_id.get_mut(e.from.as_str()) {
            m.fan_out += 1;
        }
        if let Some(m) = by_id.get_mut(e.to.as_str()) {
            m.fan_in += 1;
        }
    }
    StaticMetricsIndex { by_id }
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
    let has_profile = metrics.is_some_and(|m| !m.profile.is_empty());
    let has_history = metrics.is_some_and(|m| !m.history.is_empty());
    let prefix = norm_path(opts.scope_prefix.as_deref().unwrap_or_default());
    let mut rows = Vec::new();
    for (&id, &f) in &view.snapshot.functions {
        let in_crate = opts.krate.as_ref().is_none_or(|k| f.krate == *k);
        if !in_crate || !norm_path(&f.file).starts_with(&prefix) {
            continue;
        }
        let cached = static_index.by_id.get(id).copied();
        let m = cached.unwrap_or_else(|| function_metrics(f));
        if opts.min_lines.is_some_and(|min| m.lines < min) {
            continue;
        }
        let profile = metrics
            .and_then(|s| (s.profile.get(id)).or_else(|| s.profile.get(f.symbol.as_deref()?)));
        let history = metrics
            .and_then(|s| (s.history.get(&f.file)).or_else(|| s.history.get(&norm_path(&f.file))));
        rows.push(HotspotRow {
            id: id.to_string(),
            name: f.name.clone(),
            file: f.file.clone(),
            line: f.line,
            krate: f.krate.clone(),
            score: 0.0,
            metrics: m,
            profile: profile.cloned(),
            history: history.cloned(),
            owners: history.map(|h| h.owners.clone()).unwrap_or_default(),
            factors: Vec::new(),
        });
    }
    score(&mut rows, &opts.weights, has_history, has_profile);
    sort(&mut rows, opts.sort_by);
    HotspotsResult {
        total_candidates: rows.len(),
        rows,
        has_profile,
        has_history,
        history_granularity: metrics
            .and_then(|m| m.history_granularity.clone())
            .or_else(|| has_history.then(|| "file".to_string())),
    }
}

/// One function's metrics from its code alone (fan-in and fan-out stay 0).
fn function_metrics(f: &Function) -> StaticMetrics {
    let lines = match f.end_line {
        Some(end) if end >= f.line => (end - f.line).saturating_add(1),
        _ if f.code.is_empty() => 1,
        _ => f.code.lines().count() as u32,
    };
    // `--no-code` data: the body is gone and what was measured from it is stored
    if f.code.is_empty()
        && let Some(m) = &f.metrics
    {
        return StaticMetrics {
            lines,
            cyclomatic: m.cyclomatic,
            max_nesting: m.max_nesting,
            params: m.params,
            loop_depth: m.loop_depth.unwrap_or(0),
            ..StaticMetrics::default()
        };
    }
    let code = strip(f.code.as_bytes());
    let (cyclomatic, max_nesting, loop_depth) = branches_and_nesting(&code);
    let params = params(&code, &f.name);
    StaticMetrics {
        lines,
        cyclomatic,
        max_nesting,
        params,
        loop_depth,
        ..StaticMetrics::default()
    }
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// The first `pat` in `s` at or after `from`.
fn find(s: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    let k = s.get(from..)?.windows(pat.len()).position(|w| w == pat)?;
    Some(from + k)
}

/// The code with every byte of each comment, string literal and char literal replaced by a space
/// (a newline stays), so that what they spell is not counted, the tokens around them stay apart
/// and every line keeps its number. Every delimiter is ASCII, and no byte of a multi-byte UTF-8
/// character is.
fn strip(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let end = match (s[i], s.get(i + 1).copied()) {
            (b'/', Some(b'/')) => Some(find(s, i, b"\n").unwrap_or(s.len())),
            (b'/', Some(b'*')) => Some(find(s, i + 2, b"*/").map_or(s.len(), |k| k + 2)),
            (b'"', _) => Some(string_end(s, i)),
            (b'\'', _) => char_end(s, i),
            _ => None,
        };
        if let Some(end) = end {
            let blank = |&c: &u8| if c == b'\n' { b'\n' } else { b' ' };
            out.extend(s[i..end].iter().map(blank));
            i = end;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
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

/// McCabe's number (1, plus one per `if`, `for`, `while`, `case`, `catch`, `&&`, `||` and `?`,
/// with `??` once), the deepest `{` nesting inside the body's own braces, and the deepest
/// nesting of loops.
///
/// A loop is `for` (not Rust's `for<'a>`), `while` (not the one closing a `do` block), `do`, or
/// `loop` right before `{`. Its body is the first `{` block at the keyword's own parenthesis
/// depth, so a closure in its header is not, or else the statement up to the first `;` there.
/// A `:` there first (Python, whose bodies have no braces) means it is not counted.
fn branches_and_nesting(s: &[u8]) -> (u32, u32, u32) {
    let (mut branches, mut depth, mut deepest) = (1, 0u32, 0);
    // open parentheses and brackets; loops waiting for their body as (parens, braces, is `do`);
    // loop blocks as (brace depth inside, is `do`); whether a `do` block has just closed
    let (mut parens, mut waiting, mut looping) = (0u32, Vec::new(), Vec::new());
    let (mut loops, mut after_do) = (0, false);
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if is_ident(c) {
            let start = i;
            while i < s.len() && is_ident(s[i]) {
                i += 1;
            }
            let word = &s[start..i];
            if matches!(word, b"if" | b"for" | b"while" | b"case" | b"catch") {
                branches += 1;
            }
            let next = s[i..].iter().find(|c| !c.is_ascii_whitespace());
            let is_loop = match word {
                b"for" => next != Some(&b'<'),
                b"while" => !after_do,
                b"loop" => next == Some(&b'{'),
                b"do" => true,
                _ => false,
            };
            if is_loop {
                waiting.push((parens, depth, word == b"do"));
            }
            after_do = false;
            continue;
        }
        after_do &= c.is_ascii_whitespace();
        let here = |w: &(u32, u32, bool)| (w.0, w.1) == (parens, depth);
        match (c, s.get(i + 1).copied()) {
            (b'&', Some(b'&')) | (b'|', Some(b'|')) | (b'?', Some(b'?')) => {
                branches += 1;
                i += 1;
            }
            (b'?', _) => branches += 1,
            (b'{', _) => {
                while let Some(w) = waiting.pop_if(|w| here(w)) {
                    looping.push((depth + 1, w.2));
                }
                loops = loops.max(looping.len());
                depth += 1;
                deepest = deepest.max(depth);
            }
            (b'}', _) => {
                while let Some((_, was_do)) = looping.pop_if(|l| l.0 == depth) {
                    after_do = was_do;
                }
                depth = depth.saturating_sub(1);
                waiting.retain(|w| w.1 <= depth);
            }
            (b'(' | b'[', _) => parens += 1,
            (b')' | b']', _) => {
                parens = parens.saturating_sub(1);
                waiting.retain(|w| w.0 <= parens);
            }
            (b';', _) => {
                let body = waiting.iter().filter(|w| here(w)).count();
                loops = loops.max(looping.len() + body);
                waiting.retain(|w| !here(w));
            }
            (b':', Some(b':')) => i += 1,
            (b':', _) => waiting.retain(|w| !here(w)),
            _ => {}
        }
        i += 1;
    }
    (branches, deepest.saturating_sub(1), loops as u32)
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

type HotOps = [(&'static str, &'static [&'static str]); 3];

const RUST_HOT_OPS: HotOps = [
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

const C_HOT_OPS: HotOps = [
    (
        "alloc",
        &[
            "malloc(",
            "calloc(",
            "realloc(",
            "strdup(",
            "make_shared<",
            "make_unique<",
        ],
    ),
    (
        "lock",
        &[
            "pthread_mutex_lock(",
            "pthread_rwlock_rdlock(",
            "pthread_rwlock_wrlock(",
            "lock_guard<",
            "unique_lock<",
            "scoped_lock<",
            ".lock(",
        ],
    ),
    (
        "io",
        &["fopen(", "fread(", "fwrite(", "fsync(", "fdatasync("],
    ),
];

/// The hot operation that starts at `i`, a `.` or the first byte of a word. In C/C++ that is also
/// `new` before a type, but not placement `new (` nor a member named `new`.
fn hot_op(s: &[u8], i: usize, rust: bool) -> Option<(&'static str, &'static str)> {
    if !rust && word_at(s, i, b"new") {
        let (before, after) = (&s[..i], &s[i + 3..]);
        let member = [&b"."[..], b"->", b"::"]
            .iter()
            .any(|m| before.ends_with(m));
        let type_start = |&c: &u8| c.is_ascii_alphabetic() || c == b'_' || c == b':';
        let typed = after.first().is_some_and(u8::is_ascii_whitespace)
            && after.trim_ascii_start().first().is_some_and(type_start);
        return (typed && !member).then_some(("alloc", "new"));
    }
    let table = if rust { &RUST_HOT_OPS } else { &C_HOT_OPS };
    table.iter().find_map(|(kind, pats)| {
        let p = pats.iter().find(|p| s[i..].starts_with(p.as_bytes()))?;
        Some((*kind, &p[..p.len() - 1]))
    })
}

/// The heap allocations, locks and blocking file I/O written inside the loops of `code`, in source
/// order, each with its line (`base_line` is the first line's) and how many loops are around it.
/// The language is read from the extension of `file`: Rust or C/C++, nothing for any other.
///
/// A loop's body is found as in [`branches_and_nesting`]. What runs on every pass is inside too:
/// a `while` condition, and the single statement after a C `for (…)`. A Rust `for` header runs
/// once and a C `for (…)` header is left out whole.
pub(crate) fn scan_loop_hot_ops(code: &str, base_line: u32, file: &str) -> Vec<LoopHotOp> {
    let ext = Path::new(file).extension().and_then(|e| e.to_str());
    let rust = match ext.unwrap_or_default().to_ascii_lowercase().as_str() {
        "rs" => true,
        "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => false,
        _ => return Vec::new(),
    };
    let s = strip(code.as_bytes());
    // loops waiting for their body as (parens, braces, keyword); loop blocks as (brace depth
    // inside, is `do`); whether a `do` block has just closed
    let (mut waiting, mut looping) = (Vec::<(u32, u32, &[u8])>::new(), Vec::new());
    let (mut parens, mut depth, mut line, mut after_do) = (0u32, 0u32, base_line, false);
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'.' || is_ident(c) {
            let in_header = |w: &&(u32, u32, &[u8])| w.2 != b"for" || (!rust && w.0 == parens);
            let loop_depth = (looping.len() + waiting.iter().filter(in_header).count()) as u32;
            if loop_depth > 0
                && let Some((kind, op)) = hot_op(&s, i, rust)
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
            while i < s.len() && is_ident(s[i]) {
                i += 1;
            }
            let word = &s[start..i];
            let next = s[i..].iter().find(|c| !c.is_ascii_whitespace());
            let is_loop = match word {
                b"for" => next != Some(&b'<'),
                b"while" => !after_do,
                b"loop" => next == Some(&b'{'),
                b"do" => true,
                _ => false,
            };
            if is_loop {
                waiting.push((parens, depth, word));
            }
            after_do = false;
            continue;
        }
        after_do &= c.is_ascii_whitespace();
        let here = |w: &(u32, u32, &[u8])| (w.0, w.1) == (parens, depth);
        match c {
            b'\n' => line += 1,
            b'{' => {
                while let Some(w) = waiting.pop_if(|w| here(w)) {
                    looping.push((depth + 1, w.2 == b"do"));
                }
                depth += 1;
            }
            b'}' => {
                while let Some((_, was_do)) = looping.pop_if(|l| l.0 == depth) {
                    after_do = was_do;
                }
                depth = depth.saturating_sub(1);
                waiting.retain(|w| w.1 <= depth);
            }
            b'(' | b'[' => parens += 1,
            b')' | b']' => {
                parens = parens.saturating_sub(1);
                waiting.retain(|w| w.0 <= parens);
            }
            b';' => waiting.retain(|w| !here(w)),
            _ => {}
        }
        i += 1;
    }
    out
}

/// How many parameters the function's own list holds (see [`list_start`]): `()` and `(void)` hold
/// none, and a trailing comma adds none.
fn params(s: &[u8], name: &str) -> u32 {
    let head = &s[..s.iter().position(|&c| c == b'{').unwrap_or(s.len())];
    let Some(open) = list_start(head, name) else {
        return 0;
    };
    let (mut parens, mut nest, mut count, mut item) = (0u32, 0u32, 0, false);
    let mut close = s.len();
    for (k, &c) in s.iter().enumerate().skip(open + 1) {
        match c {
            b')' if parens == 0 => {
                close = k;
                break;
            }
            b'(' => parens += 1,
            b')' => parens -= 1,
            b'[' | b'{' | b'<' => nest += 1,
            b']' | b'}' => nest = nest.saturating_sub(1),
            b'>' if s[k - 1] != b'-' => nest = nest.saturating_sub(1),
            b',' if parens == 0 && nest == 0 => {
                count += u32::from(item);
                item = false;
                continue;
            }
            _ => {}
        }
        item |= !c.is_ascii_whitespace();
    }
    if s[open + 1..close].trim_ascii() == b"void" {
        return 0;
    }
    count + u32::from(item)
}

/// Where the parameter list opens in the signature `head` (the code before the body's `{`): the
/// first `(` after the function's name, or after `operator` and its symbol, outside `<…>` and
/// `[…]` (template arguments, a lambda's captures); from the start when the name is not there.
fn list_start(head: &[u8], name: &str) -> Option<usize> {
    let find_word = |w: &[u8]| (0..head.len()).find(|&k| word_at(head, k, w));
    if (0..name.len()).any(|k| word_at(name.as_bytes(), k, b"operator"))
        && let Some(k) = find_word(b"operator")
    {
        // past the symbol, which for `operator()` is a `()` of its own
        let rest = head[k + 8..].trim_ascii_start();
        let rest = rest.strip_prefix(b"()").unwrap_or(rest);
        let p = rest.iter().position(|&c| c == b'(')?;
        return Some(head.len() - rest.len() + p);
    }
    let base = base_name(name).as_bytes();
    let from = find_word(base).map_or(0, |k| k + base.len());
    let mut depth = 0u32;
    for (k, &c) in head.iter().enumerate().skip(from) {
        match c {
            b'(' if depth == 0 => return Some(k),
            b'<' | b'[' => depth += 1,
            b']' => depth = depth.saturating_sub(1),
            b'>' if k == 0 || head[k - 1] != b'-' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Whether `word` stands at `k` in `s` as a whole identifier.
fn word_at(s: &[u8], k: usize, word: &[u8]) -> bool {
    s[k..].starts_with(word)
        && (k == 0 || !is_ident(s[k - 1]))
        && s.get(k + word.len()).is_none_or(|&c| !is_ident(c))
}

/// The bare name: `ns::Cache<K>::get(const K &)` -> `get`, `Foo::~Foo` -> `Foo`.
fn base_name(name: &str) -> &str {
    let name = name.find('(').map_or(name, |k| &name[..k]);
    let last = name.rsplit([':', '.']).next().unwrap_or(name);
    last.trim_start_matches('~')
}

/// Fills each row's score and factors. A weight that is negative or not finite counts as 0, churn
/// and profile only with data; the rest are scaled to sum to 1.
fn score(rows: &mut [HotspotRow], w: &HotspotWeights, has_history: bool, has_profile: bool) {
    const FACTORS: [&str; 5] = ["complexity", "fan_in", "fan_out", "churn", "profile"];
    let on = [true, true, true, has_history, has_profile];
    let raw = [w.complexity, w.fan_in, w.fan_out, w.churn, w.profile];
    let ok = |k: usize| on[k] && raw[k].is_finite();
    let raw: [f64; 5] = from_fn(|k| if ok(k) { raw[k].max(0.0) } else { 0.0 });
    let total: f64 = raw.iter().sum();
    let weights = raw.map(|w| if total > 0.0 { w / total } else { 0.0 });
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
        let norms = [complexity, x[3], x[4], x[5], x[6]];
        let sum: f64 = weights.iter().zip(norms).map(|(w, n)| w * n).sum();
        r.score = round(100.0 * sum, 2);
        r.factors = (FACTORS.iter().zip(weights).zip(norms))
            .filter(|&((_, w), _)| w > 0.0)
            .map(|((name, w), n)| HotspotFactor {
                name: (*name).to_string(),
                normalized: round(n, 4),
                weight: round(w, 4),
                contribution: round(100.0 * w * n, 2),
            })
            .collect();
    }
}

/// Cyclomatic, nesting, lines, fan-in, fan-out, commits, self %.
fn signals(r: &HotspotRow) -> [f64; 7] {
    let m = &r.metrics;
    let commits = r.history.as_ref().map_or(0, |h| h.commits);
    let [a, b, c] = [m.cyclomatic, m.max_nesting, m.lines].map(f64::from);
    let [d, e, f] = [m.fan_in, m.fan_out, commits].map(f64::from);
    [
        a,
        b,
        c,
        d,
        e,
        f,
        r.profile.as_ref().map_or(0.0, |p| p.self_pct),
    ]
}

/// Largest first by `by`, then by score, then by id.
fn sort(rows: &mut [HotspotRow], by: HotspotSort) {
    let commits = |r: &HotspotRow| r.history.as_ref().map_or(0, |h| h.commits);
    let self_pct = |r: &HotspotRow| r.profile.as_ref().map_or(0.0, |p| p.self_pct);
    let complexity =
        |r: &HotspotRow| (r.metrics.cyclomatic, r.metrics.max_nesting, r.metrics.lines);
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
        .then_with(|| a.id.cmp(&b.id))
    });
}

fn round(x: f64, places: i32) -> f64 {
    let p = 10_f64.powi(places);
    (x * p).round() / p
}

/// A path with `/` separators and no leading `./`.
fn norm_path(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches("./").to_string()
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
}
