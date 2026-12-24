//! Deterministic structural code smell detectors (`god_function`, `hub`, `module_cycle`,
//! `duplicate`, `unreached`, `global_state`, `nested_loop`, `loop_hot_op`, `redundant_call`) (C10).
//! Implemented in Wave 3C Track 3C-1.

use crate::hotspots::{
    base_name, blanked, is_ident, is_rust, list_start, map_functions, norm_path, path_start,
    scan_loop_hot_ops,
};
use crate::{
    NowhereReach, RefsIndex, StaticMetrics, StaticMetricsIndex, View, build_refs_index,
    extract_signature,
};
use atlas_model::fx::FxHashSet;
use atlas_model::schema::{Atlas, EdgeKind, Function, RefKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmellKind {
    GodFunction,
    Hub,
    ModuleCycle,
    Duplicate,
    Unreached,
    GlobalState,
    NestedLoop,
    LoopHotOp,
    RedundantCall,
}

impl SmellKind {
    pub const ALL: [Self; 9] = [
        Self::GodFunction,
        Self::Hub,
        Self::ModuleCycle,
        Self::Duplicate,
        Self::Unreached,
        Self::GlobalState,
        Self::NestedLoop,
        Self::LoopHotOp,
        Self::RedundantCall,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::GodFunction => "god_function",
            Self::Hub => "hub",
            Self::ModuleCycle => "module_cycle",
            Self::Duplicate => "duplicate",
            Self::Unreached => "unreached",
            Self::GlobalState => "global_state",
            Self::NestedLoop => "nested_loop",
            Self::LoopHotOp => "loop_hot_op",
            Self::RedundantCall => "redundant_call",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "god_function" => Some(Self::GodFunction),
            "hub" => Some(Self::Hub),
            "module_cycle" => Some(Self::ModuleCycle),
            "duplicate" => Some(Self::Duplicate),
            "unreached" => Some(Self::Unreached),
            "global_state" => Some(Self::GlobalState),
            "nested_loop" => Some(Self::NestedLoop),
            "loop_hot_op" => Some(Self::LoopHotOp),
            "redundant_call" => Some(Self::RedundantCall),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SmellSeverity {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmellOptions {
    pub kind: Option<SmellKind>,
    pub scope_prefix: Option<String>,
    pub krate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmellItem {
    pub kind: SmellKind,
    pub severity: SmellSeverity,
    pub score: f64,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(rename = "crate", skip_serializing_if = "Option::is_none")]
    pub krate: Option<String>,
    pub reason: String,
    pub metrics: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmellsResult {
    pub counts: BTreeMap<String, usize>,
    pub total: usize,
    pub items: Vec<SmellItem>,
}

/// Detects structural smells across the active snapshot: every kind, or only `opts.kind`.
/// Items come most severe first, then by score; `counts` always has all nine kinds.
pub fn smells(
    atlas: &Atlas,
    view: &View<'_>,
    static_metrics: &StaticMetricsIndex,
    refs_index: Option<&RefsIndex>,
    opts: &SmellOptions,
) -> SmellsResult {
    SmellsResult::of_kinds(
        &SmellKind::ALL,
        atlas,
        view,
        static_metrics,
        refs_index,
        opts,
    )
}

impl SmellsResult {
    /// [`smells`] with the detectors of `kinds` alone, the others' counts being 0. `opts.kind` still
    /// applies.
    pub fn of_kinds(
        kinds: &[SmellKind],
        atlas: &Atlas,
        view: &View<'_>,
        static_metrics: &StaticMetricsIndex,
        refs_index: Option<&RefsIndex>,
        opts: &SmellOptions,
    ) -> SmellsResult {
        let cx = Cx {
            atlas,
            view,
            metrics: static_metrics,
            prefix: norm_path(opts.scope_prefix.as_deref().unwrap_or_default()).into_owned(),
            krate: opts.krate.as_deref(),
        };
        let mut items = Vec::new();
        for kind in SmellKind::ALL {
            if !kinds.contains(&kind) || opts.kind.is_some_and(|k| k != kind) {
                continue;
            }
            match kind {
                SmellKind::GodFunction => cx.god_functions(&mut items),
                SmellKind::Hub => cx.hubs(&mut items),
                SmellKind::ModuleCycle => cx.module_cycles(&mut items),
                SmellKind::Duplicate => cx.duplicates(&mut items),
                SmellKind::Unreached => cx.unreached(&mut items),
                SmellKind::GlobalState => cx.global_state(refs_index, &mut items),
                SmellKind::NestedLoop => cx.nested_loops(&mut items),
                SmellKind::LoopHotOp => cx.loop_hot_ops(&mut items),
                SmellKind::RedundantCall => cx.redundant_calls(&mut items),
            }
        }
        fn rest(i: &SmellItem) -> (&str, &str, Option<&str>, Option<u32>) {
            (i.kind.as_str(), &i.target, i.file.as_deref(), i.line)
        }
        items.sort_by(|a, b| {
            (a.severity.cmp(&b.severity))
                .then(b.score.total_cmp(&a.score))
                .then_with(|| rest(a).cmp(&rest(b)))
        });
        let mut counts: BTreeMap<String, usize> = (SmellKind::ALL.iter())
            .map(|k| (k.as_str().to_string(), 0))
            .collect();
        for i in &items {
            *counts.entry(i.kind.as_str().to_string()).or_default() += 1;
        }
        SmellsResult {
            counts,
            total: items.len(),
            items,
        }
    }
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn severity(high: bool) -> SmellSeverity {
    if high {
        SmellSeverity::High
    } else {
        SmellSeverity::Medium
    }
}

/// An item about one function: the target is its id.
fn fn_item(
    kind: SmellKind,
    severity: SmellSeverity,
    score: f64,
    f: &Function,
    reason: String,
    metrics: Value,
) -> SmellItem {
    SmellItem {
        kind,
        severity,
        score: round3(score),
        target: f.id.clone(),
        file: Some(f.file.clone()),
        line: Some(f.line),
        krate: Some(f.krate.clone()),
        reason,
        metrics,
    }
}

/// An item about something that is no single function (a module cycle, a global, a coupling).
fn item(kind: SmellKind, severity: SmellSeverity, score: f64, target: String) -> SmellItem {
    SmellItem {
        kind,
        severity,
        score: round3(score),
        target,
        file: None,
        line: None,
        krate: None,
        reason: String::new(),
        metrics: Value::Null,
    }
}

fn loop_hot_op(f: &Function) -> Option<SmellItem> {
    let mut ops = scan_loop_hot_ops(&f.code, f.line, &f.file);
    ops.sort_by_key(|o| (std::cmp::Reverse(o.loop_depth), o.line));
    let best = ops.first()?;
    let of = |kind: &'static str| ops.iter().filter(move |o| o.kind == kind);
    let [alloc, lock, io] = ["alloc", "lock", "io"].map(|kind| of(kind).count());
    let weight = |kind: &str| if kind == "alloc" { 1.0 } else { 3.0 };
    let score = ops.iter().map(|o| f64::from(o.loop_depth) * weight(o.kind));
    let named: Vec<String> = ["alloc", "lock", "io"]
        .iter()
        .filter_map(|&kind| {
            let names: BTreeSet<&str> = of(kind).map(|o| o.op).collect();
            let names: Vec<&str> = names.into_iter().collect();
            (!names.is_empty()).then(|| format!("{kind}: {}", names.join(", ")))
        })
        .collect();
    let listed: Vec<Value> = (ops.iter().take(10))
        .map(|o| json!({"kind": o.kind, "op": o.op, "line": o.line, "loopDepth": o.loop_depth}))
        .collect();
    let item = fn_item(
        SmellKind::LoopHotOp,
        severity(best.loop_depth >= 2 || lock + io > 0),
        score.sum(),
        f,
        format!(
            "loop depth {} contains {} hot op{} ({})",
            best.loop_depth,
            ops.len(),
            if ops.len() == 1 { "" } else { "s" },
            named.join("; ")
        ),
        json!({"maxLoopDepth": best.loop_depth, "count": ops.len(),
            "byKind": {"alloc": alloc, "lock": lock, "io": io}, "ops": listed}),
    );
    Some(SmellItem {
        line: Some(best.line),
        ..item
    })
}

/// Whether the declaration of `f` names a type it returns. False for `void`, `()`, `!`, constructors
/// and destructors, and for what cannot be read: no declaration, `auto` without a trailing type.
fn returns_value(f: &Function) -> bool {
    let sig = match &f.signature {
        Some(sig) => sig.clone(),
        None => extract_signature(&f.code),
    };
    let (Some(rust), Some(open)) = (is_rust(&f.file), list_start(sig.as_bytes(), &f.name)) else {
        return false;
    };
    let sig = blanked(&sig);
    let Some(close) = closing(&sig, open) else {
        return false;
    };
    let after = sig[close..].trim_start();
    if rust {
        let returned = after.strip_prefix("->").map_or("", str::trim_start);
        let unit = (returned.strip_prefix('(')).is_some_and(|t| t.trim_start().starts_with(')'));
        let none = unit || ["!", "Self"].iter().any(|t| returned.starts_with(t));
        return !returned.is_empty() && !none && base_name(&f.name) != "new";
    }
    let mut scopes = f.name.split('(').next().unwrap_or_default().rsplit("::");
    let (name, class) = (scopes.next(), scopes.next());
    let constructor = class.is_some_and(|c| c.split('<').next() == name);
    if constructor || f.name.contains('~') {
        return false;
    }
    const QUALIFIERS: [&str; 10] = [
        "template",
        "static",
        "inline",
        "virtual",
        "constexpr",
        "consteval",
        "explicit",
        "extern",
        "friend",
        "nodiscard",
    ];
    let in_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | ':' | '~');
    // without them the name is one word: `void C<int *>::f`
    let before = without_template_args(&sig[..open]);
    let before = before.trim_end().trim_end_matches(in_name);
    let trailing;
    let returned = if words(before).any(|(_, w)| w == "auto") {
        trailing = without_template_args(after.split_once("->").map_or("", |(_, t)| t));
        &trailing
    } else {
        before
    };
    // `void *` is a value, also behind a macro (`API void *f()`)
    let void = words(returned).any(|(k, w)| w == "void" && !returned[k..].contains('*'));
    !void && words(returned).any(|(_, w)| !QUALIFIERS.contains(&w))
}

/// `text` without its `<…>`.
fn without_template_args(text: &str) -> String {
    let mut depth = 0u32;
    let mut outside = |&c: &char| {
        let inside = depth > 0;
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ => return !inside,
        }
        false
    };
    text.chars().filter(|c| outside(c)).collect()
}

/// The scopes before the last name of a path, a function's name or its id (`app::S::f(int)`).
fn scopes(path: &str) -> Vec<String> {
    let path = without_template_args(path.split('(').next().unwrap_or_default());
    let mut names: Vec<String> = path.split("::").map(String::from).collect();
    names.pop();
    names.retain(|n| !n.is_empty());
    names
}

/// Whether a call written `path` can be one of `f`: the scopes written (`other::cost`) end those of
/// `f`, when it has any. A member's receiver tells nothing of its scopes.
fn may_name(path: Option<&str>, f: &Function) -> bool {
    let Some(path) = path.filter(|p| !p.contains(['.', '>'])) else {
        return true;
    };
    let mut written = scopes(path);
    written.retain(|s| !matches!(s.as_str(), "crate" | "self" | "super" | "Self"));
    let known = [scopes(&f.id), scopes(&f.name)];
    written.is_empty()
        || known.iter().all(Vec::is_empty)
        || known.iter().any(|k| k.ends_with(&written))
}

/// The identifiers and numbers of `text` with where each starts.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.split(move |c| !ident(c))
        .filter(|w| !w.is_empty())
        .map(|w| (w.as_ptr() as usize - text.as_ptr() as usize, w))
}

/// Past the `)` that closes the `(` at `open`.
fn closing(blank: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    blank[open..]
        .bytes()
        .position(|c| {
            depth += i32::from(c == b'(') - i32::from(c == b')');
            depth == 0
        })
        .map(|k| open + k + 1)
}

/// A call as it is written: `ns::name(args)`.
struct Call<'c> {
    name: &'c str,
    /// The name with what is before it, unless that is more than names.
    path: Option<&'c str>,
    /// The arguments when there are some and each is one identifier or literal.
    args: Option<Vec<&'c str>>,
    start: usize,
    /// Where the name itself starts.
    named: usize,
    end: usize,
}

/// The calls in the body of `code` to the names `named` takes; `blank` is `code` [`blanked`].
fn calls<'c>(code: &'c str, blank: &str, named: impl Fn(&str) -> bool) -> Vec<Call<'c>> {
    let body = blank.find('{').unwrap_or(blank.len());
    let mut out = Vec::new();
    for (k, word) in words(&blank[body..]) {
        let (start, after) = (body + k, body + k + word.len());
        let open = after + (blank[after..].len() - blank[after..].trim_start().len());
        if !blank[open..].starts_with('(') || !named(word) {
            continue;
        }
        let Some(end) = closing(blank, open) else {
            continue;
        };
        let from = path_start(blank.as_bytes(), start);
        let mut at = open + 1;
        let args = blank[at..end - 1].split(',').map(|part| {
            let raw = code[at..at + part.len()].trim();
            at += part.len() + 1;
            simple_argument(raw, part.trim()).then_some(raw)
        });
        out.push(Call {
            name: &code[start..after],
            path: from.map(|from| &code[from..after]),
            args: args.collect(),
            start: from.unwrap_or(start),
            named: start,
            end,
        });
    }
    out
}

/// Whether the argument `raw` (`blank` without comments and literals) is an identifier or a literal.
fn simple_argument(raw: &str, blank: &str) -> bool {
    if blank.is_empty() {
        return raw.len() > 1 && raw.starts_with(['"', '\'']) && raw.ends_with(['"', '\'']);
    }
    let number = blank
        .trim_start_matches('-')
        .starts_with(|c: char| c.is_ascii_digit());
    let digits = |c: char| c.is_alphanumeric() || c == '_' || (number && matches!(c, '.' | '-'));
    raw == blank && blank.chars().all(digits)
}

/// Whether `second` runs after `first` with the arguments unchanged as far as `blank`, the code, shows:
/// the block of `first` is still open, no jump or other branch is in between, and nothing there
/// assigns an argument, takes its address, declares it anew or reaches into it.
fn repeats(blank: &str, first: &Call<'_>, second: &Call<'_>) -> bool {
    const JUMPS: [&str; 9] = [
        "else",
        "case",
        "default",
        "return",
        "break",
        "continue",
        "goto",
        "throw",
        "co_return",
    ];
    if second.start < first.end {
        return false;
    }
    let between = &blank[first.end..second.start];
    let mut depth = 0;
    let closed = between.bytes().any(|c| {
        depth += i32::from(c == b'{') - i32::from(c == b'}');
        depth < 0
    });
    if closed || between.contains("=>") {
        return false;
    }
    // from the start of the statement: `x = f(x);` assigns after the call
    let statement = blank[..first.start]
        .rfind([';', '{', '}'])
        .map_or(0, |k| k + 1);
    let seen = if between.contains(';') {
        &blank[statement..second.start]
    } else if between.replace("::", "").contains(':') {
        return false; // the two sides of a `?:`
    } else {
        between
    };
    let changed = |arg: &&str| {
        words(seen).any(|(k, w)| w == *arg && changes(&seen[..k], &seen[k + w.len()..]))
    };
    let jump = between.contains(';') && words(seen).any(|(_, w)| JUMPS.contains(&w));
    !jump && !second.args.iter().flatten().any(changed)
}

/// Whether a variable written between `before` and `after` may get another value there.
fn changes(before: &str, after: &str) -> bool {
    let (before, after) = (before.trim_end(), after.trim_start());
    let rest = after.trim_start_matches(|c| "+-*/%&|^<>".contains(c));
    let compared = matches!(&after[..after.len() - rest.len()], "<" | ">");
    let assigned = rest.starts_with('=') && !rest.starts_with("==") && !compared;
    let address = before.ends_with('&') && !before.ends_with("&&");
    let declared = before.bytes().last().is_some_and(is_ident);
    let step = |s: &str| ["++", "--"].map(|op| (s.starts_with(op), s.ends_with(op)));
    assigned
        || address
        || declared
        || before.ends_with(">>")
        || step(after).iter().any(|s| s.0)
        || step(before).iter().any(|s| s.1)
        || ["->", ".", "["].iter().any(|m| after.starts_with(m))
}

/// Whether the call is a statement of its own: `f(x);`.
fn discarded(blank: &str, call: &Call<'_>) -> bool {
    call.path.is_some()
        && blank[call.end..].trim_start().starts_with(';')
        && blank[..call.start].trim_end().ends_with([';', '{', '}'])
}

/// What a name written in a caller calls.
struct Callee<'a> {
    f: &'a Function,
    /// only direct calls, all of `f`
    direct: bool,
    /// the lines and columns of the calls; none when an edge does not tell its own
    sites: Option<BTreeSet<(u32, Option<u32>)>>,
}

/// Where a call starts and where the name in it does (C++ call sites give the one, Rust ones the
/// other): the line in the file and the 1-based column in the code.
type Place = [(u32, u32); 2];

/// The names of callees where a caller may call them, and how far its code was moved left when it
/// was cut out of the file, as the columns of call sites are the file's.
struct Written<'c> {
    by_line: BTreeMap<(&'c str, u32), Vec<Place>>,
    /// The indent that puts the most call sites on such a name; several when they tie.
    indents: Vec<u32>,
}

impl<'c> Written<'c> {
    fn new(
        code: &'c str,
        blank: &str,
        callees: &BTreeMap<&'c str, Callee>,
        place: impl Fn(usize, usize) -> Place,
    ) -> Self {
        let mut by_line: BTreeMap<_, Vec<(Place, Option<&'c str>)>> = BTreeMap::new();
        let body = blank.find('{').unwrap_or(blank.len());
        for (k, word) in words(&blank[body..]) {
            let (start, after) = (body + k, blank[body + k + word.len()..].trim_start());
            let called = ["(", "<", "::<"].iter().any(|open| after.starts_with(open));
            let Some((&name, _)) = callees.get_key_value(word).filter(|_| called) else {
                continue;
            };
            let from = path_start(blank.as_bytes(), start);
            let path = from.map(|f| &code[f..start + word.len()]);
            let at = place(from.unwrap_or(start), start);
            for line in BTreeSet::from(at.map(|(line, _)| line)) {
                by_line.entry((name, line)).or_default().push((at, path));
            }
        }
        let mut votes: BTreeMap<u32, u32> = BTreeMap::new();
        for (&name, callee) in callees {
            for &(line, col) in callee.sites.iter().flatten() {
                let here = by_line
                    .get(&(name, line))
                    .into_iter()
                    .flatten()
                    .filter(|(_, path)| may_name(*path, callee.f))
                    .flat_map(|(at, _)| at.iter());
                let indents: BTreeSet<u32> = here
                    .filter(|at| at.0 == line)
                    .filter_map(|at| col?.checked_sub(at.1))
                    .collect();
                for indent in indents {
                    *votes.entry(indent).or_default() += 1;
                }
            }
        }
        let most = votes.values().max().copied();
        votes.retain(|_, n| Some(*n) == most);
        let indents: Vec<u32> = votes.into_keys().collect();
        let by_line = by_line
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().map(|(at, _)| at).collect()))
            .collect();
        Self { by_line, indents }
    }

    /// Whether `sites`, the calls of the function `name`, list the call at `at` itself, not one in
    /// its arguments or beside it. A site without a column tells only the one call of its line.
    fn lists(&self, sites: &BTreeSet<(u32, Option<u32>)>, name: &str, at: Place) -> bool {
        let by_column = |indent: &u32| {
            at.iter()
                .any(|&(line, col)| sites.contains(&(line, Some(col + indent))))
        };
        let by_line = |&(line, _): &(u32, u32)| {
            sites.contains(&(line, None))
                && (self.by_line.get(&(name, line))).is_some_and(|names| names.len() == 1)
        };
        (!self.indents.is_empty() && self.indents.iter().all(by_column)) || at.iter().any(by_line)
    }
}

struct Cx<'v, 'a> {
    atlas: &'v Atlas,
    view: &'v View<'a>,
    metrics: &'v StaticMetricsIndex,
    prefix: String,
    krate: Option<&'v str>,
}

impl<'a> Cx<'_, 'a> {
    fn in_scope(&self, f: &Function) -> bool {
        self.krate.is_none_or(|k| f.krate == k)
            && (self.prefix.is_empty() || norm_path(&f.file).starts_with(&*self.prefix))
    }

    fn function(&self, id: &str) -> Option<&'a Function> {
        self.view.snapshot.functions.get(id).copied()
    }

    /// Whether one of the functions `ids` is in scope; true for any list when no scope is set.
    fn any_in_scope(&self, ids: &[String]) -> bool {
        (self.prefix.is_empty() && self.krate.is_none())
            || (ids.iter()).any(|id| self.function(id).is_some_and(|f| self.in_scope(f)))
    }

    fn measure(&self, f: &Function) -> StaticMetrics {
        let cached = self.metrics.by_id.get(f.id.as_str()).copied();
        cached.unwrap_or_else(|| StaticMetrics::of(f))
    }

    /// The functions in scope with their metrics, in snapshot order.
    fn scoped(&self) -> impl Iterator<Item = (&'a Function, StaticMetrics)> + '_ {
        let all = self.view.snapshot.functions.values().copied();
        all.filter(|f| self.in_scope(f))
            .map(|f| (f, self.measure(f)))
    }

    fn god_functions(&self, out: &mut Vec<SmellItem>) {
        for (f, m) in self.scoped() {
            let (lines, cyc, nest, fan_out) = (m.lines, m.cyclomatic, m.max_nesting, m.fan_out);
            let god = lines >= 120
                || cyc >= 20
                || (nest >= 6 && lines >= 40)
                || (fan_out >= 15 && lines >= 60);
            if !god {
                continue;
            }
            let score = f64::from(lines) / 120.0
                + f64::from(cyc) / 20.0
                + f64::from(nest) / 6.0
                + f64::from(fan_out) / 15.0;
            out.push(fn_item(
                SmellKind::GodFunction,
                severity(lines >= 250 || cyc >= 40 || nest >= 8),
                score,
                f,
                format!("lines={lines}, cyclomatic={cyc}, maxNesting={nest}, fanOut={fan_out}"),
                json!({"lines": lines, "cyclomatic": cyc, "maxNesting": nest, "params": m.params,
                    "fanIn": m.fan_in, "fanOut": fan_out}),
            ));
        }
    }

    /// A direct call written inside a loop, to a function that loops itself or calls itself: the
    /// loops multiply, and neither body shows it alone. The item is the caller, at the call.
    fn nested_loops(&self, out: &mut Vec<SmellItem>) {
        let edges = || self.view.snapshot.edges.values().flatten();
        let recursive: BTreeSet<&str> = (edges().filter(|e| e.from == e.to))
            .map(|e| e.to.as_str())
            .collect();
        let mut found = Vec::new();
        for e in edges().filter(|e| e.kind == EdgeKind::Call && e.conf.is_none()) {
            let sites = e.sites.iter().flatten();
            let deepest = sites.filter_map(|s| Some((s.loop_depth?, std::cmp::Reverse(s.line))));
            let (Some((outer, line)), Some(caller), Some(callee)) =
                (deepest.max(), self.function(&e.from), self.function(&e.to))
            else {
                continue;
            };
            let recursion = u32::from(recursive.contains(callee.id.as_str()));
            let inner = self.measure(callee).loop_depth.max(recursion);
            if inner > 0 && self.in_scope(caller) {
                found.push((caller, callee, outer, inner, line.0));
            }
        }
        found.sort_by_key(|&(caller, callee, ..)| (&caller.id, &callee.id));
        for (caller, callee, outer, inner, line) in found {
            let item = fn_item(
                SmellKind::NestedLoop,
                severity(outer + inner >= 3),
                f64::from(outer + inner),
                caller,
                format!(
                    "{} at loop depth {outer} calls {}, loop depth {inner}",
                    caller.name, callee.name
                ),
                json!({"callerLoopDepth": outer, "calleeLoopDepth": inner, "callee": callee.id,
                    "callLine": line}),
            );
            out.push(SmellItem {
                line: Some(line),
                ..item
            });
        }
    }

    /// Heap allocations, locks and blocking file I/O written inside a loop of the function's own
    /// body: one item per function, at the deepest (then the first) of them.
    fn loop_hot_ops(&self, out: &mut Vec<SmellItem>) {
        let functions = self.view.snapshot.functions.values().copied();
        let looping: Vec<&Function> = functions
            .filter(|f| self.in_scope(f) && !self.metrics.loopless.contains(f.id.as_str()))
            .collect();
        out.extend(map_functions(&looping, loop_hot_op).into_iter().flatten());
    }

    /// Direct calls whose work may be wasted: the same call written again with nothing seen to change
    /// its arguments, or the value of a long or looping callee dropped. Both are read off the text of
    /// the caller, so `--no-code` data has none.
    fn redundant_calls(&self, out: &mut Vec<SmellItem>) {
        let functions = self.view.snapshot.functions.values().copied();
        for caller in functions.filter(|f| !f.code.is_empty() && self.in_scope(f)) {
            // by the name written at the call; not where that name may be another function too
            let mut callees: BTreeMap<&str, Callee> = BTreeMap::new();
            for e in (self.view.snapshot.edges.get(caller.id.as_str()).into_iter()).flatten() {
                if let Some(g) = self.function(&e.to) {
                    let direct = e.kind == EdgeKind::Call && e.conf.is_none();
                    let known = callees.entry(base_name(&g.name)).or_insert(Callee {
                        f: g,
                        direct,
                        sites: Some(BTreeSet::new()),
                    });
                    known.direct &= direct && known.f.id == g.id;
                    match e.sites.as_deref().filter(|sites| !sites.is_empty()) {
                        Some(sites) => {
                            let sites = sites.iter().map(|s| (s.line, s.col.filter(|&c| c > 0)));
                            known.sites.iter_mut().for_each(|k| k.extend(sites.clone()));
                        }
                        None => known.sites = None,
                    }
                }
            }
            callees.retain(|_, callee| callee.direct);
            if !callees.is_empty() {
                self.redundant_calls_of(caller, &callees, out);
            }
        }
    }

    fn redundant_calls_of(
        &self,
        caller: &Function,
        callees: &BTreeMap<&str, Callee>,
        out: &mut Vec<SmellItem>,
    ) {
        let blank = blanked(&caller.code);
        let calls = calls(&caller.code, &blank, |name| callees.contains_key(name));
        let breaks: Vec<usize> = blank.match_indices('\n').map(|(k, _)| k).collect();
        let line = |&at: &usize| caller.line + breaks.partition_point(|&k| k < at) as u32;
        let place = |start: usize, named: usize| {
            [start, named].map(|at| {
                let before = breaks[..breaks.partition_point(|&k| k < at)].last();
                (line(&at), (at - before.map_or(0, |k| k + 1)) as u32 + 1)
            })
        };
        let written = Written::new(&caller.code, &blank, callees, place);
        for (
            name,
            Callee {
                f: callee, sites, ..
            },
        ) in callees
        {
            // the edge says where it is called; another function of the name may be called too
            let called = |c: &&Call| {
                let at = || place(c.start, c.named);
                c.name == *name
                    && (sites.as_ref()).is_none_or(|sites| written.lists(sites, name, at()))
                    && may_name(c.path, callee)
            };
            let m = self.measure(callee);
            let expensive = m.lines >= 20 || m.loop_depth > 0;
            let (mut repeated, mut again, mut dropped) = (BTreeSet::new(), Vec::new(), Vec::new());
            let mut last = BTreeMap::new();
            for call in calls.iter().filter(called) {
                if expensive && discarded(&blank, call) {
                    dropped.push(call.start);
                }
                // a method may change its receiver, which the text does not show
                if let (Some(path), Some(args)) = (call.path, &call.args)
                    && !path.contains(['.', '>'])
                    && let Some(first) = last.insert((path, args), call)
                    && repeats(&blank, first, call)
                {
                    repeated.extend([first.start, call.start]);
                    again.push(call.start);
                }
            }
            let Some(at) = again.first().or(dropped.first()).map(line) else {
                continue;
            };
            if !returns_value(callee) {
                continue;
            }
            let repeated: Vec<u32> = repeated.iter().map(line).collect();
            let dropped: Vec<u32> = dropped.iter().map(line).collect();
            let mut seen = Vec::new();
            if !again.is_empty() {
                seen.push(format!(
                    "calls {name} again with the same arguments, no change to them seen in between (x{})",
                    again.len()
                ));
            }
            if !dropped.is_empty() {
                seen.push(format!(
                    "drops the value {name} returns (x{}; {} lines, loop depth {})",
                    dropped.len(),
                    m.lines,
                    m.loop_depth
                ));
            }
            let wasted = again.len() + dropped.len();
            let weight = 1.0 + f64::from(m.lines) / 20.0 + f64::from(m.loop_depth);
            let item = fn_item(
                SmellKind::RedundantCall,
                if expensive && !repeated.is_empty() {
                    SmellSeverity::Medium
                } else {
                    SmellSeverity::Low
                },
                wasted as f64 * weight,
                caller,
                format!(
                    "heuristic: {}; side effects of the call are not checked",
                    seen.join("; ")
                ),
                json!({"callee": callee.id, "calleeLines": m.lines,
                    "calleeLoopDepth": m.loop_depth, "repeatedLines": repeated,
                    "discardedLines": dropped}),
            );
            out.push(SmellItem {
                line: Some(at),
                ..item
            });
        }
    }

    fn hubs(&self, out: &mut Vec<SmellItem>) {
        for (f, m) in self.scoped() {
            if m.fan_in < 10 {
                continue;
            }
            let (mut files, mut crates) = (FxHashSet::default(), FxHashSet::default());
            let graph = &self.view.graph;
            let into = graph
                .node(&f.id)
                .into_iter()
                .flat_map(|n| graph.arcs_into(n));
            for (from, ..) in into {
                // a node that is no function has no file
                if let Some((_, c)) = self.view.snapshot.functions.get_index(from as usize) {
                    files.insert(norm_path(&c.file));
                    crates.insert(c.krate.as_str());
                }
            }
            let (fan_in, files, crates) = (m.fan_in, files.len(), crates.len());
            if fan_in < 15 && files < 5 {
                continue;
            }
            let mut metrics = json!({"fanIn": fan_in, "fanOut": m.fan_out, "callerFiles": files,
                "callerCrates": crates});
            // an accessor or an empty destructor that everything calls is no domain hub
            let trivial_leaf = m.fan_out == 0 && f.sem_lines.unwrap_or(m.lines) <= 5;
            let severity = if trivial_leaf {
                metrics["trivialLeaf"] = json!(true);
                SmellSeverity::Low
            } else {
                severity(fan_in >= 50 || files >= 15)
            };
            out.push(fn_item(
                SmellKind::Hub,
                severity,
                f64::from(fan_in) + files as f64 * 2.0,
                f,
                format!("fanIn={fan_in}, callerFiles={files}, callerCrates={crates}"),
                metrics,
            ));
        }
    }

    /// Cycles between modules, a module being the directory of a function's file (its crate for
    /// a file without one).
    fn module_cycles(&self, out: &mut Vec<SmellItem>) {
        let module = |f: &Function| match norm_path(&f.file).rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() => dir.to_string(),
            _ => f.krate.clone(),
        };
        let functions = &self.view.snapshot.functions;
        let of_fn: Vec<String> = functions.values().map(|f| module(f)).collect();
        let names: Vec<&str> = (of_fn.iter().map(String::as_str))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let number = |id: &str| {
            let name = &of_fn[functions.get_index_of(id)?];
            names.binary_search(&name.as_str()).ok()
        };
        let mut scoped = vec![false; names.len()];
        for &f in functions.values().filter(|f| self.in_scope(f)) {
            scoped[number(&f.id).unwrap_or_default()] = true;
        }
        let mut edges: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        for e in self.view.snapshot.edges.values().flatten() {
            if let (Some(a), Some(b)) = (number(&e.from), number(&e.to))
                && a != b
            {
                *edges.entry((a, b)).or_default() += 1;
            }
        }
        let mut adj = vec![Vec::new(); names.len()];
        for &(a, b) in edges.keys() {
            adj[a].push(b);
        }
        for mut scc in tarjan(&adj) {
            if scc.len() < 2 || !scc.iter().any(|&m| scoped[m]) {
                continue;
            }
            scc.sort_unstable();
            let inside: Vec<(&str, &str, usize)> = (edges.iter())
                .filter(|((a, b), _)| scc.contains(a) && scc.contains(b))
                .map(|(&(a, b), &n)| (names[a], names[b], n))
                .collect();
            let edge_count: usize = inside.iter().map(|e| e.2).sum();
            let modules: Vec<&str> = scc.iter().map(|&m| names[m]).collect();
            let target = if modules.len() <= 4 {
                modules.join(" <-> ")
            } else {
                let first = modules[..3].join(" <-> ");
                format!("{first} <-> ... ({} modules)", modules.len())
            };
            let sample: Vec<Value> = (inside.iter().take(10))
                .map(|(from, to, n)| json!({"from": from, "to": to, "edges": n}))
                .collect();
            out.push(SmellItem {
                reason: format!("modules={}, edges={edge_count}", modules.len()),
                metrics: json!({"moduleCount": modules.len(), "edgeCount": edge_count,
                    "modules": modules, "sampleEdges": sample}),
                ..item(
                    SmellKind::ModuleCycle,
                    severity(modules.len() >= 4 || edge_count >= 10),
                    modules.len() as f64 * 10.0 + edge_count as f64,
                    target,
                )
            });
        }
    }

    /// Functions of 15 lines or more (10 active lines where `semLines` counts them, so a stub
    /// under a long inactive `#if` is none) with the same `semHash` (or `hash` where there is
    /// none) at two or more places; one place compiled into several targets counts once.
    fn duplicates(&self, out: &mut Vec<SmellItem>) {
        /// The function, its lines, its active lines.
        type Member<'f> = (&'f Function, u32, u32);
        let mut groups: BTreeMap<(&str, &str), Vec<Member>> = BTreeMap::new();
        for &f in self.view.snapshot.functions.values() {
            let lines = self.measure(f).lines;
            let (key, active, least) = match (f.sem_hash.as_deref(), f.sem_lines) {
                (Some(h), Some(active)) => (("semHash", h), active, 10),
                (Some(h), None) => (("semHash", h), lines, 15),
                (None, _) => (("hash", f.hash.as_str()), lines, 15),
            };
            if active >= least && !key.1.is_empty() {
                groups.entry(key).or_default().push((f, lines, active));
            }
        }
        for ((hash_kind, hash), mut members) in groups {
            if !members.iter().any(|(f, ..)| self.in_scope(f)) {
                continue;
            }
            members.sort_by_key(|(f, ..)| (&f.file, f.line, &f.id));
            members.dedup_by_key(|(f, ..)| (&f.file, f.line));
            let (count, first) = (members.len(), members[0].0);
            if count < 2 {
                continue;
            }
            let max_lines = members.iter().map(|m| m.1).max().unwrap_or_default();
            let max_active = members.iter().map(|m| m.2).max().unwrap_or_default();
            let listed: Vec<Value> = (members.iter().take(20))
                .map(|(f, ..)| json!({"id": f.id, "file": f.file, "line": f.line}))
                .collect();
            let mut metrics = json!({"hashKind": hash_kind, "hash": hash, "count": count,
                "lines": max_lines, "functions": listed});
            if members.iter().any(|(f, ..)| f.sem_lines.is_some()) {
                metrics["activeLines"] = json!(max_active);
            }
            if count > 20 {
                metrics["totalFunctions"] = json!(count);
            }
            out.push(SmellItem {
                target: format!("{hash_kind}:{hash}"),
                ..fn_item(
                    SmellKind::Duplicate,
                    severity(count >= 4 || max_active >= 50),
                    count as f64 * f64::from(max_active),
                    first,
                    format!("count={count}, lines={max_lines}, hashKind={hash_kind}"),
                    metrics,
                )
            });
        }
    }

    /// Functions that no command, no library trait and, where the atlas lists tests, no test
    /// reaches. Without a test list the test roots are unknown and the reason says so.
    fn unreached(&self, out: &mut Vec<SmellItem>) {
        if self.atlas.repo.library == Some(true) && self.view.snapshot.commands.is_empty() {
            return;
        }
        let snapshot = &self.view.snapshot;
        let commands = snapshot.commands.len();
        let tests = match &snapshot.tests {
            Some(tests) => Some(tests.values().copied().collect::<Vec<_>>()),
            None => self.atlas.tests.as_ref().map(|t| t.iter().collect()),
        };
        let roots: Option<Vec<&str>> = tests.map(|tests| {
            let entries = tests.into_iter().flat_map(|t| t.entry.iter().flatten());
            entries.map(String::as_str).collect()
        });
        let (ids, reach) = match self.view.nowhere_reach(roots.as_deref(), Some(&[])) {
            NowhereReach::Complete { unreached, .. } => (unreached, "unreached"),
            NowhereReach::Unknown => (self.view.unreached().nowhere, "unknown"),
        };
        for f in ids.into_iter().filter_map(|id| self.function(id)) {
            if !self.in_scope(f) {
                continue;
            }
            let m = self.measure(f);
            let severity = if m.lines >= 80 {
                SmellSeverity::Medium
            } else {
                SmellSeverity::Low
            };
            out.push(fn_item(
                SmellKind::Unreached,
                severity,
                f64::from(m.lines) + f64::from(m.fan_out),
                f,
                format!(
                    "commands={commands}, nowhereReach={reach}, lines={}, fanIn={}",
                    m.lines, m.fan_in
                ),
                json!({"lines": m.lines, "fanIn": m.fan_in, "fanOut": m.fan_out,
                    "commandCount": commands, "reachKind": reach}),
            ));
        }
    }

    /// Globals that several functions share and at least one writes, from the reference index;
    /// without one, the couplings and the app variables with several handlers.
    fn global_state(&self, index: Option<&RefsIndex>, out: &mut Vec<SmellItem>) {
        let Some(refs) = &self.atlas.refs else {
            return self.shared_without_refs(out);
        };
        let built;
        let index = match index {
            Some(index) => index,
            None => {
                built = build_refs_index(self.atlas);
                &built
            }
        };
        let globals = refs.symbols.iter().enumerate();
        for (i, sym) in globals.filter(|(_, s)| s.kind == RefKind::Global) {
            let users: Vec<(&Function, u8)> = (index.by_sym.get(i).into_iter().flatten())
                .filter_map(|(id, access, _)| Some((self.function(id)?, *access)))
                .collect();
            let count = |bit: u8| users.iter().filter(|u| u.1 & bit != 0).count();
            let (readers, writers, total) = (count(1), count(2), users.len());
            if !((total >= 2 && writers >= 1) || writers >= 2) {
                continue;
            }
            let own_file = self.krate.is_none() && norm_path(&sym.file).starts_with(&*self.prefix);
            if !own_file && !users.iter().any(|(f, _)| self.in_scope(f)) {
                continue;
            }
            let writing = users.iter().filter(|u| u.1 & 2 != 0).take(10);
            let sample: Vec<&str> = writing.map(|(f, _)| f.id.as_str()).collect();
            out.push(SmellItem {
                file: Some(sym.file.clone()),
                line: Some(sym.line),
                reason: format!("writers={writers}, readers={readers}, total={total}"),
                metrics: json!({"source": "refs", "symbol": sym.symbol, "name": sym.name,
                    "readers": readers, "writers": writers, "total": total,
                    "writerSample": sample}),
                ..item(
                    SmellKind::GlobalState,
                    severity(writers >= 3 || (writers >= 2 && total >= 6)),
                    writers as f64 * 5.0 + total as f64,
                    sym.symbol.clone(),
                )
            });
        }
    }

    fn shared_without_refs(&self, out: &mut Vec<SmellItem>) {
        let couplings = self.atlas.couplings.iter().flatten();
        let app_vars = (self.atlas.surfaces.iter().flatten()).filter(|s| s.kind == "app_var");
        let shared = couplings
            .map(|c| ("couplings", &c.id, &c.label, &c.functions))
            .chain(app_vars.map(|s| ("app_var", &s.name, &s.name, &s.handlers)));
        for (source, target, name, functions) in shared {
            if functions.len() < 2 || !self.any_in_scope(functions) {
                continue;
            }
            let sample: Vec<&String> = functions.iter().take(10).collect();
            out.push(SmellItem {
                reason: format!("source={source}, functions={}", functions.len()),
                metrics: json!({"source": source, "name": name, "total": functions.len(),
                    "functions": sample}),
                ..item(
                    SmellKind::GlobalState,
                    SmellSeverity::Medium,
                    functions.len() as f64,
                    target.clone(),
                )
            });
        }
    }
}

/// Tarjan's strongly connected components of the graph `adj` (node -> sorted successors),
/// with a work list in place of recursion.
fn tarjan(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let n = adj.len();
    let (mut index, mut low, mut on_stack) = (vec![UNSEEN; n], vec![0; n], vec![false; n]);
    let (mut next, mut stack, mut out) = (0, Vec::new(), Vec::new());
    for root in 0..n {
        if index[root] != UNSEEN {
            continue;
        }
        let mut work = vec![(root, 0usize)];
        while let Some(top) = work.last_mut() {
            let (v, i) = *top;
            top.1 += 1;
            if i == 0 {
                (index[v], low[v]) = (next, next);
                next += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = adj[v].get(i) {
                if index[w] == UNSEEN {
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut scc = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    scc.push(w);
                    if w == v {
                        break;
                    }
                }
                out.push(scc);
            }
        }
    }
    out
}
