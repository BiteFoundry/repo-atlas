//! Small helpers that reproduce JavaScript semantics the reference validator relies on:
//! truthiness, `String(v)` in messages, and the key order of `Object.keys`.

use serde_json::{Map, Value};

pub(crate) fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `typeof v === 'string' && v.length > 0`
pub(crate) fn non_empty_str(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// `Number.isInteger(v)`
pub(crate) fn is_integer(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Number(n)) => {
            n.is_i64()
                || n.is_u64()
                || n.as_f64()
                    .is_some_and(|x| x.is_finite() && x.fract() == 0.0)
        }
        _ => false,
    }
}

fn number(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    let x = n.as_f64().unwrap_or(f64::NAN);
    if x.fract() == 0.0 && x.abs() < 1e21 {
        format!("{x:.0}")
    } else {
        x.to_string()
    }
}

/// `String(v)`, where a missing field is `undefined`.
pub(crate) fn string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => number(n),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| join_item(Some(x)))
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// How `Array.prototype.join` turns one item into text: null and undefined become empty.
pub(crate) fn join_item(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        _ => string(v),
    }
}

/// `v || '?'` in a message.
pub(crate) fn or_question(v: Option<&Value>) -> String {
    if truthy(v) { string(v) } else { "?".into() }
}

/// `v ?? null` as the issue's `id`.
pub(crate) fn id_of(v: Option<&Value>) -> Value {
    v.cloned().unwrap_or(Value::Null)
}

/// A key for JS `Set`/`Map` membership (SameValueZero). Objects and arrays never equal
/// anything, because the data never shares one object between two places.
pub(crate) fn set_key(v: Option<&Value>) -> Option<String> {
    match v {
        None => Some("u".into()),
        Some(Value::Null) => Some("n".into()),
        Some(Value::Bool(b)) => Some(format!("b{b}")),
        Some(Value::Number(n)) => Some(format!("#{}", number(n))),
        Some(Value::String(s)) => Some(format!("s{s}")),
        Some(_) => None,
    }
}

pub(crate) fn array(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// The keys of an object in `Object.keys` order: array-index keys first in ascending order,
/// then the rest in insertion order.
pub(crate) fn object_keys(m: &Map<String, Value>) -> Vec<&str> {
    let index = |k: &str| -> Option<u32> {
        if k == "0" {
            return Some(0);
        }
        if k.starts_with('0') || k.is_empty() || !k.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        k.parse::<u64>()
            .ok()
            .filter(|&n| n < u64::from(u32::MAX))
            .map(|n| n as u32)
    };
    let mut idx: Vec<(u32, &str)> = m
        .keys()
        .filter_map(|k| index(k).map(|n| (n, k.as_str())))
        .collect();
    idx.sort_unstable_by_key(|&(n, _)| n);
    idx.into_iter()
        .map(|(_, k)| k)
        .chain(m.keys().map(String::as_str).filter(|k| index(k).is_none()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strings_like_js() {
        assert_eq!(string(None), "undefined");
        assert_eq!(string(Some(&json!(1.5))), "1.5");
        assert_eq!(string(Some(&json!(3.0))), "3");
        assert_eq!(string(Some(&json!(["a", null, 2]))), "a,,2");
        assert_eq!(string(Some(&json!({}))), "[object Object]");
    }

    #[test]
    fn keys_like_js() {
        let v = json!({"zz": 1, "7": 1, "a": 1, "01": 1, "2": 1});
        assert_eq!(
            object_keys(v.as_object().unwrap()),
            ["2", "7", "zz", "a", "01"]
        );
    }
}
