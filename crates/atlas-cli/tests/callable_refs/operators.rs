use super::*;
use pretty_assertions::assert_eq;

const OPERATOR_CONTROLS_SRC: &str = r#"use std::ops::{Add, AddAssign, Deref, DerefMut, Neg, Not};

#[derive(Clone, Copy)]
pub struct Num(pub i32);

impl Not for Num {
    type Output = Self;
    fn not(self) -> Self {
        Num(!self.0)
    }
}

impl Neg for Num {
    type Output = Self;
    fn neg(self) -> Self {
        Num(-self.0)
    }
}

impl Add for Num {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Num(self.0 + rhs.0)
    }
}

impl PartialEq for Num {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl AddAssign for Num {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

#[derive(PartialEq)]
pub struct DerivedPlain {
    pub x: i32,
}

pub struct BoxedVal {
    pub val: i32,
}

impl Deref for BoxedVal {
    type Target = i32;
    fn deref(&self) -> &Self::Target {
        &self.val
    }
}

impl DerefMut for BoxedVal {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.val
    }
}

pub fn op_not(x: Num) -> Num {
    !x
}

pub fn op_neg(x: Num) -> Num {
    -x
}

pub fn op_add(a: Num, b: Num) -> Num {
    a + b
}

pub fn op_eq_manual(a: Num, b: Num) -> bool {
    a == b
}

pub fn op_add_assign(mut a: Num, b: Num) -> Num {
    a += b;
    a
}

pub fn op_deref(b: &BoxedVal) -> i32 {
    **b
}

pub fn op_deref_mut(b: &mut BoxedVal) {
    **b = 42;
}

pub fn neg_primitives() -> (bool, i32) {
    (!true, 1 + 2)
}

pub fn neg_derived_eq(a: DerivedPlain, b: DerivedPlain) -> bool {
    a == b
}

pub fn neg_dormant_closure_not(x: Num) {
    let _c = || !x;
}

fn main() {
    let _ = op_not(Num(1));
    let _ = op_neg(Num(2));
    let _ = op_add(Num(1), Num(2));
    let _ = op_eq_manual(Num(1), Num(1));
    let _ = op_add_assign(Num(1), Num(2));
    let mut bv = BoxedVal { val: 5 };
    let _ = op_deref(&bv);
    op_deref_mut(&mut bv);
    let _ = neg_primitives();
    let _ = neg_derived_eq(DerivedPlain { x: 1 }, DerivedPlain { x: 1 });
    neg_dormant_closure_not(Num(3));
}
"#;

#[test]
fn cli_operator_trait_impl_call_edges_positive_and_negative() {
    let Some(ra) = find_rust_analyzer() else {
        panic!("rust-analyzer must be available for callable_refs CLI test");
    };

    let tmp = WorkDir::new("ops");
    let ws = tmp.child("ws");
    let target = tmp.child("target");
    write_project(&ws, OPERATOR_CONTROLS_SRC);

    let out_json = tmp.child("ops.json");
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
        "build ops failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );

    let v: Value = serde_json::from_str(&std::fs::read_to_string(&out_json).unwrap()).unwrap();
    let edges = v["base"]["edges"].as_array().unwrap();
    let edge_meta = |from: &str, to: &str| -> Vec<(String, Option<String>)> {
        edges
            .iter()
            .filter(|e| e["from"] == from && e["to"] == to)
            .map(|e| {
                (
                    e["kind"].as_str().unwrap().to_string(),
                    e["conf"].as_str().map(str::to_string),
                )
            })
            .collect()
    };

    // Positive controls: direct `call` edge with no `inferred` confidence.
    for (from, to) in [
        ("callable_case::op_not", "callable_case::<Num as Not>::not"),
        ("callable_case::op_neg", "callable_case::<Num as Neg>::neg"),
        (
            "callable_case::op_add",
            "callable_case::<Num as Add<Self>>::add",
        ),
        (
            "callable_case::op_eq_manual",
            "callable_case::<Num as PartialEq<Self>>::eq",
        ),
        (
            "callable_case::op_add_assign",
            "callable_case::<Num as AddAssign<Self>>::add_assign",
        ),
        (
            "callable_case::op_deref",
            "callable_case::<BoxedVal as Deref>::deref",
        ),
        (
            "callable_case::op_deref_mut",
            "callable_case::<BoxedVal as DerefMut>::deref_mut",
        ),
    ] {
        assert_eq!(
            edge_meta(from, to),
            vec![("call".to_string(), None)],
            "expected direct call edge {from} -> {to}"
        );
    }

    // Primitives and derived PartialEq produce no edges.
    for neg_from in [
        "callable_case::neg_primitives",
        "callable_case::neg_derived_eq",
    ] {
        let outgoing: Vec<&Value> = edges.iter().filter(|e| e["from"] == neg_from).collect();
        assert!(
            outgoing.is_empty(),
            "expected no outgoing edges from {neg_from}, got {outgoing:?}"
        );
    }
    assert_eq!(
        edges
            .iter()
            .filter(|e| e["from"] == "callable_case::neg_dormant_closure_not")
            .count(),
        1
    );
    assert_inferred_mir_call(&v, "neg_dormant_closure_not", "<Num as Not>::not");
}

const STD_GENERIC_SRC: &str = r#"use std::collections::{BTreeMap, HashMap};
use std::ops::{Bound, RangeBounds};

pub struct Value;
impl Clone for Value { fn clone(&self) -> Self { Self } }
#[derive(Clone)]
pub struct VecClone(Vec<(u8, Value)>);
pub fn vec_clone(value: &VecClone) -> VecClone { value.clone() }
impl Default for Value { fn default() -> Self { Self } }
#[derive(Default)]
pub struct Derived(Value);

pub struct Wrapper<T>(Option<T>);
impl<T> Default for Wrapper<T> { fn default() -> Self { Self(None) } }
pub fn wrapper(v: Option<Wrapper<u16>>) -> Wrapper<u16> { v.unwrap_or_default() }

pub fn option(v: Option<Value>) -> Value { v.unwrap_or_default() }
pub fn result(v: Result<Value, ()>) -> Value { v.unwrap_or_default() }
pub fn hash(map: &mut HashMap<u32, Value>) { map.entry(0).or_default(); }
pub fn btree(map: &mut BTreeMap<u32, Value>) { map.entry(0).or_default(); }
pub fn take(v: &mut Value) -> Value { std::mem::take(v) }
pub fn neg_vec(v: Option<Vec<Value>>) -> Vec<Value> { v.unwrap_or_default() }
pub fn neg_or(v: Option<Value>) -> Value { v.unwrap_or(Value) }
pub fn neg_option_take(v: &mut Option<Value>) -> Option<Value> { v.take() }
pub fn neg_replace(v: &mut Value) -> Value { std::mem::replace(v, Value) }
pub fn through_derived(v: Option<Derived>) -> Derived { v.unwrap_or_default() }
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Node {
    #[serde(default = "flag", skip_serializing_if = "skip_flag")]
    enabled: bool,
    next: Option<Box<Node>>,
}
fn flag() -> bool { true }
fn skip_flag(flag: &bool) -> bool { !flag }
pub fn json_read(raw: &str) -> serde_json::Result<Node> { serde_json::from_str(raw) }
pub fn json_write(node: &Node) -> serde_json::Result<String> { serde_json::to_string(node) }
pub fn json_write_tuple(node: &Node) -> serde_json::Result<String> { serde_json::to_string(&(node, true)) }
pub fn toml_read(raw: &str) -> Result<Node, toml::de::Error> { toml::from_str(raw) }

pub fn existing(v: Option<Value>) -> Value { let _ = Value::default(); v.unwrap_or_default() }

pub struct Span;
impl RangeBounds<usize> for Span {
    fn start_bound(&self) -> Bound<&usize> { Bound::Unbounded }
    fn end_bound(&self) -> Bound<&usize> { Bound::Unbounded }
}
impl RangeBounds<u8> for Span {
    fn start_bound(&self) -> Bound<&u8> { Bound::Unbounded }
    fn end_bound(&self) -> Bound<&u8> { Bound::Unbounded }
}
pub struct UnusedSpan;
impl RangeBounds<usize> for UnusedSpan {
    fn start_bound(&self) -> Bound<&usize> { Bound::Unbounded }
    fn end_bound(&self) -> Bound<&usize> { Bound::Unbounded }
}
pub fn std_bounds<R: RangeBounds<usize>>(v: R) { let _ = (v.start_bound(), v.end_bound()); }
pub fn dormant<R: RangeBounds<usize>>(v: R) { let _ = v.start_bound(); }
pub fn uncompiled() { dormant(UnusedSpan); }
pub trait LocalBounds { fn start(&self); }
impl LocalBounds for Span { fn start(&self) {} }
impl LocalBounds for UnusedSpan { fn start(&self) {} }
pub fn local_bounds<R: LocalBounds>(v: R) { v.start(); }

pub fn with_closure() { Some(Span).map(|v| std_bounds(v)); }
fn main() { with_closure(); local_bounds(Span); let _ = option(Some(Value)); }
"#;

#[test]
fn cli_std_generic_edges_follow_only_compiled_concrete_implementations() {
    let ra = find_rust_analyzer().expect("rust-analyzer needed for the standard generic MIR test");
    let tmp = WorkDir::new("std-generic");
    let ws = tmp.child("ws");
    write_project(&ws, STD_GENERIC_SRC);
    use std::io::Write as _;
    std::fs::OpenOptions::new().append(true).open(ws.join("Cargo.toml")).unwrap()
        .write_all(b"[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nserde_json = \"1\"\ntoml = \"1\"\n").unwrap();
    let out_json = tmp.child("generic.json");
    let out = run_atlas(
        &[
            "build",
            ws.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            out_json.to_str().unwrap(),
        ],
        &tmp.child("target"),
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let atlas: Value = serde_json::from_slice(&std::fs::read(out_json).unwrap()).unwrap();
    let edges = atlas["base"]["edges"].as_array().unwrap();
    let from_to = |from: &str, to: &str| {
        let from = format!("callable_case::{from}");
        let to = format!("callable_case::{to}");
        edges
            .iter()
            .filter(move |e| e["from"] == from && e["to"] == to)
    };
    let default = "<Value as Default>::default";
    for (from, api) in [
        ("option", "unwrap_or_default"),
        ("result", "unwrap_or_default"),
        ("hash", "or_default"),
        ("btree", "or_default"),
        ("take", "take"),
        ("through_derived", "unwrap_or_default"),
    ] {
        let got: Vec<_> = from_to(from, default).collect();
        assert_eq!(got.len(), 1, "{from} -> {default}");
        assert_eq!(got[0]["kind"], "call");
        assert_eq!(got[0]["conf"], "inferred");
        let payload = if from == "through_derived" {
            "Derived"
        } else {
            "Value"
        };
        assert_eq!(got[0]["via"], format!("{api}(Default) {payload}"));
    }
    for from in ["neg_vec", "neg_or", "neg_option_take", "neg_replace"] {
        assert_eq!(from_to(from, default).count(), 0, "{from}");
    }
    for (from, to, trait_) in [
        ("json_read", "flag", "Deserialize"),
        ("toml_read", "flag", "Deserialize"),
        ("json_write", "skip_flag", "Serialize"),
    ] {
        let got: Vec<_> = from_to(from, to).collect();
        assert_eq!(got.len(), 1, "{from} -> {to}");
        assert_eq!(got[0]["kind"], "call");
        assert_eq!(got[0]["conf"], "inferred");
        assert_eq!(got[0]["via"], format!("serde({trait_}) Node"));
    }
    let via_tuple: Vec<_> = from_to("json_write_tuple", "skip_flag").collect();
    assert_eq!(via_tuple.len(), 1);
    assert_eq!(via_tuple[0]["conf"], "inferred");
    let clone: Vec<_> = from_to("vec_clone", "<Value as Clone>::clone").collect();
    assert_eq!(clone.len(), 1);
    assert_eq!(clone[0]["via"], "derive(Clone) VecClone");

    assert_eq!(from_to("json_write", "flag").count(), 0);
    assert_eq!(from_to("json_read", "skip_flag").count(), 0);

    let wrapper = edges
        .iter()
        .filter(|e| {
            e["from"] == "callable_case::wrapper"
                && e["to"]
                    .as_str()
                    .is_some_and(|t| t.contains("Wrapper") && t.ends_with(">::default"))
        })
        .collect::<Vec<_>>();
    assert_eq!(wrapper.len(), 1);
    assert_eq!(wrapper[0]["conf"], "inferred");
    let existing: Vec<_> = from_to("existing", default).collect();
    assert_eq!(existing.len(), 1);
    assert_eq!(existing[0]["kind"], "call");
    assert!(existing[0].get("conf").is_none());

    for method in ["start_bound", "end_bound"] {
        let yes = format!("<Span as RangeBounds<usize>>::{method}");
        let got: Vec<_> = from_to("std_bounds", &yes).collect();
        assert_eq!(got.len(), 1, "std_bounds -> {yes}");
        assert_eq!(got[0]["kind"], "dyn");
        assert_eq!(got[0]["conf"], "inferred");
        assert_eq!(from_to("dormant", &yes).count(), 0);
        for (name, arg) in [("Span", "u8"), ("UnusedSpan", "usize")] {
            let no = format!("<{name} as RangeBounds<{arg}>>::{method}");
            assert_eq!(from_to("std_bounds", &no).count(), 0);
            assert_eq!(from_to("dormant", &no).count(), 0);
        }
    }
    let local: Vec<_> = from_to("local_bounds", "<Span as LocalBounds>::start").collect();
    assert_eq!(local.len(), 1);
    assert_eq!(local[0]["kind"], "dyn");
    assert_eq!(
        from_to("local_bounds", "<UnusedSpan as LocalBounds>::start").count(),
        0
    );
}
