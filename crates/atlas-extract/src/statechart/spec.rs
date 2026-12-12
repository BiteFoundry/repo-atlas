use super::{Problem, problem};
use regex::Regex;
use std::sync::LazyLock;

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
pub(super) static IDENT: LazyLock<Regex> =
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

fn copy_string(it: &mut impl Iterator<Item = char>, out: &mut String) {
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
            '"' => copy_string(&mut it, &mut out),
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

fn definitions(body: &str, spec: &mut Spec) {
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
    definitions(&body, &mut spec);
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
