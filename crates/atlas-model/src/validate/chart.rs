use super::{Checker, Ids, get, items};
use serde_json::Value;

const LOCATION: &str = "statechart";

fn id(s: &str) -> Value {
    Value::String(s.into())
}

/// The string values of array field `k` (other items are the field walk's to report).
fn strs<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a str> {
    items(v, k).iter().filter_map(Value::as_str)
}

/// The state chart (docs/DATA-SCHEMA.md 11장): states, actions and the function, test and state
/// names they point at. Fields of the wrong type are left to the field walk.
pub(super) fn check_statechart(ck: &mut Checker, sc: &Value, ids: &Ids<'_>, tests: &[Value]) {
    let states = check_states(ck, sc);
    let actions = check_actions(ck, sc, ids);
    let edges = check_transitions(ck, sc, &states, &actions);
    let invariants = check_invariants(ck, sc, ids, tests);
    if let Some(bug) = get(sc, "bug").filter(|b| b.is_object()) {
        check_bug(ck, bug, &states, &edges, &invariants);
    }
}

fn check_states<'a>(ck: &mut Checker, sc: &'a Value) -> Vec<&'a str> {
    let mut states: Vec<&str> = Vec::new();
    let mut init = false;
    for s in items(sc, "states") {
        init |= get(s, "init") == Some(&Value::Bool(true));
        let Some(sid) = get(s, "id").and_then(Value::as_str) else {
            continue;
        };
        if states.contains(&sid) {
            ck.err(
                "sc_state_duplicate",
                LOCATION,
                id(sid),
                format!("상태 차트: 상태 id 중복 {sid}"),
            );
        }
        states.push(sid);
    }
    if !init {
        ck.warn(
            "sc_init_missing",
            LOCATION,
            Value::Null,
            "상태 차트: 시작 상태(init)가 없음. 화면은 첫 상태에서 시작함".into(),
        );
    }
    states
}

fn check_actions<'a>(ck: &mut Checker, sc: &'a Value, ids: &Ids<'_>) -> Vec<&'a str> {
    let mut actions: Vec<&str> = Vec::new();
    for a in items(sc, "actions") {
        let name = get(a, "name").and_then(Value::as_str);
        if let Some(n) = name {
            if actions.contains(&n) {
                ck.err(
                    "sc_action_duplicate",
                    LOCATION,
                    id(n),
                    format!("상태 차트: action 이름 중복 {n}"),
                );
            }
            actions.push(n);
        }
        let shown = name.unwrap_or("?");
        for f in strs(a, "functions") {
            if !ids.ever(Some(&Value::String(f.into()))) {
                ck.err(
                    "sc_fn_unknown",
                    LOCATION,
                    id(f),
                    format!("상태 차트 action {shown}: 없는 함수 {f}"),
                );
            }
        }
        if get(a, "functions").is_some_and(|f| f.as_array().is_some_and(Vec::is_empty)) {
            ck.warn(
                "sc_action_unmapped",
                LOCATION,
                id(shown),
                format!("상태 차트 action {shown}: 구현 함수가 없음"),
            );
        }
    }
    actions
}

fn check_transitions<'a>(
    ck: &mut Checker,
    sc: &'a Value,
    states: &[&str],
    actions: &[&str],
) -> Vec<(&'a str, &'a str, &'a str)> {
    let mut edges: Vec<(&str, &str, &str)> = Vec::new();
    for t in items(sc, "transitions") {
        let (from, to, action) = (
            get(t, "from").and_then(Value::as_str),
            get(t, "to").and_then(Value::as_str),
            get(t, "action").and_then(Value::as_str),
        );
        for s in [from, to].into_iter().flatten() {
            if !states.contains(&s) {
                ck.err(
                    "sc_state_unknown",
                    LOCATION,
                    id(s),
                    format!("상태 차트 전이: 없는 상태 {s}"),
                );
            }
        }
        if let Some(a) = action
            && !actions.contains(&a)
        {
            ck.err(
                "sc_action_unknown",
                LOCATION,
                id(a),
                format!("상태 차트 전이: actions에 없는 action {a}"),
            );
        }
        if let (Some(f), Some(t), Some(a)) = (from, to, action) {
            edges.push((f, t, a));
        }
    }
    edges
}

fn check_invariants<'a>(
    ck: &mut Checker,
    sc: &'a Value,
    ids: &Ids<'_>,
    tests: &[Value],
) -> Vec<&'a str> {
    let test_names: Vec<&str> = tests
        .iter()
        .filter_map(|t| get(t, "name").and_then(Value::as_str))
        .collect();
    let mut invariants: Vec<&str> = Vec::new();
    for inv in items(sc, "invariants") {
        let name = get(inv, "name").and_then(Value::as_str);
        invariants.extend(name);
        let shown = name.unwrap_or("?");
        for f in strs(inv, "functions") {
            if !ids.ever(Some(&Value::String(f.into()))) {
                ck.err(
                    "sc_fn_unknown",
                    LOCATION,
                    id(f),
                    format!("상태 차트 규칙 {shown}: 없는 함수 {f}"),
                );
            }
        }
        for t in strs(inv, "tests") {
            if !test_names.contains(&t) {
                ck.err(
                    "sc_test_unknown",
                    LOCATION,
                    id(t),
                    format!("상태 차트 규칙 {shown}: tests에 없는 테스트 {t}"),
                );
            }
        }
    }
    invariants
}

fn check_bug(
    ck: &mut Checker,
    bug: &Value,
    states: &[&str],
    edges: &[(&str, &str, &str)],
    invariants: &[&str],
) {
    let mut bad = |why: String| {
        ck.err(
            "sc_bug_invalid",
            LOCATION,
            Value::Null,
            format!("상태 차트 버그 경로: {why}"),
        );
    };
    if let Some(inv) = get(bug, "invariant").and_then(Value::as_str)
        && !invariants.contains(&inv)
    {
        bad(format!("invariants에 없는 규칙 {inv}"));
    }
    let (bs, ba) = (items(bug, "states"), items(bug, "actions"));
    if bs.len() != ba.len() + 1 {
        bad(format!(
            "상태 {}개와 action {}개. 상태가 action보다 하나 많아야 함",
            bs.len(),
            ba.len()
        ));
    }
    for s in strs(bug, "states") {
        if !states.contains(&s) {
            bad(format!("없는 상태 {s}"));
        }
    }
    for (i, a) in ba.iter().enumerate() {
        let step = (
            bs.get(i).and_then(Value::as_str),
            bs.get(i + 1).and_then(Value::as_str),
            a.as_str(),
        );
        if let (Some(f), Some(t), Some(a)) = step
            && !edges.contains(&(f, t, a))
        {
            bad(format!("{}번째 단계 {f} → {t} ({a})가 전이에 없음", i + 1));
        }
    }
}
