//! fixtures/validate/cases.json: every issue code, in the order the validator reports them.
mod common;

use atlas_model::{Atlas, validate};
use pretty_assertions::assert_eq;
use serde_json::Value;

fn codes(list: &[atlas_model::Issue]) -> Vec<&str> {
    list.iter().map(|i| i.code).collect()
}

#[test]
fn validate_cases() {
    let file = common::read_json("validate/cases.json");
    let cases = file["cases"].as_array().expect("cases");
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let r = validate(&c["data"]);
        // `infos` is written only where there are some
        let want = |k: &str| -> Vec<&str> {
            c["expect"][k]
                .as_array()
                .map(|a| a.iter().map(|v| v.as_str().unwrap()).collect())
                .unwrap_or_default()
        };
        assert_eq!(codes(&r.errors), want("errors"), "errors of {name}");
        assert_eq!(codes(&r.warnings), want("warnings"), "warnings of {name}");
        assert_eq!(codes(&r.infos), want("infos"), "infos of {name}");
    }
}

#[test]
fn every_code_has_a_case() {
    let file = common::read_json("validate/cases.json");
    let mut seen: Vec<String> = Vec::new();
    for c in file["cases"].as_array().unwrap() {
        for k in ["errors", "warnings", "infos"] {
            seen.extend(
                c["expect"][k]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|v| v.as_str().unwrap().to_string()),
            );
        }
    }
    let src = include_str!("../src/validate.rs");
    let re = regex::Regex::new(r#"\.(?:err|warn|info)\(\s*"([a-z_]+)""#).unwrap();
    let mut missing: Vec<&str> = re
        .captures_iter(src)
        .map(|m| m.get(1).unwrap().as_str())
        .filter(|c| !seen.iter().any(|s| s == c))
        .collect();
    missing.sort_unstable();
    missing.dedup();
    assert!(missing.is_empty(), "codes without a case: {missing:?}");
}

/// Number ids: `===` holds between `0` and `-0.0` and between integers past 2^53 that are one
/// double, but the reachability check goes by `String(id)`, and there they stay apart. The
/// message is what the validator printed before 8단계 sped it up.
#[test]
fn number_ids_reach_by_text() {
    let f = |id: &str, name: &str| {
        format!(
            r#"{{"id":{id},"crate":"c","name":"{name}","file":"f.rs","line":1,"code":"","hash":"x"}}"#
        )
    };
    let text = format!(
        r#"{{"schema":"repo-atlas/1","repo":{{"name":"n"}},"crates":[{{"id":"c","name":"c"}}],
        "base":{{"commit":{{"sha":"s0"}},"functions":[{},{},{},{}],
        "edges":[{{"from":-0.0,"to":"a","kind":"call"}},{{"from":9007199254740992,"to":"b","kind":"call"}}],
        "commands":[{{"id":"k","group":"g","verb":"v","label":"l","root":-0.0}}]}}}}"#,
        f("0", "z"),
        f(r#""a""#, "a"),
        f(r#""b""#, "b"),
        f("9007199254740993", "m"),
    );
    let d: serde_json::Value = serde_json::from_str(&text).unwrap();
    let r = validate(&d);
    let unreachable: Vec<&str> = r
        .warnings
        .iter()
        .filter(|w| w.code == "fn_unreachable")
        .map(|w| w.message.as_str())
        .collect();
    assert_eq!(
        unreachable,
        ["어느 커맨드에서도 닿지 않는 함수 3개 (0, b, 9007199254740993)"]
    );
}

#[test]
fn example_data_passes() {
    let d = common::read_json("strata/atlas-data.json");
    let r = validate(&d);
    assert!(
        r.errors.is_empty() && r.warnings.is_empty(),
        "{:?} {:?}",
        r.errors,
        r.warnings
    );
    assert_eq!(
        serde_json::to_value(&r.stats).unwrap(),
        serde_json::json!({"functions": 58, "edges": 71, "commands": 12, "commits": 5, "tests": 20, "couplings": 1})
    );
}

/// The typed schema and the validator's field table agree: every case without errors reads into
/// `Atlas`, and every field_unknown case is refused.
#[test]
fn typed_schema_matches_field_table() {
    let file = common::read_json("validate/cases.json");
    for c in file["cases"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let errors = c["expect"]["errors"].as_array().unwrap();
        let typed = Atlas::from_value(c["data"].clone());
        if errors.is_empty() {
            assert!(typed.is_ok(), "{name}: {:?}", typed.err());
        }
        if errors.iter().any(|e| e == "field_unknown") {
            assert!(typed.is_err(), "{name} should not read");
        }
    }
}

/// Validation passing means the typed read succeeds. Every field of the first two records of each
/// list is replaced by values of other types, or removed; whenever the result still validates,
/// `Atlas::from_value` must accept it.
/// Changes every field of `base` as above and checks each variant that validates; gives (tried,
/// validated).
fn always_reads(base: &Value) -> (usize, usize) {
    fn paths(v: &Value, at: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    at.push(k.clone());
                    out.push(at.clone());
                    paths(x, at, out);
                    at.pop();
                }
            }
            Value::Array(a) => {
                for (i, x) in a.iter().enumerate().take(2) {
                    at.push(i.to_string());
                    out.push(at.clone());
                    paths(x, at, out);
                    at.pop();
                }
            }
            _ => {}
        }
    }
    fn target<'a>(v: &'a mut Value, path: &[String]) -> &'a mut Value {
        path.iter().fold(v, |v, k| match v {
            Value::Array(a) => &mut a[k.parse::<usize>().unwrap()],
            other => &mut other[k.as_str()],
        })
    }
    let mut all = Vec::new();
    paths(base, &mut Vec::new(), &mut all);
    let replacements = [
        Value::from("x"),
        Value::from(""),
        Value::from(7),
        Value::from(-1),
        Value::from(1.5),
        Value::from(true),
        Value::Null,
        serde_json::json!([]),
        serde_json::json!({}),
        serde_json::json!(["x"]),
    ];
    let (mut tried, mut passed) = (0, 0);
    for path in &all {
        let (parent, last) = path.split_at(path.len() - 1);
        let mut variants: Vec<Value> = Vec::new();
        for r in &replacements {
            let mut v = base.clone();
            *target(&mut v, path) = r.clone();
            variants.push(v);
        }
        let mut v = base.clone();
        match target(&mut v, parent) {
            Value::Object(m) => {
                m.shift_remove(&last[0]);
            }
            Value::Array(a) => {
                a.remove(last[0].parse::<usize>().unwrap());
            }
            _ => {}
        }
        variants.push(v);
        for v in variants {
            tried += 1;
            if validate(&v).ok() {
                passed += 1;
                assert!(
                    Atlas::from_value(v.clone()).is_ok(),
                    "validates but does not read after changing {path:?}: {:?}",
                    Atlas::from_value(v).err()
                );
            }
        }
    }
    (tried, passed)
}

#[test]
fn validated_data_always_reads() {
    let mut base = common::read_json("validate/cases.json")["cases"][0]["data"].clone();
    base["commits"][0]["pr"] = 7.into();
    let (tried, passed) = always_reads(&base);
    assert!(
        tried > 500 && passed > 100,
        "tried {tried}, validated {passed}"
    );
    eprintln!("tried {tried}, validated {passed}");
}

/// The same for data with a state chart (the case "statechart ok").
#[test]
fn validated_statechart_always_reads() {
    let file = common::read_json("validate/cases.json");
    let case = file["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "statechart ok")
        .expect("statechart ok case");
    let mut base = case["data"].clone();
    base["commits"][0]["pr"] = 7.into();
    let (tried, passed) = always_reads(&base);
    assert!(
        tried > 1000 && passed > 150,
        "tried {tried}, validated {passed}"
    );
    eprintln!("statechart: tried {tried}, validated {passed}");
}

#[test]
fn malformed_input_does_not_panic() {
    for text in [
        "null",
        "[]",
        "5",
        "\"x\"",
        "{}",
        r#"{"base": 1}"#,
        r#"{"base": {"commit": {"sha": "a"}, "functions": [1, null, []], "edges": [null], "commands": [3]}, "commits": [1, {"delta": 2}], "tests": [null], "ui": {"start": 3}}"#,
    ] {
        let v: Value = serde_json::from_str(text).unwrap();
        let _ = validate(&v);
    }
}
