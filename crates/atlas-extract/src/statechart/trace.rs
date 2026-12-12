use super::{Problem, Spec, problem};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Trace {
    /// action → (function refs, note)
    pub(super) actions: HashMap<String, (Vec<String>, Option<String>)>,
    pub(super) variables: HashMap<String, Vec<String>>,
    pub(super) invariants: HashMap<String, Vec<String>>,
}

fn string_list(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_str().map(str::to_string))
        .collect()
}

fn action(y: &Value) -> Option<(Vec<String>, Option<String>)> {
    match y {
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
    }
}

fn bad(problems: &mut Vec<Problem>, why: String) {
    problems.push(problem("trace_json", format!("trace.json: {why}")));
}

fn read_entry(
    trace: &mut Trace,
    spec: &Spec,
    problems: &mut Vec<Problem>,
    k: &str,
    name: &String,
    y: &Value,
) {
    match k {
        "actions" => {
            let entry = action(y);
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
                return;
            };
            if k == "variables" {
                if !spec.variables.contains(name) {
                    problems.push(problem(
                        "trace_variable_unknown",
                        format!("trace.json variables.{name}가 SPEC.tla의 VARIABLES에 없음"),
                    ));
                }
                trace.variables.insert(name.clone(), list);
            } else {
                if !spec.invariants.contains(name) {
                    problems.push(problem(
                        "trace_invariant_unknown",
                        format!("trace.json invariants.{name}가 SPEC.tla의 INVARIANT에 없음"),
                    ));
                }
                trace.invariants.insert(name.clone(), list);
            }
        }
        _ => unreachable!("keys checked above"),
    }
}

pub(super) fn parse_trace(text: &str, spec: &Spec, problems: &mut Vec<Problem>) -> Trace {
    let mut trace = Trace::default();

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
            read_entry(&mut trace, spec, problems, k, name, y);
        }
    }
    trace
}
