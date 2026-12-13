//! Regression tests for Plan §1 (RCA 1, 8): Rust callable reference execution evidence,
//! dormant vs active closures, `Iterator::any`, thread spawn, workspace callable wrappers,
//! struct-field callbacks, macro calls/closures, and direct/indirect/callback self-recursion.

use atlas_common::config::Config;
use atlas_engine::View;
use atlas_extract::Input;
use atlas_extract::index::{
    Def, Document, Index, Info, Kind, LocalInfo, LocalKind, Pos, Range, Ref, Sym,
};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::History;
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
use pretty_assertions::assert_eq;
use std::collections::HashMap;

const SRC: &str = r#"use std::hint::black_box;
use std::thread;

struct Node {
    children: Vec<Node>,
}

struct DormantHolder {
    cb: fn(),
}

struct LiveHolder {
    cb: fn(),
}

fn merely_named() {}
fn invoked() {}
fn dormant_body() {}
fn active_closure_body() {}
fn iife_body() {}
fn nested_dormant_body() {}
fn sneaky_outer_ptr() {}
fn spawned_fn() {}
fn spawned_local_fn() {}
fn spawned_local_closure_body() {}
fn wrapper_target() {}
fn passthrough_dormant_body() {}
fn passthrough_called_body() {}
fn field_dormant_target() {}
fn field_live_target() {}
fn macro_direct_target() -> u32 { 1 }
fn macro_dormant_body() {}
fn macro_local_closure_body() -> u32 { 2 }

fn run_wrapper<F: FnOnce()>(cb: F) {
    cb();
}

fn passthrough_id<F>(cb: F) -> F {
    cb
}

fn pointer_address_only() {
    let _ = black_box(merely_named as fn());
}

fn pointer_address_activated() {
    black_box(merely_named as fn())();
}

fn run_pointer() {
    let f: fn() = black_box(invoked);
    f();
}

fn closure_only_built() {
    let c = || dormant_body();
    let _ = black_box(c);
}

fn closure_activated_via_black_box() {
    let c = || dormant_body();
    black_box(c)();
}

fn closure_called_direct() {
    let c = || active_closure_body();
    c();
}

fn closure_iife() {
    (|| iife_body())();
}

fn nested_dormant_closures() {
    let outer = || {
        let inner = || nested_dormant_body();
        inner();
    };
    let _ = black_box(outer);
}

fn outer_ptr_only_in_dormant_closure() {
    let f: fn() = sneaky_outer_ptr;
    let c = || {
        f();
    };
    let _ = black_box(c);
}

fn spawn_cases() {
    let _ = thread::spawn(spawned_fn);
    let f: fn() = spawned_local_fn;
    let _ = thread::spawn(f);
    let job = move || {
        spawned_local_closure_body();
    };
    let _ = thread::spawn(job);
}

fn wrapper_cases() {
    run_wrapper(wrapper_target);
    let _ = passthrough_id(|| passthrough_dormant_body());
    passthrough_id(|| passthrough_called_body())();
}

fn field_cases() {
    let d = DormantHolder { cb: field_dormant_target };
    let _ = black_box(d);
    let h = LiveHolder { cb: field_live_target };
    (h.cb)();
}

fn macro_cases() {
    let _ = format!("{}", macro_direct_target());
    let _ = vec![|| macro_dormant_body()];
    let f = || macro_local_closure_body();
    let _ = vec![f()];
}

fn loopback(n: u32) {
    if n > 0 {
        loopback(n - 1);
    }
}

fn indirect_self(n: u32) {
    if n > 0 {
        let f: fn(u32) = indirect_self;
        f(n - 1);
    }
}

fn callback_self(node: &Node) -> bool {
    node.children.iter().any(callback_self)
}

fn merely_save_self() {
    let _ = black_box(merely_save_self as fn());
}

fn main() {
    pointer_address_only();
    pointer_address_activated();
    run_pointer();
    closure_only_built();
    closure_activated_via_black_box();
    closure_called_direct();
    closure_iife();
    nested_dormant_closures();
    outer_ptr_only_in_dormant_closure();
    spawn_cases();
    wrapper_cases();
    field_cases();
    macro_cases();
    loopback(1);
    indirect_self(1);
    let root = Node { children: Vec::new() };
    let _ = callback_self(&root);
    merely_save_self();
}
"#;

fn nth_pos(src: &str, needle: &str, occ: usize, skip: u32) -> Pos {
    let mut from = 0;
    for _ in 0..=occ {
        let rel = src[from..]
            .find(needle)
            .unwrap_or_else(|| panic!("needle not found ({occ}): {needle}"));
        from += rel;
        if from < src.len() {
            from += 1;
        }
    }
    let idx = from - 1 + skip as usize;
    let prefix = &src[..idx];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let col = prefix
        .rsplit_once('\n')
        .map_or(prefix.len(), |(_, tail)| tail.len()) as u32;
    Pos { line, col }
}

fn item_range(src: &str, start_needle: &str) -> Range {
    let start_idx = src
        .find(start_needle)
        .unwrap_or_else(|| panic!("start not found: {start_needle}"));
    let mut depth = 0i32;
    let mut seen_open = false;
    let mut end_idx = src.len();
    for (rel, ch) in src[start_idx..].char_indices() {
        match ch {
            '{' => {
                depth += 1;
                seen_open = true;
            }
            '}' => {
                depth -= 1;
                if seen_open && depth == 0 {
                    end_idx = start_idx + rel + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let to_pos = |i: usize| -> Pos {
        let prefix = &src[..i];
        let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
        let col = prefix
            .rsplit_once('\n')
            .map_or(prefix.len(), |(_, tail)| tail.len()) as u32;
        Pos { line, col }
    };
    Range {
        start: to_pos(start_idx),
        end: to_pos(end_idx),
    }
}

fn fn_sym(name: &str) -> Sym {
    Sym::from(format!("rust-analyzer cargo app 0.1.0 {name}()."))
}

#[test]
fn callable_reference_execution_evidence_and_self_recursion() {
    let mut symbols: HashMap<Sym, Info> = HashMap::new();
    let mut defs = Vec::new();
    let mut refs = Vec::new();
    let mut local_occ: Vec<(Pos, Sym, bool)> = Vec::new();
    let mut local_info: HashMap<Sym, LocalInfo> = HashMap::new();

    let fn_names = [
        "merely_named",
        "invoked",
        "dormant_body",
        "active_closure_body",
        "iife_body",
        "nested_dormant_body",
        "sneaky_outer_ptr",
        "spawned_fn",
        "spawned_local_fn",
        "spawned_local_closure_body",
        "wrapper_target",
        "passthrough_dormant_body",
        "passthrough_called_body",
        "field_dormant_target",
        "field_live_target",
        "macro_direct_target",
        "macro_dormant_body",
        "macro_local_closure_body",
        "run_wrapper",
        "passthrough_id",
        "pointer_address_only",
        "pointer_address_activated",
        "run_pointer",
        "closure_only_built",
        "closure_activated_via_black_box",
        "closure_called_direct",
        "closure_iife",
        "nested_dormant_closures",
        "outer_ptr_only_in_dormant_closure",
        "spawn_cases",
        "wrapper_cases",
        "field_cases",
        "macro_cases",
        "loopback",
        "indirect_self",
        "callback_self",
        "merely_save_self",
        "main",
    ];
    for name in fn_names {
        let sym = fn_sym(name);
        let needle = format!("fn {name}");
        let at = nth_pos(SRC, &needle, 0, 3);
        let range = item_range(SRC, &needle);
        symbols.insert(
            sym.clone(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
        defs.push(Def {
            symbol: sym,
            at,
            range,
        });
    }

    // External std symbols used in the test.
    let s_black_box: Sym = "rust-analyzer cargo core 1.99.1 hint/black_box().".into();
    let s_spawn: Sym = "rust-analyzer cargo std 1.99.1 thread/spawn().".into();
    let s_any: Sym = "rust-analyzer cargo core 1.99.1 iter/traits/iterator/Iterator#any().".into();
    for s in [&s_black_box, &s_spawn, &s_any] {
        symbols.insert(
            s.clone(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }

    // Field symbols for DormantHolder::cb and LiveHolder::cb.
    let s_dormant_cb: Sym = "rust-analyzer cargo app 0.1.0 DormantHolder#cb.".into();
    let s_live_cb: Sym = "rust-analyzer cargo app 0.1.0 LiveHolder#cb.".into();
    for s in [&s_dormant_cb, &s_live_cb] {
        symbols.insert(
            s.clone(),
            Info {
                kind: Kind::Field,
                doc: None,
                sig: None,
            },
        );
    }

    let mut add_ref = |sym: Sym, needle: &str, occ: usize, skip: u32| {
        refs.push(Ref {
            symbol: sym,
            at: nth_pos(SRC, needle, occ, skip),
        });
    };

    // black_box calls
    add_ref(
        s_black_box.clone(),
        "black_box(merely_named as fn());",
        0,
        0,
    );
    add_ref(
        s_black_box.clone(),
        "black_box(merely_named as fn())();",
        0,
        0,
    );
    add_ref(s_black_box.clone(), "black_box(invoked);", 0, 0);
    add_ref(s_black_box.clone(), "let _ = black_box(c);", 0, 8);
    add_ref(s_black_box.clone(), "black_box(c)();", 0, 0);
    add_ref(s_black_box.clone(), "let _ = black_box(outer);", 0, 8);
    add_ref(s_black_box.clone(), "let _ = black_box(c);", 1, 8);
    add_ref(s_black_box.clone(), "let _ = black_box(d);", 0, 8);
    add_ref(s_black_box, "black_box(merely_save_self as fn());", 0, 0);

    // spawn & any
    add_ref(s_spawn.clone(), "thread::spawn(spawned_fn);", 0, 8);
    add_ref(s_spawn.clone(), "thread::spawn(f);", 0, 8);
    add_ref(s_spawn, "thread::spawn(job);", 0, 8);
    add_ref(s_any, ".any(callback_self)", 0, 1);

    // field refs
    add_ref(
        s_dormant_cb,
        "DormantHolder { cb: field_dormant_target }",
        0,
        16,
    );
    add_ref(
        s_live_cb.clone(),
        "LiveHolder { cb: field_live_target }",
        0,
        13,
    );
    add_ref(s_live_cb, "(h.cb)();", 0, 3);

    // workspace function refs inside bodies
    add_ref(
        fn_sym("merely_named"),
        "black_box(merely_named as fn());",
        0,
        10,
    );
    add_ref(
        fn_sym("merely_named"),
        "black_box(merely_named as fn())();",
        0,
        10,
    );
    add_ref(fn_sym("invoked"), "black_box(invoked);", 0, 10);
    add_ref(fn_sym("dormant_body"), "let c = || dormant_body();", 0, 11);
    add_ref(fn_sym("dormant_body"), "let c = || dormant_body();", 1, 11);
    add_ref(
        fn_sym("active_closure_body"),
        "active_closure_body();",
        0,
        0,
    );
    add_ref(fn_sym("iife_body"), "(|| iife_body())();", 0, 4);
    add_ref(
        fn_sym("nested_dormant_body"),
        "nested_dormant_body();",
        0,
        0,
    );
    add_ref(fn_sym("sneaky_outer_ptr"), "= sneaky_outer_ptr;", 0, 2);
    add_ref(fn_sym("spawned_fn"), "thread::spawn(spawned_fn);", 0, 14);
    add_ref(fn_sym("spawned_local_fn"), "= spawned_local_fn;", 0, 2);
    add_ref(
        fn_sym("spawned_local_closure_body"),
        "spawned_local_closure_body();",
        0,
        0,
    );
    add_ref(fn_sym("run_wrapper"), "run_wrapper(wrapper_target);", 0, 0);
    add_ref(
        fn_sym("wrapper_target"),
        "run_wrapper(wrapper_target);",
        0,
        12,
    );
    add_ref(
        fn_sym("passthrough_id"),
        "passthrough_id(|| passthrough_dormant_body());",
        0,
        0,
    );
    add_ref(
        fn_sym("passthrough_dormant_body"),
        "|| passthrough_dormant_body()",
        0,
        3,
    );
    add_ref(
        fn_sym("passthrough_id"),
        "passthrough_id(|| passthrough_called_body())();",
        0,
        0,
    );
    add_ref(
        fn_sym("passthrough_called_body"),
        "|| passthrough_called_body()",
        0,
        3,
    );
    add_ref(
        fn_sym("field_dormant_target"),
        "cb: field_dormant_target",
        0,
        4,
    );
    add_ref(fn_sym("field_live_target"), "cb: field_live_target", 0, 4);
    add_ref(
        fn_sym("macro_direct_target"),
        "\"{}\", macro_direct_target()",
        0,
        6,
    );
    add_ref(
        fn_sym("macro_dormant_body"),
        "|| macro_dormant_body()",
        0,
        3,
    );
    add_ref(
        fn_sym("macro_local_closure_body"),
        "|| macro_local_closure_body()",
        0,
        3,
    );
    add_ref(fn_sym("loopback"), "loopback(n - 1);", 0, 0);
    add_ref(fn_sym("indirect_self"), "= indirect_self;", 0, 2);
    add_ref(fn_sym("callback_self"), ".any(callback_self)", 0, 5);
    add_ref(
        fn_sym("merely_save_self"),
        "black_box(merely_save_self as fn());",
        0,
        10,
    );

    // Calls in main()
    for name in [
        "pointer_address_only",
        "pointer_address_activated",
        "run_pointer",
        "closure_only_built",
        "closure_activated_via_black_box",
        "closure_called_direct",
        "closure_iife",
        "nested_dormant_closures",
        "outer_ptr_only_in_dormant_closure",
        "spawn_cases",
        "wrapper_cases",
        "field_cases",
        "macro_cases",
        "merely_save_self",
    ] {
        let needle = format!("    {name}();");
        add_ref(fn_sym(name), &needle, 0, 4);
    }
    add_ref(fn_sym("loopback"), "    loopback(1);", 0, 4);
    add_ref(fn_sym("indirect_self"), "    indirect_self(1);", 0, 4);
    add_ref(
        fn_sym("callback_self"),
        "let _ = callback_self(&root);",
        0,
        8,
    );

    // Local symbols for parameters and local variables.
    let mut add_local = |id: &str, kind: LocalKind, positions: Vec<(Pos, bool)>| {
        let sym: Sym = format!("local {id}").into();
        local_info.insert(sym.clone(), LocalInfo { kind, sig: None });
        for (p, is_def) in positions {
            local_occ.push((p, sym.clone(), is_def));
        }
    };
    add_local(
        "run_wrapper_cb",
        LocalKind::Param,
        vec![
            (nth_pos(SRC, "(cb: F) {\n    cb();", 0, 1), true),
            (nth_pos(SRC, "    cb();\n}", 0, 4), false),
        ],
    );
    add_local(
        "pass_cb",
        LocalKind::Param,
        vec![
            (nth_pos(SRC, "(cb: F) -> F", 0, 1), true),
            (nth_pos(SRC, "    cb\n}", 0, 4), false),
        ],
    );
    add_local(
        "run_ptr_f",
        LocalKind::Variable,
        vec![
            (
                nth_pos(SRC, "let f: fn() = black_box(invoked);", 0, 4),
                true,
            ),
            (nth_pos(SRC, "black_box(invoked);\n    f();", 0, 24), false),
        ],
    );
    add_local(
        "c_dormant",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let c = || dormant_body();", 0, 4), true),
            (nth_pos(SRC, "let _ = black_box(c);", 0, 18), false),
        ],
    );
    add_local(
        "c_active_bb",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let c = || dormant_body();", 1, 4), true),
            (nth_pos(SRC, "black_box(c)();", 0, 10), false),
        ],
    );
    add_local(
        "c_direct",
        LocalKind::Variable,
        vec![
            (
                nth_pos(SRC, "let c = || active_closure_body();", 0, 4),
                true,
            ),
            (
                nth_pos(SRC, "active_closure_body();\n    c();", 0, 27),
                false,
            ),
        ],
    );
    add_local(
        "outer_dormant",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let outer = || {", 0, 4), true),
            (nth_pos(SRC, "let _ = black_box(outer);", 0, 18), false),
        ],
    );
    add_local(
        "inner_dormant",
        LocalKind::Variable,
        vec![
            (
                nth_pos(SRC, "let inner = || nested_dormant_body();", 0, 4),
                true,
            ),
            (nth_pos(SRC, "inner();", 0, 0), false),
        ],
    );
    add_local(
        "sneaky_f",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let f: fn() = sneaky_outer_ptr;", 0, 4), true),
            (nth_pos(SRC, "let c = || {\n        f();", 0, 21), false),
        ],
    );
    add_local(
        "sneaky_c",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let c = || {\n        f();", 0, 4), true),
            (nth_pos(SRC, "let _ = black_box(c);", 1, 18), false),
        ],
    );
    add_local(
        "spawn_f",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let f: fn() = spawned_local_fn;", 0, 4), true),
            (nth_pos(SRC, "thread::spawn(f);", 0, 14), false),
        ],
    );
    add_local(
        "spawn_job",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let job = move || {", 0, 4), true),
            (nth_pos(SRC, "thread::spawn(job);", 0, 14), false),
        ],
    );
    add_local(
        "holder_d",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let d = DormantHolder", 0, 4), true),
            (nth_pos(SRC, "let _ = black_box(d);", 0, 18), false),
        ],
    );
    add_local(
        "holder_h",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let h = LiveHolder", 0, 4), true),
            (nth_pos(SRC, "(h.cb)();", 0, 1), false),
        ],
    );
    add_local(
        "macro_f",
        LocalKind::Variable,
        vec![
            (
                nth_pos(SRC, "let f = || macro_local_closure_body();", 0, 4),
                true,
            ),
            (nth_pos(SRC, "let _ = vec![f()];", 0, 13), false),
        ],
    );
    add_local(
        "indirect_f",
        LocalKind::Variable,
        vec![
            (nth_pos(SRC, "let f: fn(u32) = indirect_self;", 0, 4), true),
            (nth_pos(SRC, "f(n - 1);", 0, 0), false),
        ],
    );

    defs.sort_by_key(|d| (d.range.start, d.at));
    refs.sort_by_key(|r| r.at);
    local_occ.sort();
    let locals: Vec<Pos> = local_occ.iter().map(|(p, _, _)| *p).collect();

    let index = Index {
        documents: vec![Document {
            path: "src/main.rs".into(),
            defs,
            refs,
            locals,
            local_occ,
            local_info,
        }],
        symbols,
    };
    let ws = Workspace {
        packages: vec![Package {
            name: "app".into(),
            dir: String::new(),
            description: None,
            targets: vec![Target {
                name: "app".into(),
                kind: vec!["bin".into()],
                src_path: "src/main.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };

    let read = |p: &str| (p == "src/main.rs").then(|| SRC.to_string());
    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "app".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });

    // Must pass full schema validation.
    let val = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(val.ok(), "validation errors: {:?}", val.errors);

    let edges_for = |from: &str, to: &str| -> Vec<(EdgeKind, Option<&str>)> {
        atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from == from && e.to == to)
            .map(|e| (e.kind, e.cond.as_deref()))
            .collect()
    };

    // 1. Negative controls: stored address, dormant closure, nested dormant closures,
    //    outer ptr called only inside dormant closure, discarded passthrough, dormant struct
    //    field, dormant macro closure, and dormant self-address must ALL have 0 edges.
    for (from, to) in [
        ("app::pointer_address_only", "app::merely_named"),
        ("app::closure_only_built", "app::dormant_body"),
        ("app::nested_dormant_closures", "app::nested_dormant_body"),
        (
            "app::outer_ptr_only_in_dormant_closure",
            "app::sneaky_outer_ptr",
        ),
        ("app::wrapper_cases", "app::passthrough_dormant_body"),
        ("app::field_cases", "app::field_dormant_target"),
        ("app::macro_cases", "app::macro_dormant_body"),
        ("app::merely_save_self", "app::merely_save_self"),
    ] {
        assert_eq!(
            edges_for(from, to),
            vec![],
            "dormant/non-executed pair {from} -> {to} must produce 0 edges"
        );
    }

    // 2. Positive controls: activated address, local fn pointer call, activated closure,
    //    direct closure call, IIFE, workspace wrapper, called passthrough, live struct field,
    //    and macro direct/local-closure calls must ALL produce 1 `call` edge.
    for (from, to) in [
        ("app::pointer_address_activated", "app::merely_named"),
        ("app::run_pointer", "app::invoked"),
        ("app::closure_activated_via_black_box", "app::dormant_body"),
        ("app::closure_called_direct", "app::active_closure_body"),
        ("app::closure_iife", "app::iife_body"),
        ("app::wrapper_cases", "app::wrapper_target"),
        ("app::wrapper_cases", "app::passthrough_called_body"),
        ("app::field_cases", "app::field_live_target"),
        ("app::macro_cases", "app::macro_direct_target"),
        ("app::macro_cases", "app::macro_local_closure_body"),
    ] {
        assert_eq!(
            edges_for(from, to),
            vec![(EdgeKind::Call, None)],
            "executed pair {from} -> {to} must produce 1 call edge"
        );
    }

    // 3. Thread spawns (direct fn item, local fn ptr, local closure) -> `spawn` edges.
    for to in [
        "app::spawned_fn",
        "app::spawned_local_fn",
        "app::spawned_local_closure_body",
    ] {
        assert_eq!(
            edges_for("app::spawn_cases", to),
            vec![(EdgeKind::Spawn, None)],
            "spawn target {to} must produce 1 spawn edge"
        );
    }

    // 4. Direct, indirect, and callback self-recursion.
    assert_eq!(
        edges_for("app::loopback", "app::loopback"),
        vec![(EdgeKind::Call, Some("[n > 0]"))]
    );
    assert_eq!(
        edges_for("app::indirect_self", "app::indirect_self"),
        vec![(EdgeKind::Call, Some("[n > 0]"))]
    );
    assert_eq!(
        edges_for("app::callback_self", "app::callback_self"),
        vec![(EdgeKind::Call, None)]
    );

    // 5. Engine traversal and scene generation terminate cleanly with self-edges visible.
    let history = History::new(&atlas);
    let view = View::new(history.snapshot(0));
    for rec in ["app::loopback", "app::indirect_self", "app::callback_self"] {
        let callers: Vec<&str> = view.callers(rec).into_iter().map(|(id, _, _)| id).collect();
        assert!(callers.contains(&rec), "{rec} must list itself as a caller");
        let reached = view.reach_all(rec);
        assert_eq!(reached, vec![rec]);
        let path = view.path_to("bin:app", rec).expect("path from bin:app");
        assert_eq!(path.0, vec!["app::main", rec]);
    }
    let scene = view.command_scene("bin:app", 400).expect("command scene");
    let loop_edges: Vec<_> = scene.edges.iter().filter(|e| e.from == e.to).collect();
    assert_eq!(loop_edges.len(), 3, "expected 3 self-loop scene edges");
}
