//! Small helpers that reproduce JavaScript semantics the reference validator relies on:
//! truthiness, `String(v)` in messages, the key order of `Object.keys`, `Set` and `===`.

use crate::fx::{FxBuild, FxHashMap};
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

/// `a === b` for two JSON values. Objects and arrays are never equal: the data never shares one
/// object between two places.
pub(crate) fn strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) | (Some(Value::Null), Some(Value::Null)) => true,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        _ => false,
    }
}

/// A JS `Set` of JSON values (SameValueZero). Strings, the common case, are looked up without
/// allocating.
#[derive(Default)]
pub(crate) struct JsSet {
    strings: std::collections::HashSet<String, FxBuild>,
    numbers: std::collections::HashSet<u64, FxBuild>,
    bools: [bool; 2],
    null: bool,
    undefined: bool,
}

impl JsSet {
    fn number_key(n: &serde_json::Number) -> u64 {
        let x = n.as_f64().unwrap_or(f64::NAN);
        if x == 0.0 { 0 } else { x.to_bits() }
    }

    pub(crate) fn has(&self, v: Option<&Value>) -> bool {
        match v {
            None => self.undefined,
            Some(Value::Null) => self.null,
            Some(Value::Bool(b)) => self.bools[usize::from(*b)],
            Some(Value::Number(n)) => self.numbers.contains(&Self::number_key(n)),
            Some(Value::String(s)) => self.strings.contains(s.as_str()),
            Some(_) => false,
        }
    }

    pub(crate) fn add(&mut self, v: Option<&Value>) {
        match v {
            None => self.undefined = true,
            Some(Value::Null) => self.null = true,
            Some(Value::Bool(b)) => self.bools[usize::from(*b)] = true,
            Some(Value::Number(n)) => {
                self.numbers.insert(Self::number_key(n));
            }
            Some(Value::String(s)) => {
                if !self.strings.contains(s.as_str()) {
                    self.strings.insert(s.clone());
                }
            }
            Some(_) => {}
        }
    }
}

/// A key for a JS `Map` of commands. Objects and arrays get no key: each one is a new entry.
pub(crate) fn map_key(v: Option<&Value>) -> Option<String> {
    match v {
        None => Some("u".into()),
        Some(Value::Null) => Some("n".into()),
        Some(Value::Bool(b)) => Some(format!("b{b}")),
        Some(Value::Number(n)) => Some(format!("#{}", JsSet::number_key(n))),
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

/// The entries of an object in `Object.keys` order: array-index keys first in ascending order,
/// then the rest in insertion order. Allocates nothing when no key is an array index (the usual
/// case).
pub(crate) fn object_entries(m: &Map<String, Value>) -> impl Iterator<Item = (&str, &Value)> {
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
    let mut idx: Vec<(u32, &str, &Value)> = m
        .iter()
        .filter_map(|(k, v)| index(k).map(|n| (n, k.as_str(), v)))
        .collect();
    idx.sort_unstable_by_key(|&(n, _, _)| n);
    idx.into_iter().map(|(_, k, v)| (k, v)).chain(
        m.iter()
            .map(|(k, v)| (k.as_str(), v))
            .filter(move |(k, _)| index(k).is_none()),
    )
}

/// Numbers the values `===` tells apart, so lists of ids can be compared as integers (the same
/// classes as [`strict_eq`]). Objects and arrays are never `===` to anything in this data, so each
/// one gets a key of its own and [`StrictKeys::find`] never finds one.
pub(crate) struct StrictKeys<'a> {
    /// Copies, not borrows: ids sit next to their function bodies all over a large document, and
    /// comparing against copies made one after another stays in cache
    strings: FxHashMap<Box<str>, u32>,
    numbers: FxHashMap<u64, u32>,
    /// One value per key, in key order
    values: Vec<Option<&'a Value>>,
    /// Some key holds numbers that `String(v)` writes differently (`0` and `-0.0`, or integers
    /// past 2^53 that are one double)
    mixed_text: bool,
}

static NULL: Value = Value::Null;
static FALSE: Value = Value::Bool(false);
static TRUE: Value = Value::Bool(true);

impl Default for StrictKeys<'_> {
    fn default() -> Self {
        StrictKeys {
            strings: FxHashMap::default(),
            numbers: FxHashMap::default(),
            values: vec![None, Some(&NULL), Some(&FALSE), Some(&TRUE)],
            mixed_text: false,
        }
    }
}

impl<'a> StrictKeys<'a> {
    /// The key of a missing value
    pub(crate) const UNDEFINED: u32 = 0;
    /// The key of `null`
    pub(crate) const NULL: u32 = 1;

    fn fixed(v: Option<&Value>) -> Option<u32> {
        match v {
            None => Some(Self::UNDEFINED),
            Some(Value::Null) => Some(Self::NULL),
            Some(Value::Bool(b)) => Some(2 + u32::from(*b)),
            Some(_) => None,
        }
    }

    fn next(&mut self, v: Option<&'a Value>) -> u32 {
        self.values.push(v);
        u32::try_from(self.values.len() - 1).expect("fewer than 2^32 distinct values")
    }

    /// The key of `v`, making a new one when `v` is not `===` to any value seen before.
    pub(crate) fn key(&mut self, v: Option<&'a Value>) -> u32 {
        if let Some(k) = Self::fixed(v) {
            return k;
        }
        match v {
            Some(Value::String(s)) => match self.strings.get(s.as_str()) {
                Some(&k) => k,
                None => {
                    let k = self.next(v);
                    self.strings.insert(s.as_str().into(), k);
                    k
                }
            },
            Some(Value::Number(n)) => match self.numbers.get(&JsSet::number_key(n)) {
                Some(&k) => {
                    if !self.mixed_text && string(v) != string(self.values[k as usize]) {
                        self.mixed_text = true;
                    }
                    k
                }
                None => {
                    let k = self.next(v);
                    self.numbers.insert(JsSet::number_key(n), k);
                    k
                }
            },
            _ => self.next(v),
        }
    }

    /// The key of a value `===` to `v`, if one was seen.
    pub(crate) fn find(&self, v: Option<&Value>) -> Option<u32> {
        if let Some(k) = Self::fixed(v) {
            return Some(k);
        }
        match v {
            Some(Value::String(s)) => self.strings.get(s.as_str()).copied(),
            Some(Value::Number(n)) => self.numbers.get(&JsSet::number_key(n)).copied(),
            _ => None,
        }
    }

    /// A value for each key, by key.
    pub(crate) fn values(&self) -> &[Option<&'a Value>] {
        &self.values
    }

    /// Whether every value given to [`StrictKeys::key`] has the same `String(v)` as the value
    /// [`StrictKeys::values`] keeps for its key.
    pub(crate) fn one_text_per_key(&self) -> bool {
        !self.mixed_text
    }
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
        let keys: Vec<&str> = object_entries(v.as_object().unwrap())
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, ["2", "7", "zz", "a", "01"]);
        let plain = json!({"b": 1, "a": 2});
        let keys: Vec<&str> = object_entries(plain.as_object().unwrap())
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, ["b", "a"]);
    }

    /// Two values get the same key exactly when `strict_eq` holds.
    #[test]
    fn keys_follow_strict_eq() {
        let vals = json!([null, true, false, 0, -0.0, 0.0, 1, 1.0, 2.5, "", "a", "1", "a", [], {}, [1], {"a": 1}]);
        let mut all: Vec<Option<&Value>> = vec![None];
        all.extend(vals.as_array().unwrap().iter().map(Some));
        let mut keys = StrictKeys::default();
        let k: Vec<u32> = all.iter().map(|v| keys.key(*v)).collect();
        for (i, a) in all.iter().enumerate() {
            assert_eq!(
                keys.find(*a).is_some(),
                !matches!(a, Some(Value::Array(_) | Value::Object(_)))
            );
            for (j, b) in all.iter().enumerate() {
                if i != j {
                    assert_eq!(k[i] == k[j], strict_eq(*a, *b), "{a:?} {b:?}");
                }
            }
        }
    }
}
