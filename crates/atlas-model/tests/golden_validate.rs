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
        let want = |k: &str| -> Vec<&str> {
            c["expect"][k]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect()
        };
        assert_eq!(codes(&r.errors), want("errors"), "errors of {name}");
        assert_eq!(codes(&r.warnings), want("warnings"), "warnings of {name}");
    }
}

#[test]
fn every_code_has_a_case() {
    let file = common::read_json("validate/cases.json");
    let mut seen: Vec<String> = Vec::new();
    for c in file["cases"].as_array().unwrap() {
        for k in ["errors", "warnings"] {
            seen.extend(
                c["expect"][k]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string()),
            );
        }
    }
    let src = include_str!("../src/validate.rs");
    let re = regex::Regex::new(r#"\.(?:err|warn)\(\s*"([a-z_]+)""#).unwrap();
    let mut missing: Vec<&str> = re
        .captures_iter(src)
        .map(|m| m.get(1).unwrap().as_str())
        .filter(|c| !seen.iter().any(|s| s == c))
        .collect();
    missing.sort_unstable();
    missing.dedup();
    assert!(missing.is_empty(), "codes without a case: {missing:?}");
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
