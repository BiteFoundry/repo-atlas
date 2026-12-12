use super::*;
use pretty_assertions::assert_eq;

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
