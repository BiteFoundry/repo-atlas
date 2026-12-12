use super::*;
use pretty_assertions::assert_eq;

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
