//! Black-box public CLI acceptance tests for Plan §1 (RCA 1, 8):
//! Rust callable reference execution evidence, dormant vs activated closures, `Iterator::any`,
//! `std::thread::spawn`, direct/indirect/callback self-recursion, self-address negative control,
//! `repo-atlas build -> validate -> pack`, and TUI recursive tree expansion termination.

use atlas_model::Atlas;
use atlas_tui::App;
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

struct WorkDir(PathBuf);

impl WorkDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("callable-refs-{}-{id}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn child(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn find_rust_analyzer() -> Option<String> {
    if Command::new("rustup")
        .args(["run", "1.99.1", "rust-analyzer", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rustup run 1.99.1 rust-analyzer".into());
    }
    if Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rust-analyzer".into());
    }
    None
}

fn run_atlas<S: AsRef<OsStr>>(args: &[S], target_dir: &PathBuf) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.args(args);
    cmd.env("CARGO_NET_OFFLINE", "true");
    cmd.env("CARGO_TARGET_DIR", target_dir);
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    cmd.env_remove("RUSTC_BOOTSTRAP");
    cmd.output().unwrap()
}

const DORMANT_SRC: &str = r#"use std::hint::black_box;
use std::thread;

struct Node {
    hit: bool,
    children: Vec<Node>,
}

fn invoked() { println!("invoked"); }
fn merely_named() { println!("merely-named"); }
fn dormant_body() { println!("dormant-body"); }
fn spawned_worker() { println!("spawned-worker"); }
fn pointer_address_only() { let _ = black_box(merely_named as fn()); }
fn run_pointer() { let f: fn() = black_box(invoked); f(); }
fn closure_only_built() { let c = || dormant_body(); let _ = black_box(c); }
fn spawn_worker() { let _ = thread::spawn(spawned_worker).join(); }
fn loopback(n: u32) { if n > 0 { loopback(n - 1); } }
fn indirect_loop(n: u32) { if n > 0 { let f: fn(u32) = indirect_loop; f(n - 1); } }
fn check_tree(node: &Node) -> bool { node.hit || node.children.iter().any(check_tree) }
fn merely_save_self() { let _ = black_box(merely_save_self as fn()); }

fn main() {
    pointer_address_only();
    run_pointer();
    closure_only_built();
    spawn_worker();
    loopback(1);
    indirect_loop(1);
    let _ = check_tree(&Node { hit: false, children: vec![] });
    merely_save_self();
}
"#;

const ACTIVATED_SRC: &str = r#"use std::hint::black_box;
use std::thread;

struct Node {
    hit: bool,
    children: Vec<Node>,
}

fn invoked() { println!("invoked"); }
fn merely_named() { println!("merely-named"); }
fn dormant_body() { println!("dormant-body"); }
fn spawned_worker() { println!("spawned-worker"); }
fn pointer_address_only() { black_box(merely_named as fn())(); }
fn run_pointer() { let f: fn() = black_box(invoked); f(); }
fn closure_only_built() { let c = || dormant_body(); black_box(c)(); }
fn spawn_worker() { let _ = thread::spawn(spawned_worker).join(); }
fn loopback(n: u32) { if n > 0 { loopback(n - 1); } }
fn indirect_loop(n: u32) { if n > 0 { let f: fn(u32) = indirect_loop; f(n - 1); } }
fn check_tree(node: &Node) -> bool { node.hit || node.children.iter().any(check_tree) }
fn merely_save_self() { let _ = black_box(merely_save_self as fn()); }

fn main() {
    pointer_address_only();
    run_pointer();
    closure_only_built();
    spawn_worker();
    loopback(1);
    indirect_loop(1);
    let _ = check_tree(&Node { hit: false, children: vec![] });
    merely_save_self();
}
"#;

fn write_project(dir: &Path, main_rs: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"callable_case\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.rs"), main_rs).unwrap();
}

fn edges_of(v: &Value, from: &str, to: &str) -> Vec<(String, Option<String>)> {
    v["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from && e["to"] == to)
        .map(|e| {
            (
                e["kind"].as_str().unwrap().to_string(),
                e["cond"].as_str().map(str::to_string),
            )
        })
        .collect()
}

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

#[test]
fn cli_build_validate_pack_and_tui_self_recursion_navigation() {
    let Some(ra) = find_rust_analyzer() else {
        panic!("rust-analyzer must be available for callable_refs CLI test");
    };

    let tmp = WorkDir::new("e2e");
    let ws = tmp.child("ws");
    let target = tmp.child("target");

    // 1. Dormant controls + self-recursion
    write_project(&ws, DORMANT_SRC);
    let dormant_json = tmp.child("dormant.json");
    let out = run_atlas(
        &[
            "build",
            ws.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            dormant_json.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        out.status.success(),
        "build dormant failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let val = run_atlas(&["validate", dormant_json.to_str().unwrap()], &target);
    assert!(
        val.status.success(),
        "validate dormant failed:\n{}\n{}",
        text(&val.stdout),
        text(&val.stderr)
    );
    let packed = tmp.child("dormant.html");
    let pack = run_atlas(
        &[
            "pack",
            dormant_json.to_str().unwrap(),
            "--out",
            packed.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        pack.status.success(),
        "pack dormant failed:\n{}\n{}",
        text(&pack.stdout),
        text(&pack.stderr)
    );
    assert!(packed.exists());

    let dormant_text = std::fs::read_to_string(&dormant_json).unwrap();
    let dormant: Value = serde_json::from_str(&dormant_text).unwrap();
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::pointer_address_only",
            "callable_case::merely_named"
        ),
        vec![]
    );
    assert_inferred_mir_call(&dormant, "closure_only_built", "dormant_body");
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::merely_save_self",
            "callable_case::merely_save_self"
        ),
        vec![]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::run_pointer",
            "callable_case::invoked"
        ),
        vec![("call".into(), None)]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::spawn_worker",
            "callable_case::spawned_worker"
        ),
        vec![("spawn".into(), None)]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::loopback",
            "callable_case::loopback"
        ),
        vec![("call".into(), Some("[n > 0]".into()))]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::indirect_loop",
            "callable_case::indirect_loop"
        ),
        vec![("call".into(), Some("[n > 0]".into()))]
    );
    assert_eq!(
        edges_of(
            &dormant,
            "callable_case::check_tree",
            "callable_case::check_tree"
        ),
        vec![("call".into(), None)]
    );

    // Verify TUI tree shows self-recursion rows marked `cyc` and terminates cleanly,
    // even if someone attempts to force-open the cycle child row.
    let atlas = Atlas::from_json(&dormant_text).unwrap();
    let mut app = App::new(&atlas).unwrap();
    assert!(!app.rows_cut);
    let mut cyc_keys: Vec<Vec<u32>> = Vec::new();
    for rec in [
        "callable_case::loopback",
        "callable_case::indirect_loop",
        "callable_case::check_tree",
    ] {
        let rows: Vec<_> = app.rows.iter().filter(|r| r.id == rec).collect();
        assert_eq!(
            rows.len(),
            2,
            "expected parent and cycle-terminated self-child row for {rec}, got {rows:?}"
        );
        assert!(!rows[0].cyc && rows[0].open && rows[0].can_open);
        assert!(rows[1].cyc && !rows[1].open && !rows[1].can_open);
        cyc_keys.push(rows[1].key.clone());
    }
    for k in cyc_keys {
        app.open.insert(k, true);
    }
    app.rebuild();
    assert!(!app.rows_cut);
    for rec in [
        "callable_case::loopback",
        "callable_case::indirect_loop",
        "callable_case::check_tree",
    ] {
        let rows: Vec<_> = app.rows.iter().filter(|r| r.id == rec).collect();
        assert_eq!(rows.len(), 2);
        assert!(rows[1].cyc && !rows[1].can_open);
    }

    // 2. Activated controls: executing pointer & closure turns both into 1 edge each.
    write_project(&ws, ACTIVATED_SRC);
    let activated_json = tmp.child("activated.json");
    let out = run_atlas(
        &[
            "build",
            ws.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            activated_json.to_str().unwrap(),
        ],
        &target,
    );
    assert!(
        out.status.success(),
        "build activated failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let activated: Value =
        serde_json::from_str(&std::fs::read_to_string(&activated_json).unwrap()).unwrap();
    assert_eq!(
        edges_of(
            &activated,
            "callable_case::pointer_address_only",
            "callable_case::merely_named"
        ),
        vec![("call".into(), None)]
    );
    assert_eq!(
        edges_of(
            &activated,
            "callable_case::closure_only_built",
            "callable_case::dormant_body"
        ),
        vec![("call".into(), None)]
    );
    assert_eq!(
        edges_of(
            &activated,
            "callable_case::merely_save_self",
            "callable_case::merely_save_self"
        ),
        vec![]
    );
}

const LAZY_ADAPTERS_SRC: &str = r#"fn count(x: u8) -> u8 { x + 1 }
fn cb_map(x: u8) -> u8 { x }
fn cb_map_while(x: u8) -> Option<u8> { Some(x) }
fn cb_filter(x: &u8) -> bool { *x > 0 }
fn cb_filter_map(x: u8) -> Option<u8> { Some(x) }
fn cb_flat_map(x: u8) -> [u8; 1] { [x] }
fn cb_inspect(_x: &u8) {}
fn cb_take_while(x: &u8) -> bool { *x > 0 }
fn cb_skip_while(x: &u8) -> bool { *x == 0 }
fn cb_scan(_s: &mut u8, x: u8) -> Option<u8> { Some(x) }
fn cb_chain_pred(x: &u8) -> bool { *x > 0 }
fn cb_chain_map(x: u8) -> u8 { x }
fn cb_wild(x: u8) -> u8 { x }
fn cb_for(x: u8) -> u8 { x }
fn cb_extend(x: u8) -> u8 { x }
fn cb_bound_used(x: u8) -> u8 { x }
fn cb_returned(x: u8) -> u8 { x }
fn cb_opt_map(x: u8) -> u8 { x }
fn cb_res_map(x: u8) -> u8 { x }
fn cb_arr_map(x: u8) -> u8 { x }
fn cb_opt_filter(x: &u8) -> bool { *x > 0 }
fn cb_opt_inspect(_x: &u8) {}

// Negative controls (expected: 0 edges)
fn lazy_unused_binding() { let _unused = [1u8].into_iter().map(count); }
fn lazy_wildcard_discard() { let _ = [1u8].into_iter().map(cb_wild); }
fn lazy_chain_stmt() { [1u8].into_iter().filter(cb_chain_pred).enumerate().map(|(_, x)| cb_chain_map(x)); }

fn lazy_map_fn() { let _unused = [1u8].into_iter().map(cb_map); }
fn lazy_map_cl() { let _unused = [1u8].into_iter().map(|x| cb_map(x)); }
fn lazy_map_while_fn() { let _unused = [1u8].into_iter().map_while(cb_map_while); }
fn lazy_map_while_cl() { let _unused = [1u8].into_iter().map_while(|x| cb_map_while(x)); }
fn lazy_filter_fn() { let _unused = [1u8].into_iter().filter(cb_filter); }
fn lazy_filter_cl() { let _unused = [1u8].into_iter().filter(|x| cb_filter(x)); }
fn lazy_filter_map_fn() { let _unused = [1u8].into_iter().filter_map(cb_filter_map); }
fn lazy_filter_map_cl() { let _unused = [1u8].into_iter().filter_map(|x| cb_filter_map(x)); }
fn lazy_flat_map_fn() { let _unused = [1u8].into_iter().flat_map(cb_flat_map); }
fn lazy_flat_map_cl() { let _unused = [1u8].into_iter().flat_map(|x| cb_flat_map(x)); }
fn lazy_inspect_fn() { let _unused = [1u8].into_iter().inspect(cb_inspect); }
fn lazy_inspect_cl() { let _unused = [1u8].into_iter().inspect(|x| cb_inspect(x)); }
fn lazy_take_while_fn() { let _unused = [1u8].into_iter().take_while(cb_take_while); }
fn lazy_take_while_cl() { let _unused = [1u8].into_iter().take_while(|x| cb_take_while(x)); }
fn lazy_skip_while_fn() { let _unused = [1u8].into_iter().skip_while(cb_skip_while); }
fn lazy_skip_while_cl() { let _unused = [1u8].into_iter().skip_while(|x| cb_skip_while(x)); }
fn lazy_scan_fn() { let _unused = [1u8].into_iter().scan(0u8, cb_scan); }
fn lazy_scan_cl() { let _unused = [1u8].into_iter().scan(0u8, |s, x| cb_scan(s, x)); }

// Positive controls (expected: 1 edge each)
fn consumed_count() { let _: Vec<_> = [1u8].into_iter().map(count).collect(); }
fn consumed_chain_len() { let _ = [1u8].into_iter().filter(cb_chain_pred).enumerate().map(|(_, x)| cb_chain_map(x)).collect::<Vec<_>>().len(); }
fn consumed_map() { let _: Vec<_> = [1u8].into_iter().map(cb_map).collect(); }
fn consumed_map_while() { let _: Vec<_> = [1u8].into_iter().map_while(cb_map_while).collect(); }
fn consumed_filter() { let _: Vec<_> = [1u8].into_iter().filter(cb_filter).collect(); }
fn consumed_filter_map() { let _: Vec<_> = [1u8].into_iter().filter_map(cb_filter_map).collect(); }
fn consumed_flat_map() { let _: Vec<_> = [1u8].into_iter().flat_map(cb_flat_map).collect(); }
fn consumed_inspect() { let _: Vec<_> = [1u8].into_iter().inspect(cb_inspect).collect(); }
fn consumed_take_while() { let _: Vec<_> = [1u8].into_iter().take_while(cb_take_while).collect(); }
fn consumed_skip_while() { let _: Vec<_> = [1u8].into_iter().skip_while(cb_skip_while).collect(); }
fn consumed_scan() { let _: Vec<_> = [1u8].into_iter().scan(0u8, cb_scan).collect(); }

fn consumed_for_loop() { for _ in [1u8].into_iter().map(cb_for) {} }
fn consumed_extend() { let mut v = Vec::new(); v.extend([1u8].into_iter().map(cb_extend)); }
fn consumed_bound_later() { let it = [1u8].into_iter().map(cb_bound_used); for _ in it {} }
fn returned_iter() -> impl Iterator<Item = u8> { [1u8].into_iter().map(cb_returned) }

// Eager same-name std APIs keep their edge even when the result is discarded.
fn eager_option_map_discarded() { let _ = Some(1u8).map(cb_opt_map); }
fn eager_result_map_discarded() { let _ = Ok::<_, ()>(1u8).map(cb_res_map); }
fn eager_array_map_discarded() { let _ = [1u8].map(cb_arr_map); }
fn eager_option_filter_discarded() { let _ = Some(1u8).filter(cb_opt_filter); }
fn eager_option_inspect_discarded() { let _ = Some(1u8).inspect(cb_opt_inspect); }

fn main() {
    lazy_unused_binding();
    lazy_wildcard_discard();
    lazy_chain_stmt();
    lazy_map_fn(); lazy_map_cl();
    lazy_map_while_fn(); lazy_map_while_cl();
    lazy_filter_fn(); lazy_filter_cl();
    lazy_filter_map_fn(); lazy_filter_map_cl();
    lazy_flat_map_fn(); lazy_flat_map_cl();
    lazy_inspect_fn(); lazy_inspect_cl();
    lazy_take_while_fn(); lazy_take_while_cl();
    lazy_skip_while_fn(); lazy_skip_while_cl();
    lazy_scan_fn(); lazy_scan_cl();
    consumed_count();
    consumed_chain_len();
    consumed_map(); consumed_map_while(); consumed_filter(); consumed_filter_map();
    consumed_flat_map(); consumed_inspect(); consumed_take_while(); consumed_skip_while();
    consumed_scan();
    consumed_for_loop();
    consumed_extend();
    consumed_bound_later();
    let _ = returned_iter().count();
    eager_option_map_discarded();
    eager_result_map_discarded();
    eager_array_map_discarded();
    eager_option_filter_discarded();
    eager_option_inspect_discarded();
}
"#;

#[test]
fn discarded_lazy_iterator_adapters_omit_callback_edges() {
    let Some(ra) = find_rust_analyzer() else {
        panic!("rust-analyzer must be available for callable_refs CLI test");
    };

    let tmp = WorkDir::new("lazy-adapters");
    let ws = tmp.child("ws");
    let target = tmp.child("target");
    write_project(&ws, LAZY_ADAPTERS_SRC);

    let out_json = tmp.child("lazy.json");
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
        "build lazy failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let atlas: Value = serde_json::from_str(&std::fs::read_to_string(&out_json).unwrap()).unwrap();

    for (from, to) in [
        ("lazy_unused_binding", "count"),
        ("lazy_wildcard_discard", "cb_wild"),
        ("lazy_chain_stmt", "cb_chain_pred"),
        ("lazy_chain_stmt", "cb_chain_map"),
        ("lazy_map_fn", "cb_map"),
        ("lazy_map_cl", "cb_map"),
        ("lazy_map_while_fn", "cb_map_while"),
        ("lazy_map_while_cl", "cb_map_while"),
        ("lazy_filter_fn", "cb_filter"),
        ("lazy_filter_cl", "cb_filter"),
        ("lazy_filter_map_fn", "cb_filter_map"),
        ("lazy_filter_map_cl", "cb_filter_map"),
        ("lazy_flat_map_fn", "cb_flat_map"),
        ("lazy_flat_map_cl", "cb_flat_map"),
        ("lazy_inspect_fn", "cb_inspect"),
        ("lazy_inspect_cl", "cb_inspect"),
        ("lazy_take_while_fn", "cb_take_while"),
        ("lazy_take_while_cl", "cb_take_while"),
        ("lazy_skip_while_fn", "cb_skip_while"),
        ("lazy_skip_while_cl", "cb_skip_while"),
        ("lazy_scan_fn", "cb_scan"),
        ("lazy_scan_cl", "cb_scan"),
    ] {
        assert_eq!(
            edges_of(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}"),
            ),
            vec![],
            "expected no edge for discarded lazy adapter {from} -> {to}"
        );
    }

    for (from, to) in [
        ("consumed_count", "count"),
        ("consumed_chain_len", "cb_chain_pred"),
        ("consumed_chain_len", "cb_chain_map"),
        ("consumed_map", "cb_map"),
        ("consumed_map_while", "cb_map_while"),
        ("consumed_filter", "cb_filter"),
        ("consumed_filter_map", "cb_filter_map"),
        ("consumed_flat_map", "cb_flat_map"),
        ("consumed_inspect", "cb_inspect"),
        ("consumed_take_while", "cb_take_while"),
        ("consumed_skip_while", "cb_skip_while"),
        ("consumed_scan", "cb_scan"),
        ("consumed_for_loop", "cb_for"),
        ("consumed_extend", "cb_extend"),
        ("consumed_bound_later", "cb_bound_used"),
        ("returned_iter", "cb_returned"),
        ("eager_option_map_discarded", "cb_opt_map"),
        ("eager_result_map_discarded", "cb_res_map"),
        ("eager_array_map_discarded", "cb_arr_map"),
        ("eager_option_filter_discarded", "cb_opt_filter"),
        ("eager_option_inspect_discarded", "cb_opt_inspect"),
    ] {
        assert_eq!(
            edges_of(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}"),
            ),
            vec![("call".into(), None)],
            "expected call edge for {from} -> {to}"
        );
    }
}

const SPAWN_SCOPED_SRC: &str = r#"
fn cb_direct_bspawns() {}
fn cb_wrap_spawn_scoped() {}
fn cb_local_cl_spawn_scoped() {}
fn cb_both_a() {}
fn cb_both_b() {}
fn cb_scope_spawn() {}
fn cb_builder_spawn() {}
fn cb_nested_scope() {}
fn cb_unused_cl() {}
fn cb_local_cl_unused() {}
fn cb_nonstd_arg0() {}
fn cb_nonstd_arg1() {}

struct FakeBuilder;
impl FakeBuilder {
    fn spawn_scoped<A, B>(&self, _a: A, _b: B) {}
}

fn wrap_spawn_scoped(f: impl FnOnce() + Send) {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .spawn_scoped(s, f)
            .unwrap()
            .join()
            .unwrap();
    });
}

fn wrap_local_cl_spawn_scoped(f: impl Fn() + Sync) {
    let work = || f();
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .spawn_scoped(s, work)
            .unwrap()
            .join()
            .unwrap();
    });
}

fn wrap_local_cl_unused(f: impl Fn()) {
    let work = || f();
    let _ = work;
}

fn wrap_both_like(a: impl FnOnce() + Send, b: impl FnOnce()) {
    std::thread::scope(|s| {
        let h = std::thread::Builder::new().spawn_scoped(s, a).unwrap();
        b();
        h.join().unwrap();
    });
}

fn wrap_scope_spawn(f: impl FnOnce() + Send) {
    std::thread::scope(|s| {
        s.spawn(f).join().unwrap();
    });
}

fn wrap_builder_spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

fn wrap_nested_scope(f: impl FnOnce() + Send) {
    std::thread::scope(|s1| {
        s1.spawn(|| {
            std::thread::scope(|s2| {
                s2.spawn(f).join().unwrap();
            });
        })
        .join()
        .unwrap();
    });
}

fn caller_direct_bspawns() {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .spawn_scoped(s, || cb_direct_bspawns())
            .unwrap()
            .join()
            .unwrap();
    });
}

fn caller_wrap_spawn_scoped() {
    wrap_spawn_scoped(|| cb_wrap_spawn_scoped());
}

fn caller_local_cl_spawn_scoped() {
    wrap_local_cl_spawn_scoped(|| cb_local_cl_spawn_scoped());
}

fn caller_both_like() {
    wrap_both_like(|| cb_both_a(), || cb_both_b());
}

fn caller_scope_spawn() {
    wrap_scope_spawn(|| cb_scope_spawn());
}

fn caller_builder_spawn() {
    wrap_builder_spawn(|| cb_builder_spawn());
}

fn caller_nested_scope() {
    wrap_nested_scope(|| cb_nested_scope());
}

fn caller_unused_cl() {
    let _cl = || cb_unused_cl();
}

fn caller_local_cl_unused() {
    wrap_local_cl_unused(|| cb_local_cl_unused());
}

fn caller_nonstd_spawn_scoped() {
    let fake = FakeBuilder;
    fake.spawn_scoped(|| cb_nonstd_arg0(), 0usize);
    fake.spawn_scoped(0usize, || cb_nonstd_arg1());
}

fn main() {
    caller_direct_bspawns();
    caller_wrap_spawn_scoped();
    caller_local_cl_spawn_scoped();
    caller_both_like();
    caller_scope_spawn();
    caller_builder_spawn();
    caller_nested_scope();
    caller_unused_cl();
    caller_local_cl_unused();
    caller_nonstd_spawn_scoped();
}
"#;

#[test]
fn spawn_scoped_connects_closures_with_expected_kinds() {
    let Some(ra) = find_rust_analyzer() else {
        panic!("rust-analyzer must be available for callable_refs CLI test");
    };

    let tmp = WorkDir::new("spawn-scoped");
    let ws = tmp.child("ws");
    let target = tmp.child("target");
    write_project(&ws, SPAWN_SCOPED_SRC);

    let out_json = tmp.child("spawn-scoped.json");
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
        "build spawn-scoped failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let atlas: Value = serde_json::from_str(&std::fs::read_to_string(&out_json).unwrap()).unwrap();

    for (from, to, kind) in [
        ("caller_direct_bspawns", "cb_direct_bspawns", "spawn"),
        ("caller_wrap_spawn_scoped", "cb_wrap_spawn_scoped", "spawn"),
        (
            "caller_local_cl_spawn_scoped",
            "cb_local_cl_spawn_scoped",
            "spawn",
        ),
        ("caller_both_like", "cb_both_a", "spawn"),
        ("caller_both_like", "cb_both_b", "call"),
        ("caller_scope_spawn", "cb_scope_spawn", "spawn"),
        ("caller_builder_spawn", "cb_builder_spawn", "spawn"),
        ("caller_nested_scope", "cb_nested_scope", "spawn"),
    ] {
        assert_eq!(
            edges_of(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}"),
            ),
            vec![(kind.into(), None)],
            "expected {kind} edge for {from} -> {to}"
        );
    }

    for (from, to) in [
        ("caller_unused_cl", "cb_unused_cl"),
        ("caller_local_cl_unused", "cb_local_cl_unused"),
        ("caller_nonstd_spawn_scoped", "cb_nonstd_arg0"),
        ("caller_nonstd_spawn_scoped", "cb_nonstd_arg1"),
    ] {
        assert_inferred_mir_call(&atlas, from, to);
    }
}

const EXT_DEP_LIB_RS: &str = r#"pub struct Entity;
pub struct Meta;

impl Entity {
    pub fn visit_children<F: FnMut(i32) -> bool>(&self, mut f: F) -> bool {
        f(1)
    }

    pub fn parse_nested_meta<F: FnMut(Meta) -> Result<(), ()>>(&self, mut f: F) -> Result<(), ()> {
        f(Meta)
    }

    /// Known limitation under Option (a): storing a closure without calling it still emits an
    /// inferred callback edge.
    pub fn store_only<F: FnOnce() + 'static>(&self, f: F) {
        let _ = Box::new(f);
    }
}

impl Meta {
    pub fn parse_nested_meta<F: FnMut(i32) -> Result<(), ()>>(&self, mut f: F) -> Result<(), ()> {
        f(1)
    }
}

pub trait Parser: Sized {
    fn parse2(self, x: i32) -> i32;
}

impl<F: FnOnce(i32) -> i32> Parser for F {
    fn parse2(self, x: i32) -> i32 {
        self(x)
    }
}
"#;

const FAKE_RATATUI_LIB_RS: &str = r#"pub mod terminal {
    pub mod render {
        pub struct Terminal<B>(pub B);
        impl<B> Terminal<B> {
            pub fn draw<F: FnOnce(i32)>(&mut self, f: F) {
                f(0);
            }
        }
    }
}
"#;

const FAKE_CPAL_LIB_RS: &str = r#"pub mod traits {
    pub trait DeviceTrait {
        fn build_input_stream<D: FnMut(i32), E: FnMut(i32)>(
            &self,
            cfg: i32,
            mut data: D,
            mut err: E,
        ) {
            data(1);
            err(2);
        }
    }

    pub struct Device;
    impl DeviceTrait for Device {}
}
"#;

const FAKE_RODIO_LIB_RS: &str = r#"pub mod stream {
    pub struct DeviceSinkBuilder<E>(pub E);
    impl<E> DeviceSinkBuilder<E> {
        pub fn with_error_callback<F: FnMut(i32)>(self, f: F) -> DeviceSinkBuilder<F> {
            DeviceSinkBuilder(f)
        }
    }
}
"#;

const EXTERNAL_CLOSURE_MAIN_RS: &str = r#"use cpal::traits::{Device, DeviceTrait};
use ext_dep::{Entity, Parser};
use ratatui_core::terminal::render::Terminal;
use rodio::stream::DeviceSinkBuilder;
use std::hint::black_box;

fn target_drop() {}
fn target_black_box() {}
fn target_unused_closure() -> i32 { 0 }
fn target_ext_visit() -> bool { true }
fn target_ext_nested_meta() -> Result<(), ()> { Ok(()) }
fn target_ext_local() -> bool { true }
fn target_ext_recv_parse2() -> i32 { 1 }
fn target_ext_ufcs_parse2() -> i32 { 2 }
fn target_ext_store_only() {}
fn target_ratatui_draw() {}
fn target_cpal_data() {}
fn target_cpal_err() {}
fn target_rodio_err() {}
fn target_coexist(_x: i32) -> bool { true }
fn target_ws_local() {}
fn target_ws_unsize() {}
fn target_ws_field() {}
fn target_ws_ext_wrap() -> bool { true }

struct Input<'a> {
    read: &'a dyn Fn(),
}

fn run_input(inp: &Input<'_>) {
    (inp.read)();
}

fn ws_run_dyn(f: &dyn Fn()) {
    f();
}

fn ws_ext_wrap<F: FnMut(i32) -> bool>(f: F) {
    let e = Entity;
    e.visit_children(f);
}

// --- 0 edges ---
fn caller_drop() {
    std::mem::drop(|| target_drop());
}

fn caller_black_box() {
    let _ = black_box(|| target_black_box());
}

fn caller_unused_closure() {
    let p = |_| target_unused_closure();
    let _ = p;
}

fn caller_ws_ext_wrap() {
    ws_ext_wrap(|_| target_ws_ext_wrap());
}

// --- 1 inferred edge ---
fn caller_ext_visit() {
    let e = Entity;
    e.visit_children(|_| target_ext_visit());
}

fn caller_ext_nested_meta() {
    let a = Entity;
    let _ = a.parse_nested_meta(|m| m.parse_nested_meta(|_| target_ext_nested_meta()));
}

fn caller_ext_local() {
    let e = Entity;
    let mut f = |_| target_ext_local();
    e.visit_children(&mut f);
}

fn caller_ext_recv_parse2() {
    let p = |_| target_ext_recv_parse2();
    let _ = p.parse2(1);
}

fn caller_ext_ufcs_parse2() {
    let _ = Parser::parse2(|_| target_ext_ufcs_parse2(), 1);
}

fn caller_ext_store_only() {
    // Known limitation: external storage-only APIs also emit an inferred callback edge.
    let e = Entity;
    e.store_only(|| target_ext_store_only());
}

// --- confirmed edges preserved (no conf) ---
fn caller_ratatui_draw() {
    let mut t = Terminal(());
    t.draw(|_| target_ratatui_draw());
}

fn caller_cpal_stream() {
    let d = Device;
    d.build_input_stream(0, |_| target_cpal_data(), |_| target_cpal_err());
}

fn caller_rodio_err() {
    let b = DeviceSinkBuilder(());
    let _ = b.with_error_callback(|_| target_rodio_err());
}

fn caller_coexist() {
    let e = Entity;
    let mut check = |c| target_coexist(c);
    let _ = check(0);
    e.visit_children(|c| check(c));
}

fn caller_ws_local() {
    let f = || target_ws_local();
    ws_run_dyn(&f);
}

fn caller_ws_unsize() {
    ws_run_dyn(&|| target_ws_unsize());
}

fn caller_ws_field() {
    let read = || target_ws_field();
    let inp = Input { read: &read };
    run_input(&inp);
}

fn main() {
    caller_drop();
    caller_black_box();
    caller_unused_closure();
    caller_ws_ext_wrap();
    caller_ext_visit();
    caller_ext_nested_meta();
    caller_ext_local();
    caller_ext_recv_parse2();
    caller_ext_ufcs_parse2();
    caller_ext_store_only();
    caller_ratatui_draw();
    caller_cpal_stream();
    caller_rodio_err();
    caller_coexist();
    caller_ws_local();
    caller_ws_unsize();
    caller_ws_field();
}
"#;

fn write_dep_crate(dir: &Path, name: &str, lib_rs: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
}

fn edge_details(v: &Value, from: &str, to: &str) -> Vec<(String, Option<String>, Option<String>)> {
    v["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from && e["to"] == to)
        .map(|e| {
            (
                e["kind"].as_str().unwrap().to_string(),
                e["conf"].as_str().map(str::to_string),
                e["via"].as_str().map(str::to_string),
            )
        })
        .collect()
}

fn assert_inferred_mir_call(v: &Value, from: &str, to: &str) {
    assert_eq!(
        edge_details(
            v,
            &format!("callable_case::{from}"),
            &format!("callable_case::{to}"),
        ),
        vec![(
            "call".into(),
            Some("inferred".into()),
            Some("MIR call".into())
        )],
        "{from} -> {to}"
    );
}

#[test]
fn external_closure_callbacks_emit_inferred_edges_and_preserve_confirmed() {
    let Some(ra) = find_rust_analyzer() else {
        panic!("rust-analyzer must be available for callable_refs CLI test");
    };

    let tmp = WorkDir::new("external-closures");
    write_dep_crate(&tmp.child("ext-dep"), "ext-dep", EXT_DEP_LIB_RS);
    write_dep_crate(
        &tmp.child("ratatui-core"),
        "ratatui-core",
        FAKE_RATATUI_LIB_RS,
    );
    write_dep_crate(&tmp.child("cpal"), "cpal", FAKE_CPAL_LIB_RS);
    write_dep_crate(&tmp.child("rodio"), "rodio", FAKE_RODIO_LIB_RS);

    let ws = tmp.child("ws");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(
        ws.join("Cargo.toml"),
        r#"[package]
name = "callable_case"
version = "0.1.0"
edition = "2021"

[workspace]

[dependencies]
ext-dep = { path = "../ext-dep" }
ratatui-core = { path = "../ratatui-core" }
cpal = { path = "../cpal" }
rodio = { path = "../rodio" }
"#,
    )
    .unwrap();
    std::fs::write(ws.join("src/main.rs"), EXTERNAL_CLOSURE_MAIN_RS).unwrap();

    let target = tmp.child("target");
    let out_json = tmp.child("external-closures.json");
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
        "build external-closures failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let atlas: Value = serde_json::from_str(&std::fs::read_to_string(&out_json).unwrap()).unwrap();

    // Table 1: 0 edges (non-executing std, unused closure, and no summary propagation across ws wrapper)
    for (from, to) in [
        ("caller_drop", "target_drop"),
        ("caller_black_box", "target_black_box"),
        ("caller_unused_closure", "target_unused_closure"),
        ("caller_ws_ext_wrap", "target_ws_ext_wrap"),
    ] {
        assert_eq!(
            edge_details(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}"),
            ),
            vec![],
            "expected no edge for {from} -> {to}"
        );
    }

    // Table 2: 1 inferred call edge with `via: "callback <pkg>::<method>"`
    for (from, to, expected_via) in [
        (
            "caller_ext_visit",
            "target_ext_visit",
            "callback ext-dep::visit_children",
        ),
        (
            "caller_ext_nested_meta",
            "target_ext_nested_meta",
            "callback ext-dep::parse_nested_meta",
        ),
        (
            "caller_ext_local",
            "target_ext_local",
            "callback ext-dep::visit_children",
        ),
        (
            "caller_ext_recv_parse2",
            "target_ext_recv_parse2",
            "callback ext-dep::parse2",
        ),
        (
            "caller_ext_ufcs_parse2",
            "target_ext_ufcs_parse2",
            "callback ext-dep::parse2",
        ),
        // Known limitation (accepted false positive under Option (a)):
        (
            "caller_ext_store_only",
            "target_ext_store_only",
            "callback ext-dep::store_only",
        ),
    ] {
        assert_eq!(
            edge_details(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}"),
            ),
            vec![(
                "call".into(),
                Some("inferred".into()),
                Some(expected_via.into()),
            )],
            "expected inferred callback edge for {from} -> {to}"
        );
    }

    // Table 3: confirmed edges preserved (no `conf`, no `via`)
    for (from, to) in [
        ("caller_ratatui_draw", "target_ratatui_draw"),
        ("caller_cpal_stream", "target_cpal_data"),
        ("caller_cpal_stream", "target_cpal_err"),
        ("caller_rodio_err", "target_rodio_err"),
        ("caller_coexist", "target_coexist"),
        ("caller_ws_local", "target_ws_local"),
        ("caller_ws_unsize", "target_ws_unsize"),
        ("caller_ws_field", "target_ws_field"),
    ] {
        assert_eq!(
            edge_details(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}"),
            ),
            vec![("call".into(), None, None)],
            "expected confirmed edge (no conf) for {from} -> {to}"
        );
    }
}

const COMBINATOR_RECEIVERS_SRC: &str = r#"fn cb_opt_direct_map() {}
fn cb_opt_wrap_map() {}
fn cb_opt_store() {}
fn cb_other_map() {}
fn cb_result_err() {}
fn cb_opt_local() {}
fn cb_result_local() {}
fn cb_opt_and_then() {}
fn cb_opt_map_or() {}
fn cb_opt_map_or_else() {}
fn cb_opt_inspect() {}
fn cb_result_and_then() {}
fn cb_result_inspect() {}

fn opt_start_map(h: Option<impl FnOnce()>) { let _ = h.map(|m| m()); }
fn opt_with_helpers_map(h: impl FnOnce()) { opt_start_map(Some(h)); }
fn store_only(h: Option<impl FnOnce()>) { let _ = h.map(|m| (m, 1)); }
fn caller_opt_direct_map() { opt_start_map(Some(|| cb_opt_direct_map())); }
fn caller_opt_wrap_map() { opt_with_helpers_map(|| cb_opt_wrap_map()); }
fn caller_opt_store() { store_only(Some(|| cb_opt_store())); }
fn none_map() { let h: Option<fn()> = None; h.map(|m| m()); }
fn opt_local_map() { Some(cb_opt_local as fn()).map(|m| { let f = m; f() }); }
fn result_local_map() { let _ = Ok::<_, ()>(cb_result_local as fn()).map(|m| m()); }
fn result_err_map() { let _ = Err::<fn(), _>(cb_result_err as fn()).map(|m| m()); }
fn opt_and_then() { let _ = Some(cb_opt_and_then as fn()).and_then(|m| { m(); Some(()) }); }
fn opt_map_or() { Some(cb_opt_map_or as fn()).map_or((), |m| m()); }
fn opt_map_or_else() { Some(cb_opt_map_or_else as fn()).map_or_else(|| {}, |m| m()); }
fn opt_inspect() { Some(cb_opt_inspect as fn()).inspect(|m| m()); }
fn result_and_then() { let _ = Ok::<_, ()>(cb_result_and_then as fn()).and_then(|m| Ok(m())); }
fn result_inspect() { let _ = Ok::<_, ()>(cb_result_inspect as fn()).inspect(|m| m()); }

trait OtherMap {
    fn map(&self, f: impl FnOnce(fn()));
}
impl OtherMap for fn() {
    fn map(&self, f: impl FnOnce(fn())) { f(|| {}); }
}
fn other_map() { (cb_other_map as fn()).map(|m| m()); }

fn main() {
    caller_opt_direct_map();
    caller_opt_wrap_map();
    caller_opt_store();
    none_map();
    opt_local_map();
    result_local_map();
    result_err_map();
    opt_and_then();
    opt_map_or();
    opt_map_or_else();
    opt_inspect();
    result_and_then();
    result_inspect();
    other_map();
}
"#;

#[test]
fn option_and_result_combinators_pass_callable_receivers() {
    let atlas = build_callable_fixture("combinator-receivers", COMBINATOR_RECEIVERS_SRC);
    for (from, to) in [
        ("caller_opt_direct_map", "cb_opt_direct_map"),
        ("caller_opt_wrap_map", "cb_opt_wrap_map"),
        ("opt_local_map", "cb_opt_local"),
        ("result_local_map", "cb_result_local"),
        ("opt_and_then", "cb_opt_and_then"),
        ("opt_map_or", "cb_opt_map_or"),
        ("opt_map_or_else", "cb_opt_map_or_else"),
        ("opt_inspect", "cb_opt_inspect"),
        ("result_and_then", "cb_result_and_then"),
        ("result_inspect", "cb_result_inspect"),
    ] {
        assert_eq!(
            edges_of(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}")
            ),
            vec![("call".to_string(), None)],
            "{from} -> {to}"
        );
    }
    assert_inferred_mir_call(&atlas, "caller_opt_store", "cb_opt_store");
    for (from, to) in [
        ("other_map", "cb_other_map"),
        ("result_err_map", "cb_result_err"),
    ] {
        assert!(
            edges_of(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}")
            )
            .is_empty(),
            "{from} -> {to}"
        );
    }
    assert!(
        atlas["base"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|edge| edge["from"] != "callable_case::none_map")
    );
}

fn build_callable_fixture(tag: &str, source: &str) -> Value {
    let ra =
        find_rust_analyzer().expect("rust-analyzer must be available for callable_refs CLI test");
    let tmp = WorkDir::new(tag);
    let ws = tmp.child("ws");
    let target = tmp.child("target");
    let out_json = tmp.child("atlas.json");
    write_project(&ws, source);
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
        "build {tag} failed:\n{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    serde_json::from_str(&std::fs::read_to_string(out_json).unwrap()).unwrap()
}

const PARAM_CALLEE_SRC: &str = r#"fn cb_ho_dyn() {}
fn cb_ho_impl() {}
fn cb_ho_fn() {}
fn cb_ho_second() {}
fn cb_ho_first() {}
fn cb_ignored_slot() {}
fn cb_runner_dormant() {}
fn cb_no_call() {}
fn cb_no_caller() {}
fn cb_dormant_callsite() {}
fn cb_ws_dyn() {}
fn cb_opt_iflet() {}
fn cb_scope_spawn() {}
fn cb_dormant() {}

fn ho_param_dyn(runner: impl FnOnce(&mut dyn FnMut())) {
    runner(&mut || cb_ho_dyn());
}
fn ho_param_impl(runner: impl FnOnce(fn())) {
    runner(cb_ho_impl);
}
fn ho_param_fn(runner: fn(fn())) {
    runner(cb_ho_fn);
}
fn run_fn(f: fn()) { f(); }
fn ho_param_second(runner: impl FnOnce(fn(), fn())) {
    let run = runner;
    run(cb_ho_first, cb_ho_second);
}
fn forward_runner(runner: impl FnOnce(fn(), fn())) {
    ho_param_second(runner);
}
fn ignored_slot(_unused: bool, _: impl FnOnce(fn())) {
    Some(|_: fn()| {}).map(|ignore| ignore(cb_ignored_slot));
}
fn runner_dormant(runner: impl FnOnce(&mut dyn FnMut())) {
    runner(&mut || cb_runner_dormant());
}
fn no_call(runner: impl FnOnce(&mut dyn FnMut())) {
    let _ = (runner, || cb_no_call());
}
pub fn no_caller(runner: impl FnOnce(fn())) {
    runner(cb_no_caller);
}
fn dormant_callsite(runner: impl FnOnce(fn())) {
    runner(cb_dormant_callsite);
}
fn ws_fn_dyn(f: &mut dyn FnMut()) { f(); }
fn opt_start_iflet(helpers: Option<impl FnOnce()>) {
    if let Some(make) = helpers { make(); }
}
fn opt_with_helpers_iflet(helpers: impl FnOnce()) { opt_start_iflet(Some(helpers)); }
fn wrap_scope_spawn(f: impl FnOnce() + Send) {
    std::thread::scope(|s| { s.spawn(f).join().unwrap(); });
}
fn wrap_dormant<F>(_f: F) {}

fn caller_ws_dyn() { ws_fn_dyn(&mut || cb_ws_dyn()); }
fn caller_opt_iflet() { opt_with_helpers_iflet(|| cb_opt_iflet()); }
fn caller_scope_spawn() { wrap_scope_spawn(|| cb_scope_spawn()); }
fn caller_dormant() { wrap_dormant(|| cb_dormant()); }

fn main() {
    ho_param_dyn(|f| f());
    ho_param_impl(|f| f());
    ho_param_fn(run_fn);
    let second = |_: fn(), f: fn()| { let callback = f; callback(); };
    forward_runner(second);
    ignored_slot(false, run_fn);
    runner_dormant(|_f| {});
    no_call(|f| f());
    let _ = || dormant_callsite(|f| f());
    dormant_callsite(|_f| {});
    caller_ws_dyn();
    caller_opt_iflet();
    caller_scope_spawn();
    caller_dormant();
}
"#;

#[test]
fn parameter_callees_execute_arguments_observed_in_callers() {
    let atlas = build_callable_fixture("parameter-callees", PARAM_CALLEE_SRC);
    let expected = [
        ("ho_param_dyn", "cb_ho_dyn", "call"),
        ("ho_param_impl", "cb_ho_impl", "call"),
        ("ho_param_fn", "cb_ho_fn", "call"),
        ("ho_param_second", "cb_ho_second", "call"),
        ("caller_ws_dyn", "cb_ws_dyn", "call"),
        ("caller_opt_iflet", "cb_opt_iflet", "call"),
        ("caller_scope_spawn", "cb_scope_spawn", "spawn"),
    ];
    let missing: Vec<_> = expected
        .into_iter()
        .filter(|(from, to, kind)| {
            !edges_of(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}"),
            )
            .contains(&((*kind).to_string(), None))
        })
        .collect();
    assert!(missing.is_empty(), "missing edges: {missing:?}");
    for (from, to) in [
        ("runner_dormant", "cb_runner_dormant"),
        ("no_call", "cb_no_call"),
        ("caller_dormant", "cb_dormant"),
    ] {
        assert_inferred_mir_call(&atlas, from, to);
    }
    for (from, to) in [
        ("ho_param_second", "cb_ho_first"),
        ("ignored_slot", "cb_ignored_slot"),
        ("no_caller", "cb_no_caller"),
        ("dormant_callsite", "cb_dormant_callsite"),
    ] {
        assert!(
            edges_of(
                &atlas,
                &format!("callable_case::{from}"),
                &format!("callable_case::{to}")
            )
            .is_empty(),
            "{from} -> {to}"
        );
    }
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
