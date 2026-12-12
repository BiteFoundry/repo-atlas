use super::*;
use pretty_assertions::assert_eq;

const TUPLE_FN_PTR_CONTROLS_SRC: &str = r#"fn f1(x: usize) -> usize {
    x + 1
}

fn f2(x: usize) -> usize {
    x + 2
}

fn f3(x: usize) -> usize {
    x + 3
}

fn f4(x: usize) -> usize {
    x + 4
}

fn forward_via_tuple_if(cond: bool, cb: fn(usize) -> usize) -> usize {
    let (_tag, g): (usize, fn(usize) -> usize) = if cond { (1, cb) } else { (2, cb) };
    g(1)
}

pub fn tuple_if_destructure(cond: bool) -> usize {
    let (_tag, f): (usize, fn(usize) -> usize) = if cond { (1, f1) } else { (2, f2) };
    f(1)
}

pub fn tuple_match_destructure(cond: bool) -> usize {
    let (_tag, f): (usize, fn(usize) -> usize) = match cond {
        true => (1, f1),
        false => (2, f2),
    };
    f(1)
}

pub fn tuple_local_then_destructure() -> usize {
    let p: (usize, fn(usize) -> usize) = (1, f1);
    let (_tag, f) = p;
    f(1)
}

pub fn tuple_if_field_call(cond: bool) -> usize {
    let p: (usize, fn(usize) -> usize) = if cond { (1, f1) } else { (2, f2) };
    (p.1)(1)
}

pub fn tuple_if_param_forward(cond: bool) -> usize {
    forward_via_tuple_if(cond, f1)
}

pub fn tuple_if_slot_precision(cond: bool) -> usize {
    let (f, _g): (fn(usize) -> usize, fn(usize) -> usize) =
        if cond { (f1, f3) } else { (f2, f4) };
    f(1)
}

pub fn neg_tuple_if_unused(cond: bool) -> usize {
    let (tag, _f): (usize, fn(usize) -> usize) = if cond { (1, f3) } else { (2, f4) };
    tag
}

fn main() {
    let _ = tuple_if_destructure(true);
    let _ = tuple_match_destructure(false);
    let _ = tuple_local_then_destructure();
    let _ = tuple_if_field_call(true);
    let _ = tuple_if_param_forward(true);
    let _ = tuple_if_slot_precision(true);
    let _ = neg_tuple_if_unused(true);
}
"#;

#[test]
fn cli_tuple_branch_fn_pointer_call_edges_positive_and_negative() {
    let Some(ra) = find_rust_analyzer() else {
        panic!("rust-analyzer must be available for callable_refs CLI test");
    };

    let tmp = WorkDir::new("tuple-fnptr");
    let ws = tmp.child("ws");
    let target = tmp.child("target");
    write_project(&ws, TUPLE_FN_PTR_CONTROLS_SRC);

    let out_json = tmp.child("tuple-fnptr.json");
    let out = run_atlas(
        &[
            "build",
            ws.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            out_json.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        out.status.success(),
        "build tuple-fnptr failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );

    let v: Value = serde_json::from_str(&std::fs::read_to_string(&out_json).unwrap()).unwrap();
    let edges = v["base"]["edges"].as_array().unwrap();
    let targets_of = |from: &str| -> Vec<(String, String, Option<String>)> {
        let mut out: Vec<_> = edges
            .iter()
            .filter(|e| e["from"] == from)
            .map(|e| {
                (
                    e["to"].as_str().unwrap().to_string(),
                    e["kind"].as_str().unwrap().to_string(),
                    e["conf"].as_str().map(str::to_string),
                )
            })
            .collect();
        out.sort();
        out
    };

    let expected_f1_f2 = vec![
        ("callable_case::f1".to_string(), "call".to_string(), None),
        ("callable_case::f2".to_string(), "call".to_string(), None),
    ];
    assert_eq!(
        targets_of("callable_case::tuple_if_destructure"),
        expected_f1_f2
    );
    assert_eq!(
        targets_of("callable_case::tuple_match_destructure"),
        expected_f1_f2
    );
    assert_eq!(
        targets_of("callable_case::tuple_local_then_destructure"),
        vec![("callable_case::f1".to_string(), "call".to_string(), None)]
    );
    assert_eq!(
        targets_of("callable_case::tuple_if_field_call"),
        expected_f1_f2
    );
    assert_eq!(
        targets_of("callable_case::tuple_if_param_forward"),
        vec![
            ("callable_case::f1".to_string(), "call".to_string(), None),
            (
                "callable_case::forward_via_tuple_if".to_string(),
                "call".to_string(),
                None,
            ),
        ]
    );
    // Slot precision: slot 0 (`f1`, `f2`) called, slot 1 (`f3`, `f4`) unused -> must NOT leak.
    assert_eq!(
        targets_of("callable_case::tuple_if_slot_precision"),
        expected_f1_f2
    );
    // Negative control: destructured from `if` tuple without calling -> 0 edges.
    assert_eq!(targets_of("callable_case::neg_tuple_if_unused"), vec![]);
}

const LOCAL_TABLE_SRC: &str = r#"use std::{collections::{BTreeMap, HashMap}, hint::black_box};

type F = fn();
fn first() {}
fn second() {}
fn dormant() {}

macro_rules! commands {
    ($($name:literal => $f:expr),*) => { [$(($name, $f as F)),*] };
}

fn map_macro() {
    let m: BTreeMap<_, _> = commands!("a" => first, "b" => second).into_iter().collect();
    if let Some(f) = m.get(black_box("a")) { f(); }
}
fn map_no_macro() {
    let entries: [(&str, F); 2] = [("a", first), ("b", second)];
    let m: BTreeMap<_, _> = entries.into_iter().collect();
    m.get("a").unwrap()();
}
fn map_no_collect() {
    let m = BTreeMap::from([("a", first as F), ("b", second as F)]);
    m["a"]();
}
fn vec_collect() {
    let v: Vec<F> = [first as F, second as F].into_iter().collect();
    for f in v { f(); }
}
fn array_get() {
    let t: [F; 2] = [first, second];
    t.get(0).unwrap()();
}
fn vec_get() {
    let t = Vec::from([first as F, second]);
    t.get(0).unwrap()();
}
fn vec_repeat() {
    let t = vec![first as F; 2];
    t[0]();
}
fn array_repeat() {
    let t = [first as F; 2];
    t.get(0).unwrap()();
}
fn vec_literal() {
    let v = vec![first as F, second as F];
    v[0]();
}
fn vec_push() {
    let mut v: Vec<F> = Vec::new();
    v.push(first);
    v.push(second);
    v[0]();
}
fn hash_map() {
    let mut m = HashMap::<&str, F>::new();
    m.insert("a", first);
    m.insert("b", second);
    if let Some(f) = m.get("a") { f(); }
}
fn store_map() {
    let _ = black_box(commands!("a" => dormant).into_iter().collect::<BTreeMap<_, _>>());
}
fn store_scalar() { let _ = black_box(dormant as F); }
fn store_collection() { let _ = black_box([dormant as F]); }
fn lookup_only() {
    let m = BTreeMap::from([("a", dormant as F)]);
    black_box(m.get("a"));
    let n = BTreeMap::from([("a", first as F)]);
    n["a"]();
}
fn scalar_with_unrelated_store() {
    let _ = black_box([dormant as F]);
    let f = black_box(first as F);
    f();
}
fn replaced_vec() {
    let mut v = vec![dormant as F];
    black_box(&v);
    v = vec![first as F];
    v[0]();
}
fn array_into_iter() { for f in [first as F, second as F].into_iter() { f(); } }
fn local_cast() { let f = first as F; f(); }
fn tuple_choice() {
    let t = if black_box(true) { ("a", first as F) } else { ("b", second as F) };
    (t.1)();
}
fn some_iflet() { if let Some(f) = Some(first as F) { f(); } }
fn direct_and_table() {
    if black_box(true) { first(); }
    let m = BTreeMap::from([("a", first as F), ("b", second as F)]);
    m["a"]();
}

fn spawned_and_table() {
    std::thread::spawn(first).join().unwrap();
    let m = BTreeMap::from([("a", first as F), ("b", second as F)]);
    m["a"]();
}

fn main() {
    map_macro(); map_no_macro(); map_no_collect(); vec_collect(); vec_literal(); vec_push();
    array_get(); vec_get(); vec_repeat(); array_repeat();
    hash_map(); store_map(); store_scalar(); store_collection(); lookup_only();
    scalar_with_unrelated_store(); replaced_vec(); array_into_iter(); local_cast();
    tuple_choice(); some_iflet(); direct_and_table(); spawned_and_table();
}
"#;

#[test]
fn local_function_pointer_tables_require_a_call_of_a_loaded_value() {
    let atlas = build_callable_fixture("local-fnptr-tables", LOCAL_TABLE_SRC);
    let edges = atlas["base"]["edges"].as_array().unwrap();
    let mut mismatches = Vec::new();
    for (caller, want) in [
        ("map_macro", &["first", "second"][..]),
        ("map_no_macro", &["first", "second"]),
        ("map_no_collect", &["first", "second"]),
        ("vec_collect", &["first", "second"]),
        ("vec_literal", &["first", "second"]),
        ("array_get", &["first", "second"]),
        ("vec_get", &["first", "second"]),
        ("vec_repeat", &["first"]),
        ("array_repeat", &["first"]),
        ("vec_push", &["first", "second"]),
        ("hash_map", &["first", "second"]),
        ("store_map", &[]),
        ("store_scalar", &[]),
        ("store_collection", &[]),
        ("lookup_only", &["first"]),
        ("scalar_with_unrelated_store", &["first"]),
        ("replaced_vec", &["first"]),
        ("array_into_iter", &["first", "second"]),
        ("local_cast", &["first"]),
        ("tuple_choice", &["first", "second"]),
        ("some_iflet", &["first"]),
        ("direct_and_table", &["first", "second"]),
    ] {
        let caller_id = format!("callable_case::{caller}");
        let mut actual: Vec<_> = edges
            .iter()
            .filter(|edge| edge["from"] == caller_id)
            .filter_map(|edge| {
                let name = edge["to"].as_str()?.strip_prefix("callable_case::")?;
                matches!(name, "first" | "second" | "dormant").then(|| {
                    assert_eq!(edge["kind"], "call");
                    assert!(edge.get("conf").is_none());
                    name
                })
            })
            .collect();
        actual.sort_unstable();
        if actual != want {
            mismatches.push((caller, actual, want));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
    assert_eq!(
        edges_of(
            &atlas,
            "callable_case::direct_and_table",
            "callable_case::first"
        ),
        vec![("call".to_string(), Some("[black_box(true)]".to_string()))],
    );
    assert_eq!(
        edges_of(
            &atlas,
            "callable_case::spawned_and_table",
            "callable_case::first"
        ),
        vec![("spawn".to_string(), None)],
    );
    assert_eq!(
        edges_of(
            &atlas,
            "callable_case::spawned_and_table",
            "callable_case::second"
        ),
        vec![("call".to_string(), None)],
    );
}
