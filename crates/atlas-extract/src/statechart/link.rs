use super::{Dot, Files, Problem, Spec, parse_dot, parse_spec, problem, trace::parse_trace};
use atlas_model::History;

use atlas_model::schema::{
    Atlas, ScAction, ScBug, ScInvariant, ScState, ScTransition, ScVariable, Statechart,
};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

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
            let name = super::spec::IDENT
                .find(inner)
                .map(|w| w.as_str().to_string());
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
    if let Some(trace) = tlc_trace(text) {
        return tlc_bug(&trace, invariant, states, transitions, problems);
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

fn step_missing(problems: &mut Vec<Problem>, i: usize, f: &str, t: &str, a: &str) {
    problems.push(problem(
        "bug_step_unknown",
        format!("report.md 버그 경로 {i}번째 단계: {f} → {t} ({a}) 전이가 graph.dot에 없음"),
    ));
}

fn tlc_bug(
    trace: &[(Option<String>, Vec<String>)],
    invariant: Option<String>,
    states: &[ScState],
    transitions: &[ScTransition],
    problems: &mut Vec<Problem>,
) -> Option<ScBug> {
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
    ok.then_some(ScBug {
        invariant,
        states: ids,
        actions,
    })
}
