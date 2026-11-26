//! The statechart skill's output and trace.json (BUILD-GUIDE 4장) → the data's `statechart`
//! (DATA-SCHEMA 11장). The join key is the TLA+ action name: graph.dot labels its edges with it and
//! SPEC.tla defines it.
//!
//! - `SPEC.tla`: the MODULE name, VARIABLES, the actions (definitions at the start of a line whose
//!   body primes a variable or says UNCHANGED, in source order) and the invariants (`INVARIANT`
//!   lines, also inside `\*` comments; `SPEC.cfg` beside it is read too when there is one)
//! - `graph.dot`: the state graph as TLC dumps it (`-dump dot,actionlabels`). Nodes are states,
//!   with the TLA+ assignments as label; a node drawn `style=filled` is an initial state; an edge
//!   is a transition labelled with its action. The `cluster_legend` subgraph is skipped
//! - `report.md` (optional): the bug path, as a TLC error trace (`State 1: <Initial predicate>`
//!   …) or a line `버그 경로: A -> B -> C` walked from the initial state
//! - `trace.json`: what implements each action, what holds each variable, what checks each
//!   invariant (format in BUILD-GUIDE 4장)
//!
//! chart.mmd and view.mjs are not read: their labels are for readers, and graph.dot already has the
//! action names. Every problem has a fixed code; the same files give the same chart and problems.

use atlas_model::History;
use atlas_model::schema::{
    Atlas, ScAction, ScBug, ScInvariant, ScState, ScTransition, ScVariable, Statechart,
};
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

/// Something in the files that keeps the chart from being made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}  {}", self.code, self.message)
    }
}

fn problem(code: &'static str, message: impl Into<String>) -> Problem {
    Problem {
        code,
        message: message.into(),
    }
}

/// The files of one statechart folder.
#[derive(Debug, Clone, Default)]
pub struct Files {
    pub spec: String,
    /// SPEC.cfg, when there is one
    pub cfg: Option<String>,
    pub dot: String,
    /// report.md, when there is one
    pub report: Option<String>,
    pub trace: String,
}

impl Files {
    /// Reads SPEC.tla, graph.dot and trace.json (needed), SPEC.cfg and report.md (when there).
    pub fn read(dir: &Path) -> Result<Self, Vec<Problem>> {
        let mut problems = Vec::new();
        let mut need = |name: &str| match std::fs::read_to_string(dir.join(name)) {
            Ok(t) => t,
            Err(e) => {
                problems.push(problem(
                    "sc_file_missing",
                    format!("{} 읽기 실패: {e}", dir.join(name).display()),
                ));
                String::new()
            }
        };
        let (spec, dot, trace) = (need("SPEC.tla"), need("graph.dot"), need("trace.json"));
        if !problems.is_empty() {
            return Err(problems);
        }
        let maybe = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        Ok(Self {
            spec,
            cfg: maybe("SPEC.cfg"),
            dot,
            report: maybe("report.md"),
            trace,
        })
    }
}

/// Reads the folder and makes the chart against the last snapshot of `atlas`.
pub fn read_dir(dir: &Path, atlas: &Atlas) -> Result<Statechart, Vec<Problem>> {
    build(&Files::read(dir)?, atlas)
}

/// The chart from the files, its functions resolved in the last snapshot of `atlas` (by id, or
/// by SCIP symbol) and its tests among `atlas.tests`.
pub fn build(files: &Files, atlas: &Atlas) -> Result<Statechart, Vec<Problem>> {
    let mut problems = Vec::new();
    let spec = parse_spec(&files.spec, files.cfg.as_deref(), &mut problems);
    let (dot, dot_ok) = match parse_dot(&files.dot) {
        Ok(d) => (d, true),
        Err(p) => {
            problems.push(p);
            (Dot::default(), false)
        }
    };
    let (states, transitions) = graph(&dot, &spec, &mut problems);
    let trace = parse_trace(&files.trace, &spec, &mut problems);
    let refs = Refs::new(atlas);
    let actions: Vec<ScAction> = spec
        .actions
        .iter()
        .map(|name| {
            let (list, note) = trace
                .actions
                .get(name)
                .cloned()
                .unwrap_or((Vec::new(), None));
            let mut functions: Vec<String> = Vec::new();
            for r in &list {
                match refs.function(r) {
                    Some(id) => {
                        if !functions.iter().any(|f| f == id) {
                            functions.push(id.to_string());
                        }
                    }
                    None => problems.push(problem(
                        "trace_fn_unknown",
                        format!("trace.json actions.{name}: 데이터에 없는 함수 {r} (함수 id나 SCIP 심볼)"),
                    )),
                }
            }
            ScAction {
                name: name.clone(),
                functions,
                note,
            }
        })
        .collect();
    let invariants: Vec<ScInvariant> = spec
        .invariants
        .iter()
        .map(|name| {
            let (mut functions, mut tests): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
            for r in trace.invariants.get(name).into_iter().flatten() {
                if let Some(id) = refs.function(r) {
                    if !functions.iter().any(|f| f == id) {
                        functions.push(id.to_string());
                    }
                } else if refs.tests.iter().any(|t| t == r) {
                    if !tests.contains(r) {
                        tests.push(r.clone());
                    }
                } else {
                    problems.push(problem(
                        "trace_fn_unknown",
                        format!(
                            "trace.json invariants.{name}: 데이터에 없는 함수나 테스트 {r} (함수 id, SCIP 심볼, 테스트 이름)"
                        ),
                    ));
                }
            }
            ScInvariant {
                name: name.clone(),
                functions: (!functions.is_empty()).then_some(functions),
                tests: (!tests.is_empty()).then_some(tests),
            }
        })
        .collect();
    let variables: Vec<ScVariable> = spec
        .variables
        .iter()
        .map(|name| ScVariable {
            name: name.clone(),
            maps: trace.variables.get(name).cloned(),
        })
        .collect();
    // a path is read only against a graph that was read
    let bug = match &files.report {
        Some(text) if dot_ok => bug_path(text, &states, &transitions, &spec, &mut problems),
        _ => None,
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(Statechart {
        name: spec.module,
        variables: (!variables.is_empty()).then_some(variables),
        states,
        transitions,
        actions,
        invariants: (!invariants.is_empty()).then_some(invariants),
        bug,
    })
}

/// Function ids and symbols of the last snapshot, and the test names.
struct Refs<'a> {
    ids: HashMap<&'a str, ()>,
    symbols: HashMap<&'a str, &'a str>,
    tests: Vec<&'a str>,
}

impl<'a> Refs<'a> {
    fn new(atlas: &'a Atlas) -> Self {
        let h = History::new(atlas);
        let last = h.snapshot(h.len() - 1);
        let mut ids = HashMap::new();
        let mut symbols = HashMap::new();
        for (id, f) in &last.functions {
            ids.insert(*id, ());
            if let Some(s) = f.symbol.as_deref() {
                symbols.entry(s).or_insert(*id);
            }
        }
        Self {
            ids,
            symbols,
            tests: atlas
                .tests
                .iter()
                .flatten()
                .map(|t| t.name.as_str())
                .collect(),
        }
    }

    /// The function id a trace.json entry names: an id, else a symbol.
    fn function<'r>(&'r self, r: &'r str) -> Option<&'r str> {
        if self.ids.contains_key(r) {
            return Some(r);
        }
        self.symbols.get(r).copied()
    }
}

// ---------------------------------------------------------------------------------------------
// SPEC.tla

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    pub module: String,
    pub variables: Vec<String>,
    /// every definition at the start of a line, in source order
    pub definitions: Vec<String>,
    /// the definitions that are actions, in source order
    pub actions: Vec<String>,
    pub invariants: Vec<String>,
}

static MODULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-{4,}\s*MODULE\s+([A-Za-z_][A-Za-z0-9_]*)").expect("static"));
static VARIABLES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bVARIABLES?\s+([A-Za-z_][A-Za-z0-9_]*(?:\s*,\s*[A-Za-z_][A-Za-z0-9_]*)*)")
        .expect("static")
});
static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:LOCAL\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*(?:\([^)]*\)|\[[^\]]*\])?\s*==")
        .expect("static")
});
static IDENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").expect("static"));
/// TLC configuration keywords: an INVARIANT list ends at the next one
const CFG_KEYWORDS: [&str; 18] = [
    "CONSTANT",
    "CONSTANTS",
    "INIT",
    "NEXT",
    "SPECIFICATION",
    "PROPERTY",
    "PROPERTIES",
    "INVARIANT",
    "INVARIANTS",
    "SYMMETRY",
    "VIEW",
    "CONSTRAINT",
    "CONSTRAINTS",
    "ACTION_CONSTRAINT",
    "ACTION_CONSTRAINTS",
    "CHECK_DEADLOCK",
    "POSTCONDITION",
    "ALIAS",
];

/// The text without comments (`\*` to the end of the line, nested `(* *)`), strings kept; line
/// breaks stay where they were.
fn strip_tla_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    let mut depth = 0usize;
    while let Some(c) = it.next() {
        if depth > 0 {
            match c {
                '(' if it.peek() == Some(&'*') => {
                    it.next();
                    depth += 1;
                }
                '*' if it.peek() == Some(&')') => {
                    it.next();
                    depth -= 1;
                }
                '\n' => out.push('\n'),
                _ => {}
            }
            continue;
        }
        match c {
            '(' if it.peek() == Some(&'*') => {
                it.next();
                depth = 1;
            }
            '\\' if it.peek() == Some(&'*') => {
                for d in it.by_ref() {
                    if d == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '"' => {
                out.push('"');
                while let Some(d) = it.next() {
                    out.push(d);
                    if d == '\\' {
                        if let Some(e) = it.next() {
                            out.push(e);
                        }
                    } else if d == '"' || d == '\n' {
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The text with string literals emptied, to look for primes outside strings.
fn without_strings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_str = false;
    let mut escaped = false;
    for c in text.chars() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
                out.push('"');
            }
            continue;
        }
        if c == '"' {
            in_str = true;
        }
        out.push(c);
    }
    out
}

/// Invariant names in INVARIANT lines (a `\*` comment prefix allowed): names on the same line,
/// or on the following lines up to a blank line or the next configuration keyword.
fn invariant_lines(text: &str, out: &mut Vec<String>) {
    let mut open = false;
    for raw in text.lines() {
        let line = raw.trim_start();
        let line = line
            .strip_prefix("\\*")
            .map_or(line, str::trim_start)
            .trim_end();
        let mut words = line.split([' ', '\t', ',']).filter(|w| !w.is_empty());
        let first = words.next();
        match first {
            Some("INVARIANT" | "INVARIANTS") => {
                let names: Vec<&str> = words.collect();
                open = names.is_empty();
                for n in names {
                    if IDENT.find(n).is_some_and(|m| m.as_str() == n) && !out.iter().any(|o| o == n)
                    {
                        out.push(n.to_string());
                    }
                }
            }
            None => open = false,
            Some(w) if open => {
                if CFG_KEYWORDS.contains(&w) || IDENT.find(w).is_none_or(|m| m.as_str() != w) {
                    open = false;
                    continue;
                }
                for n in std::iter::once(w).chain(words) {
                    if IDENT.find(n).is_some_and(|m| m.as_str() == n) && !out.iter().any(|o| o == n)
                    {
                        out.push(n.to_string());
                    }
                }
            }
            Some(_) => {}
        }
    }
}

/// Reads what the chart needs from SPEC.tla (and SPEC.cfg).
pub fn parse_spec(text: &str, cfg: Option<&str>, problems: &mut Vec<Problem>) -> Spec {
    let code = strip_tla_comments(text);
    let mut spec = Spec::default();
    match MODULE.captures(&code) {
        Some(m) => spec.module = m[1].to_string(),
        None => problems.push(problem(
            "tla_module_missing",
            "SPEC.tla에 ---- MODULE 이름 ---- 줄이 없음",
        )),
    }
    // the module body: up to the ==== line that ends it
    let body = code
        .lines()
        .take_while(|l| !l.trim_start().starts_with("===="))
        .collect::<Vec<_>>()
        .join("\n");
    for m in VARIABLES.captures_iter(&body) {
        for v in IDENT.find_iter(&m[1]) {
            if !spec.variables.iter().any(|x| x == v.as_str()) {
                spec.variables.push(v.as_str().to_string());
            }
        }
    }
    // definitions start a line; their body goes on over the indented lines below
    let lines: Vec<&str> = body.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let Some(m) = DEFINITION.captures(lines[i]) else {
            i += 1;
            continue;
        };
        let name = m[1].to_string();
        let mut def = lines[i][m.get(0).expect("whole match").end()..].to_string();
        i += 1;
        while i < lines.len() && (lines[i].is_empty() || lines[i].starts_with([' ', '\t'])) {
            def.push('\n');
            def.push_str(lines[i]);
            i += 1;
        }
        let plain = without_strings(&def);
        let primes = plain.contains('\'') || plain.contains("UNCHANGED");
        if !spec.definitions.contains(&name) {
            if primes {
                spec.actions.push(name.clone());
            }
            spec.definitions.push(name);
        }
    }
    invariant_lines(text, &mut spec.invariants);
    if let Some(cfg) = cfg {
        invariant_lines(cfg, &mut spec.invariants);
    }
    for inv in &spec.invariants {
        if !spec.definitions.contains(inv) {
            problems.push(problem(
                "tla_invariant_unknown",
                format!("INVARIANT {inv}가 SPEC.tla에 정의되어 있지 않음"),
            ));
        }
    }
    spec
}

// ---------------------------------------------------------------------------------------------
// graph.dot

/// The attributes of one DOT statement, as (name, value) in file order.
pub type Attrs = Vec<(String, String)>;

/// A DOT graph as statements: nodes and edges in file order, each with its own attributes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dot {
    /// node ids in first-appearance order, with the attributes of their node statements
    pub nodes: Vec<(String, Attrs)>,
    /// (from, to, attributes)
    pub edges: Vec<(String, String, Attrs)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    /// an identifier, number or quoted string (unquoted, escapes kept)
    Id(String),
    Punct(char),
    /// `->` or `--`
    Arrow,
}

fn dot_tokens(text: &str) -> Result<Vec<(Tok, usize)>, Problem> {
    let cs: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line) = (0usize, 1usize);
    let bad =
        |line: usize, why: &str| problem("dot_syntax", format!("graph.dot {line}번째 줄: {why}"));
    let mut start_of_line = true;
    while i < cs.len() {
        let c = cs[i];
        if c == '\n' {
            line += 1;
            i += 1;
            start_of_line = true;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // a line starting with # is a preprocessor line
        if c == '#' && start_of_line {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
            continue;
        }
        start_of_line = false;
        if c == '/' && cs.get(i + 1) == Some(&'/') {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && cs.get(i + 1) == Some(&'*') {
            i += 2;
            while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                if cs[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            if i >= cs.len() {
                return Err(bad(line, "닫히지 않은 주석"));
            }
            i += 2;
            continue;
        }
        if c == '-' && matches!(cs.get(i + 1), Some('>' | '-')) {
            out.push((Tok::Arrow, line));
            i += 2;
            continue;
        }
        if c == '"' {
            let at = line;
            let mut s = String::new();
            i += 1;
            loop {
                let Some(&d) = cs.get(i) else {
                    return Err(bad(at, "닫히지 않은 문자열"));
                };
                i += 1;
                match d {
                    '"' => break,
                    '\\' => {
                        // a backslash before a line break continues the string
                        match cs.get(i) {
                            Some('\n') => {
                                line += 1;
                                i += 1;
                            }
                            Some(&e) => {
                                s.push('\\');
                                s.push(e);
                                i += 1;
                            }
                            None => {}
                        }
                    }
                    '\n' => {
                        line += 1;
                        s.push('\n');
                    }
                    _ => s.push(d),
                }
            }
            // "a" + "b" is one string
            match out.last_mut() {
                Some((Tok::Punct('+'), _)) => {
                    out.pop();
                    match out.last_mut() {
                        Some((Tok::Id(prev), _)) => prev.push_str(&s),
                        _ => return Err(bad(at, "+ 앞에 문자열이 없음")),
                    }
                }
                _ => out.push((Tok::Id(s), at)),
            }
            continue;
        }
        if c == '<' {
            // an HTML string: kept as written, without the outer brackets
            let at = line;
            let mut depth = 0usize;
            let mut s = String::new();
            loop {
                let Some(&d) = cs.get(i) else {
                    return Err(bad(at, "닫히지 않은 HTML 문자열"));
                };
                i += 1;
                match d {
                    '<' => depth += 1,
                    '>' => depth -= 1,
                    '\n' => line += 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                if !(d == '<' && depth == 1) {
                    s.push(d);
                }
            }
            out.push((Tok::Id(s), at));
            continue;
        }
        if c.is_alphanumeric() || c == '_' || c == '.' || c == '-' || !c.is_ascii() {
            let mut s = String::new();
            while i < cs.len() {
                let d = cs[i];
                let ok = d.is_alphanumeric()
                    || d == '_'
                    || d == '.'
                    || !d.is_ascii()
                    || (d == '-' && s.is_empty());
                if !ok {
                    break;
                }
                s.push(d);
                i += 1;
            }
            out.push((Tok::Id(s), line));
            continue;
        }
        if "{}[]=;,:+".contains(c) {
            out.push((Tok::Punct(c), line));
            i += 1;
            continue;
        }
        return Err(bad(line, &format!("알 수 없는 글자 {c:?}")));
    }
    Ok(out)
}

struct DotParser {
    toks: Vec<(Tok, usize)>,
    at: usize,
    dot: Dot,
}

impl DotParser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at).map(|t| &t.0)
    }
    fn line(&self) -> usize {
        self.toks
            .get(self.at)
            .or(self.toks.last())
            .map_or(1, |t| t.1)
    }
    fn bad(&self, why: &str) -> Problem {
        problem(
            "dot_syntax",
            format!("graph.dot {}번째 줄: {why}", self.line()),
        )
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.at).map(|t| t.0.clone());
        self.at += 1;
        t
    }
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(&Tok::Punct(c)) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn id(&mut self) -> Result<String, Problem> {
        match self.next() {
            Some(Tok::Id(s)) => Ok(s),
            _ => {
                self.at -= 1;
                Err(self.bad("이름이 와야 함"))
            }
        }
    }
    fn keyword(t: Option<&Tok>, k: &str) -> bool {
        matches!(t, Some(Tok::Id(s)) if s.eq_ignore_ascii_case(k))
    }
    /// `[a=b, c=d] [e=f]`, as many lists as there are
    fn attrs(&mut self) -> Result<Vec<(String, String)>, Problem> {
        let mut out = Vec::new();
        while self.eat('[') {
            loop {
                if self.eat(']') {
                    break;
                }
                let k = self.id()?;
                let v = if self.eat('=') {
                    self.id()?
                } else {
                    "true".into()
                };
                out.push((k, v));
                let _ = self.eat(',') || self.eat(';');
            }
        }
        Ok(out)
    }
    fn node(&mut self, id: &str, attrs: Vec<(String, String)>, legend: bool) {
        if legend {
            return;
        }
        match self.dot.nodes.iter_mut().find(|(n, _)| n == id) {
            Some((_, a)) => a.extend(attrs),
            None => self.dot.nodes.push((id.to_string(), attrs)),
        }
    }
    /// statements up to the closing brace
    fn stmts(&mut self, legend: bool) -> Result<(), Problem> {
        loop {
            match self.peek() {
                None => return Err(self.bad("닫는 } 가 없음")),
                Some(Tok::Punct('}')) => {
                    self.at += 1;
                    return Ok(());
                }
                Some(Tok::Punct(';')) => {
                    self.at += 1;
                }
                Some(Tok::Punct('{')) => {
                    self.at += 1;
                    self.stmts(legend)?;
                }
                t if Self::keyword(t, "subgraph") => {
                    self.at += 1;
                    let mut inner = legend;
                    if let Some(Tok::Id(name)) = self.peek() {
                        inner |= name.starts_with("cluster_legend");
                        self.at += 1;
                    }
                    if !self.eat('{') {
                        return Err(self.bad("subgraph 뒤에 { 가 와야 함"));
                    }
                    self.stmts(inner)?;
                }
                t if Self::keyword(t, "graph")
                    || Self::keyword(t, "node")
                    || Self::keyword(t, "edge") =>
                {
                    self.at += 1;
                    self.attrs()?;
                }
                Some(Tok::Id(_)) => {
                    let first = self.id()?;
                    if self.eat('=') {
                        self.id()?;
                        continue;
                    }
                    let mut chain = vec![first];
                    self.port()?;
                    while self.peek() == Some(&Tok::Arrow) {
                        self.at += 1;
                        if self.peek() == Some(&Tok::Punct('{'))
                            || Self::keyword(self.peek(), "subgraph")
                        {
                            return Err(self.bad("엣지 끝에 subgraph는 읽지 않음"));
                        }
                        chain.push(self.id()?);
                        self.port()?;
                    }
                    let attrs = self.attrs()?;
                    if chain.len() == 1 {
                        self.node(&chain[0], attrs, legend);
                    } else {
                        for n in &chain {
                            self.node(n, Vec::new(), legend);
                        }
                        if !legend {
                            for w in chain.windows(2) {
                                self.dot
                                    .edges
                                    .push((w[0].clone(), w[1].clone(), attrs.clone()));
                            }
                        }
                    }
                }
                _ => return Err(self.bad("문장이 와야 함")),
            }
        }
    }
    /// `:port` or `:port:compass` after a node id, ignored
    fn port(&mut self) -> Result<(), Problem> {
        while self.eat(':') {
            self.id()?;
        }
        Ok(())
    }
}

/// Reads a DOT graph: `[strict] (graph|digraph) [name] { … }`.
pub fn parse_dot(text: &str) -> Result<Dot, Problem> {
    let toks = dot_tokens(text)?;
    let mut p = DotParser {
        toks,
        at: 0,
        dot: Dot::default(),
    };
    if DotParser::keyword(p.peek(), "strict") {
        p.at += 1;
    }
    if !(DotParser::keyword(p.peek(), "digraph") || DotParser::keyword(p.peek(), "graph")) {
        return Err(p.bad("digraph로 시작해야 함"));
    }
    p.at += 1;
    if let Some(Tok::Id(_)) = p.peek() {
        p.at += 1;
    }
    if !p.eat('{') {
        return Err(p.bad("{ 가 와야 함"));
    }
    p.stmts(false)?;
    if p.at < p.toks.len() {
        return Err(p.bad("그래프가 끝난 뒤에 글자가 더 있음"));
    }
    Ok(p.dot)
}

fn attr<'a>(attrs: &'a [(String, String)], k: &str) -> Option<&'a str> {
    attrs
        .iter()
        .rev()
        .find(|(a, _)| a == k)
        .map(|(_, v)| v.as_str())
}

/// A DOT label as lines: escapes undone, `\n`, `\l`, `\r` as line breaks, each line without a
/// leading `/\\`.
pub fn label_lines(label: &str) -> Vec<String> {
    let mut text = String::new();
    let mut it = label.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match it.next() {
            Some('n' | 'l' | 'r') => text.push('\n'),
            Some(e) => text.push(e),
            None => text.push('\\'),
        }
    }
    conjuncts(text.lines())
}

/// TLA+ assignment lines (`/\ x = 1`) as conjuncts: the `/\\` taken off, spaces collapsed; a line
/// not starting with `/\\` continues the one before.
fn conjuncts<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        let t = l.trim();
        if t.is_empty() {
            continue;
        }
        let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        match t.strip_prefix("/\\") {
            Some(rest) => out.push(words(rest)),
            None => match out.last_mut() {
                Some(prev) if !prev.is_empty() => {
                    prev.push(' ');
                    prev.push_str(&words(t));
                }
                _ => out.push(words(t)),
            },
        }
    }
    out
}

/// A state label's lines (one conjunct each), spaces collapsed.
fn label_conjuncts(label: &str) -> Vec<String> {
    label
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect()
}

/// The action an edge label names: the label, or the name before `(` in `Put(v)`.
fn action_of(label: &str) -> &str {
    let t = label.trim();
    match t.find('(') {
        Some(i) if i > 0 => t[..i].trim_end(),
        _ => t,
    }
}

/// States and transitions from the DOT graph; edge labels must be actions of the spec.
fn graph(dot: &Dot, spec: &Spec, problems: &mut Vec<Problem>) -> (Vec<ScState>, Vec<ScTransition>) {
    let states: Vec<ScState> = dot
        .nodes
        .iter()
        .map(|(id, attrs)| ScState {
            id: id.clone(),
            label: attr(attrs, "label").map_or_else(|| id.clone(), |l| label_lines(l).join("\n")),
            init: attr(attrs, "style")
                .is_some_and(|s| s.split(',').any(|w| w.trim() == "filled"))
                .then_some(true),
        })
        .collect();
    let mut transitions: Vec<ScTransition> = Vec::new();
    for (from, to, attrs) in &dot.edges {
        let Some(label) = attr(attrs, "label") else {
            problems.push(problem(
                "dot_label_missing",
                format!("graph.dot 엣지 {from} -> {to}에 action 이름(label)이 없음"),
            ));
            continue;
        };
        let action = action_of(label);
        if !spec.actions.iter().any(|a| a == action) {
            problems.push(problem(
                "dot_action_unknown",
                format!("graph.dot 엣지 {from} -> {to}의 {action}가 SPEC.tla의 action이 아님"),
            ));
            continue;
        }
        let t = ScTransition {
            from: from.clone(),
            to: to.clone(),
            action: action.to_string(),
        };
        if !transitions.contains(&t) {
            transitions.push(t);
        }
    }
    (states, transitions)
}

// ---------------------------------------------------------------------------------------------
// trace.json

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Trace {
    /// action → (function refs, note)
    actions: HashMap<String, (Vec<String>, Option<String>)>,
    variables: HashMap<String, Vec<String>>,
    invariants: HashMap<String, Vec<String>>,
}

fn string_list(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_str().map(str::to_string))
        .collect()
}

fn parse_trace(text: &str, spec: &Spec, problems: &mut Vec<Problem>) -> Trace {
    let mut trace = Trace::default();
    let bad = |problems: &mut Vec<Problem>, why: String| {
        problems.push(problem("trace_json", format!("trace.json: {why}")));
    };
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            bad(problems, format!("JSON 형식 오류 ({e})"));
            return trace;
        }
    };
    let Some(top) = v.as_object() else {
        bad(problems, "객체가 아님".into());
        return trace;
    };
    for (k, x) in top {
        if !matches!(k.as_str(), "actions" | "variables" | "invariants") {
            bad(
                problems,
                format!("모르는 키 {k} (actions, variables, invariants만 씀)"),
            );
            continue;
        }
        let Some(m) = x.as_object() else {
            bad(problems, format!("{k}가 객체가 아님"));
            continue;
        };
        for (name, y) in m {
            match k.as_str() {
                "actions" => {
                    let entry = match y {
                        Value::Array(_) => string_list(y).map(|l| (l, None)),
                        Value::Object(o) => {
                            let unknown = o.keys().find(|k| *k != "functions" && *k != "note");
                            match (unknown, o.get("functions").and_then(string_list)) {
                                (None, Some(l)) => match o.get("note") {
                                    None => Some((l, None)),
                                    Some(Value::String(n)) => Some((l, Some(n.clone()))),
                                    Some(_) => None,
                                },
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    match entry {
                        Some(e) => {
                            if !spec.actions.contains(name) {
                                problems.push(problem(
                                    "trace_action_unknown",
                                    format!("trace.json actions.{name}가 SPEC.tla의 action이 아님"),
                                ));
                            }
                            trace.actions.insert(name.clone(), e);
                        }
                        None => bad(
                            problems,
                            format!(
                                "actions.{name}는 문자열 배열이나 {{\"functions\": [...], \"note\": \"...\"}}이어야 함"
                            ),
                        ),
                    }
                }
                "variables" | "invariants" => {
                    let Some(list) = string_list(y) else {
                        bad(problems, format!("{k}.{name}는 문자열 배열이어야 함"));
                        continue;
                    };
                    if k == "variables" {
                        if !spec.variables.contains(name) {
                            problems.push(problem(
                                "trace_variable_unknown",
                                format!(
                                    "trace.json variables.{name}가 SPEC.tla의 VARIABLES에 없음"
                                ),
                            ));
                        }
                        trace.variables.insert(name.clone(), list);
                    } else {
                        if !spec.invariants.contains(name) {
                            problems.push(problem(
                                "trace_invariant_unknown",
                                format!(
                                    "trace.json invariants.{name}가 SPEC.tla의 INVARIANT에 없음"
                                ),
                            ));
                        }
                        trace.invariants.insert(name.clone(), list);
                    }
                }
                _ => unreachable!("keys checked above"),
            }
        }
    }
    trace
}

// ---------------------------------------------------------------------------------------------
// report.md

static TLC_STATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*State\s+(\d+)\s*:\s*(.*)$").expect("static"));
static VIOLATED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Invariant\s+([A-Za-z_][A-Za-z0-9_]*)\s+is\s+violated").expect("static")
});
static PATH_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*(?:[-*]\s+)?(?:\*\*)?(?:버그 경로|Bug path)(?:\*\*)?\s*[:：]\s*(?:\*\*)?\s*(.+)$",
    )
    .expect("static")
});

/// One state of a TLC trace: the action that led to it (none for the first) and its conjuncts.
fn tlc_trace(text: &str) -> Option<Vec<(Option<String>, Vec<String>)>> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| TLC_STATE.captures(l).is_some_and(|m| &m[1] == "1"))?;
    let mut out: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut body: Vec<&str> = Vec::new();
    let mut header: Option<Option<String>> = None;
    let mut ended_state = false;
    let flush = |header: &mut Option<Option<String>>, body: &mut Vec<&str>, out: &mut Vec<_>| {
        if let Some(h) = header.take() {
            out.push((h, conjuncts(body.drain(..))));
        }
    };
    for l in &lines[start..] {
        if let Some(m) = TLC_STATE.captures(l) {
            flush(&mut header, &mut body, &mut out);
            let rest = m[2].trim();
            if rest.starts_with("Stuttering") {
                break;
            }
            let inner = rest.trim_start_matches('<');
            let name = IDENT.find(inner).map(|w| w.as_str().to_string());
            let first = out.is_empty() || name.as_deref() == Some("Initial");
            header = Some(if first { None } else { name });
            ended_state = false;
            continue;
        }
        let t = l.trim();
        if t.is_empty() || t.starts_with("```") {
            ended_state = true;
            continue;
        }
        if header.is_none() || ended_state || t.contains("Back to state") {
            break;
        }
        body.push(l);
    }
    flush(&mut header, &mut body, &mut out);
    Some(out)
}

fn bug_path(
    text: &str,
    states: &[ScState],
    transitions: &[ScTransition],
    spec: &Spec,
    problems: &mut Vec<Problem>,
) -> Option<ScBug> {
    let invariant = VIOLATED.captures(text).map(|m| m[1].to_string());
    if let Some(inv) = &invariant
        && !spec.invariants.contains(inv)
    {
        problems.push(problem(
            "bug_invariant_unknown",
            format!("report.md의 규칙 {inv}가 SPEC.tla의 INVARIANT에 없음"),
        ));
    }
    let step_missing = |problems: &mut Vec<Problem>, i: usize, f: &str, t: &str, a: &str| {
        problems.push(problem(
            "bug_step_unknown",
            format!("report.md 버그 경로 {i}번째 단계: {f} → {t} ({a}) 전이가 graph.dot에 없음"),
        ));
    };
    if let Some(trace) = tlc_trace(text) {
        let key = |c: &[String]| {
            let mut v = c.to_vec();
            v.sort();
            v
        };
        let mut ids: Vec<String> = Vec::new();
        let mut actions: Vec<String> = Vec::new();
        for (i, (action, cs)) in trace.iter().enumerate() {
            let want = key(cs);
            let Some(s) = states
                .iter()
                .find(|s| key(&label_conjuncts(&s.label)) == want)
            else {
                problems.push(problem(
                    "bug_state_unknown",
                    format!(
                        "report.md 버그 경로 State {}: graph.dot에 같은 상태가 없음 ({})",
                        i + 1,
                        cs.join(" /\\ ")
                    ),
                ));
                return None;
            };
            if let Some(a) = action {
                actions.push(a.clone());
            }
            ids.push(s.id.clone());
        }
        if ids.len() != actions.len() + 1 {
            problems.push(problem(
                "bug_step_unknown",
                "report.md 버그 경로: 둘째 상태부터 action 이름(<Action ...>)이 있어야 함",
            ));
            return None;
        }
        let mut ok = true;
        for (i, a) in actions.iter().enumerate() {
            let (f, t) = (&ids[i], &ids[i + 1]);
            if !transitions
                .iter()
                .any(|x| &x.from == f && &x.to == t && &x.action == a)
            {
                step_missing(problems, i + 1, f, t, a);
                ok = false;
            }
        }
        return ok.then_some(ScBug {
            invariant,
            states: ids,
            actions,
        });
    }
    let line = text.lines().find_map(|l| PATH_LINE.captures(l))?;
    let actions: Vec<String> = line[1]
        .split(['→', ',', '>'])
        .map(|w| {
            w.trim()
                .trim_end_matches('-')
                .trim()
                .trim_matches('`')
                .trim()
        })
        .filter(|w| !w.is_empty())
        .map(|w| action_of(w).to_string())
        .collect();
    let inits: Vec<&ScState> = states.iter().filter(|s| s.init == Some(true)).collect();
    let [start] = inits.as_slice() else {
        problems.push(problem(
            "bug_step_unknown",
            format!(
                "report.md 버그 경로를 따라갈 시작 상태가 하나가 아님 (graph.dot의 style=filled 상태 {}개)",
                inits.len()
            ),
        ));
        return None;
    };
    let mut ids = vec![start.id.clone()];
    for (i, a) in actions.iter().enumerate() {
        let here = ids.last().expect("a start").clone();
        let next: Vec<&ScTransition> = transitions
            .iter()
            .filter(|t| t.from == here && &t.action == a)
            .collect();
        match next.as_slice() {
            [t] => ids.push(t.to.clone()),
            [] => {
                step_missing(problems, i + 1, &here, "?", a);
                return None;
            }
            _ => {
                problems.push(problem(
                    "bug_step_unknown",
                    format!(
                        "report.md 버그 경로 {}번째 단계: {here}에서 {a} 전이가 {}개라 정할 수 없음. TLC 오류 경로 형식으로 쓸 것",
                        i + 1,
                        next.len()
                    ),
                ));
                return None;
            }
        }
    }
    Some(ScBug {
        invariant,
        states: ids,
        actions,
    })
}
