use super::{Checker, get, items};
use crate::schema::Statechart;
use serde_json::Value;

const LOCATION: &str = "statechart";

fn id(s: &str) -> Value {
    Value::String(s.into())
}

/// The state chart (docs/DATA-SCHEMA.md 11장) as its checks read it, from raw JSON or typed
/// records: each string field, `None` where raw data holds another type (the field walk's to
/// report), and the strings of each list.
pub(super) struct Chart<'a> {
    /// (`init` is true, `id`) of each state
    states: Vec<(bool, Option<&'a str>)>,
    actions: Vec<Action<'a>>,
    /// (`from`, `to`, `action`) of each transition
    transitions: Vec<[Option<&'a str>; 3]>,
    invariants: Vec<Invariant<'a>>,
    /// `bug` when it is an object
    bug: Option<Bug<'a>>,
}

struct Action<'a> {
    name: Option<&'a str>,
    functions: Vec<&'a str>,
    /// `functions` is an empty list
    unmapped: bool,
}

struct Invariant<'a> {
    name: Option<&'a str>,
    functions: Vec<&'a str>,
    tests: Vec<&'a str>,
}

struct Bug<'a> {
    invariant: Option<&'a str>,
    /// every item of the lists, `None` for one that is not a string
    states: Vec<Option<&'a str>>,
    actions: Vec<Option<&'a str>>,
}

fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    get(v, k).and_then(Value::as_str)
}

/// The string values of array field `k` (other items are the field walk's to report).
fn strs<'a>(v: &'a Value, k: &str) -> Vec<&'a str> {
    items(v, k).iter().filter_map(Value::as_str).collect()
}

fn all(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

impl<'a> Chart<'a> {
    pub(super) fn of_value(sc: &'a Value) -> Self {
        let any = |v: &'a Value, k: &str| items(v, k).iter().map(Value::as_str).collect();
        Chart {
            states: (items(sc, "states").iter())
                .map(|s| (get(s, "init") == Some(&Value::Bool(true)), text(s, "id")))
                .collect(),
            actions: (items(sc, "actions").iter())
                .map(|a| Action {
                    name: text(a, "name"),
                    functions: strs(a, "functions"),
                    unmapped: get(a, "functions")
                        .is_some_and(|f| f.as_array().is_some_and(Vec::is_empty)),
                })
                .collect(),
            transitions: (items(sc, "transitions").iter())
                .map(|t| [text(t, "from"), text(t, "to"), text(t, "action")])
                .collect(),
            invariants: (items(sc, "invariants").iter())
                .map(|i| Invariant {
                    name: text(i, "name"),
                    functions: strs(i, "functions"),
                    tests: strs(i, "tests"),
                })
                .collect(),
            bug: get(sc, "bug").filter(|b| b.is_object()).map(|b| Bug {
                invariant: text(b, "invariant"),
                states: any(b, "states"),
                actions: any(b, "actions"),
            }),
        }
    }

    pub(super) fn of_typed(sc: &'a Statechart) -> Self {
        let some = |v: &'a [String]| v.iter().map(|s| Some(s.as_str())).collect();
        Chart {
            states: (sc.states.iter())
                .map(|s| (s.init == Some(true), Some(s.id.as_str())))
                .collect(),
            actions: (sc.actions.iter())
                .map(|a| Action {
                    name: Some(&a.name),
                    functions: all(&a.functions),
                    unmapped: a.functions.is_empty(),
                })
                .collect(),
            transitions: (sc.transitions.iter())
                .map(|t| [Some(&*t.from), Some(&*t.to), Some(&*t.action)])
                .collect(),
            invariants: (sc.invariants.iter().flatten())
                .map(|i| Invariant {
                    name: Some(&i.name),
                    functions: all(i.functions.as_deref().unwrap_or_default()),
                    tests: all(i.tests.as_deref().unwrap_or_default()),
                })
                .collect(),
            bug: sc.bug.as_ref().map(|b| Bug {
                invariant: b.invariant.as_deref(),
                states: some(&b.states),
                actions: some(&b.actions),
            }),
        }
    }
}

/// The state chart: states, actions and the function, test and state names they point at.
/// `ever` tells whether a function id was in any snapshot; `tests` are the names of the tests.
pub(super) fn check_statechart(
    ck: &mut Checker,
    sc: &Chart<'_>,
    ever: &dyn Fn(&str) -> bool,
    tests: &[&str],
) {
    let states = check_states(ck, &sc.states);
    let actions = check_actions(ck, &sc.actions, ever);
    let edges = check_transitions(ck, &sc.transitions, &states, &actions);
    let invariants = check_invariants(ck, &sc.invariants, ever, tests);
    if let Some(bug) = &sc.bug {
        check_bug(ck, bug, &states, &edges, &invariants);
    }
}

fn check_states<'a>(ck: &mut Checker, list: &[(bool, Option<&'a str>)]) -> Vec<&'a str> {
    let mut states: Vec<&str> = Vec::new();
    for &(_, sid) in list {
        let Some(sid) = sid else {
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
    if !list.iter().any(|&(init, _)| init) {
        ck.warn(
            "sc_init_missing",
            LOCATION,
            Value::Null,
            "상태 차트: 시작 상태(init)가 없음. 화면은 첫 상태에서 시작함".into(),
        );
    }
    states
}

fn check_actions<'a>(
    ck: &mut Checker,
    list: &[Action<'a>],
    ever: &dyn Fn(&str) -> bool,
) -> Vec<&'a str> {
    let mut actions: Vec<&str> = Vec::new();
    for a in list {
        if let Some(n) = a.name {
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
        let shown = a.name.unwrap_or("?");
        for &f in &a.functions {
            if !ever(f) {
                ck.err(
                    "sc_fn_unknown",
                    LOCATION,
                    id(f),
                    format!("상태 차트 action {shown}: 없는 함수 {f}"),
                );
            }
        }
        if a.unmapped {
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
    list: &[[Option<&'a str>; 3]],
    states: &[&str],
    actions: &[&str],
) -> Vec<(&'a str, &'a str, &'a str)> {
    let mut edges: Vec<(&str, &str, &str)> = Vec::new();
    for &[from, to, action] in list {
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
    list: &[Invariant<'a>],
    ever: &dyn Fn(&str) -> bool,
    test_names: &[&str],
) -> Vec<&'a str> {
    let mut invariants: Vec<&str> = Vec::new();
    for inv in list {
        invariants.extend(inv.name);
        let shown = inv.name.unwrap_or("?");
        for &f in &inv.functions {
            if !ever(f) {
                ck.err(
                    "sc_fn_unknown",
                    LOCATION,
                    id(f),
                    format!("상태 차트 규칙 {shown}: 없는 함수 {f}"),
                );
            }
        }
        for t in &inv.tests {
            if !test_names.contains(t) {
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
    bug: &Bug<'_>,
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
    if let Some(inv) = bug.invariant
        && !invariants.contains(&inv)
    {
        bad(format!("invariants에 없는 규칙 {inv}"));
    }
    let (bs, ba) = (&bug.states, &bug.actions);
    if bs.len() != ba.len() + 1 {
        bad(format!(
            "상태 {}개와 action {}개. 상태가 action보다 하나 많아야 함",
            bs.len(),
            ba.len()
        ));
    }
    for s in bs.iter().flatten() {
        if !states.contains(s) {
            bad(format!("없는 상태 {s}"));
        }
    }
    for (i, &a) in ba.iter().enumerate() {
        let step = (
            bs.get(i).copied().flatten(),
            bs.get(i + 1).copied().flatten(),
            a,
        );
        if let (Some(f), Some(t), Some(a)) = step
            && !edges.contains(&(f, t, a))
        {
            bad(format!("{}번째 단계 {f} → {t} ({a})가 전이에 없음", i + 1));
        }
    }
}
