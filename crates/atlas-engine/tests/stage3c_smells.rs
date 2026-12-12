//! Structural smells (C10: `smells`) over small hand-made atlases: one test per detector, then
//! the filters and the ordering.

use atlas_engine::{
    Engine, SmellItem, SmellKind, SmellOptions, SmellSeverity, SmellsResult, build_refs_index,
    compute_static_metrics, smells,
};
use atlas_model::Atlas;
use atlas_model::schema::{RefIndex, RefKind, RefSymbol, RefUse};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// Function `id` of crate `core` at line 1 of `file`, with a hash of its own; `extra` replaces
/// fields (`endLine` gives the line count).
fn func(id: &str, file: &str, extra: Value) -> Value {
    let mut f = json!({"id": id, "crate": "core", "name": id, "file": file, "line": 1,
        "code": format!("void {id}() {{}}"), "hash": format!("h-{id}")});
    for (k, v) in extra.as_object().expect("object") {
        f[k] = v.clone();
    }
    f
}

fn call(from: &str, to: &str) -> Value {
    json!({"from": from, "to": to, "kind": "call"})
}

/// `top` adds top-level fields (`tests`, `couplings`, `surfaces`).
fn atlas(functions: Vec<Value>, edges: Vec<Value>, commands: Value, top: Value) -> Atlas {
    let mut doc = json!({
        "schema": atlas_model::SCHEMA, "repo": {"name": "t"},
        "crates": [{"id": "core", "name": "core"}, {"id": "ui", "name": "ui"}],
        "base": {"commit": {"sha": "c0"}, "functions": functions, "edges": edges,
            "commands": commands},
    });
    for (k, v) in top.as_object().expect("object") {
        doc[k] = v.clone();
    }
    Atlas::from_value(doc).expect("atlas")
}

fn plain(functions: Vec<Value>, edges: Vec<Value>) -> Atlas {
    atlas(functions, edges, json!([]), json!({}))
}

fn run(a: &Atlas, opts: &SmellOptions) -> SmellsResult {
    let engine = Engine::new(a).expect("engine");
    let view = engine.view(0);
    let index = build_refs_index(a);
    smells(
        a,
        &view,
        &compute_static_metrics(a, &view),
        Some(&index),
        opts,
    )
}

fn only(a: &Atlas, kind: SmellKind) -> Vec<SmellItem> {
    let opts = SmellOptions {
        kind: Some(kind),
        ..SmellOptions::default()
    };
    run(a, &opts).items
}

fn targets(items: &[SmellItem]) -> Vec<&str> {
    items.iter().map(|i| i.target.as_str()).collect()
}

const HIGH: SmellSeverity = SmellSeverity::High;
const MEDIUM: SmellSeverity = SmellSeverity::Medium;
const LOW: SmellSeverity = SmellSeverity::Low;

#[test]
fn god_function_takes_long_branchy_deep_and_wide_functions() {
    let branchy = format!("void branchy() {{ {} }}", "if (a) {}".repeat(25));
    let nested = |id: &str| {
        format!(
            "void {id}() {{ {}{} }}",
            "if (a) {".repeat(6),
            "}".repeat(6)
        )
    };
    let mut functions = vec![
        func("long", "src/a.cpp", json!({"endLine": 130})),
        func("huge", "src/a.cpp", json!({"endLine": 300})),
        func("branchy", "src/a.cpp", json!({"code": branchy})),
        func(
            "deep",
            "src/a.cpp",
            json!({"code": nested("deep"), "endLine": 40}),
        ),
        // as deep, but too short for nesting alone to count
        func(
            "deep_short",
            "src/a.cpp",
            json!({"code": nested("deep_short"), "endLine": 39}),
        ),
        func("wide", "src/a.cpp", json!({"endLine": 60})),
        func("small", "src/a.cpp", json!({"endLine": 119})),
    ];
    let mut edges = Vec::new();
    for i in 0..15 {
        functions.push(func(&format!("callee{i}"), "src/b.cpp", json!({})));
        edges.push(call("wide", &format!("callee{i}")));
    }
    let items = only(&plain(functions, edges), SmellKind::GodFunction);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score))
        .collect();
    assert_eq!(
        got,
        [
            ("huge", HIGH, 2.55),
            ("deep", MEDIUM, 1.683),
            ("wide", MEDIUM, 1.55),
            ("branchy", MEDIUM, 1.475),
            ("long", MEDIUM, 1.133),
        ]
    );
    let deep = &items[1];
    assert_eq!(
        deep.reason,
        "lines=40, cyclomatic=7, maxNesting=6, fanOut=0"
    );
    assert_eq!(
        deep.metrics,
        json!({"lines": 40, "cyclomatic": 7, "maxNesting": 6, "params": 0, "fanIn": 0, "fanOut": 0})
    );
    assert_eq!(
        (deep.file.as_deref(), deep.line, deep.krate.as_deref()),
        (Some("src/a.cpp"), Some(1), Some("core"))
    );
}

/// `n` callers of `to` named `<to>_c<i>`, spread over `files` files and both crates.
fn callers(to: &str, n: usize, files: usize, functions: &mut Vec<Value>, edges: &mut Vec<Value>) {
    for i in 0..n {
        let id = format!("{to}_c{i}");
        let file = format!("src/{to}/f{}.cpp", i % files);
        let krate = if i % 2 == 0 { "core" } else { "ui" };
        functions.push(func(&id, &file, json!({"crate": krate})));
        edges.push(call(&id, to));
    }
}

#[test]
fn hub_counts_the_files_and_crates_of_the_callers() {
    let mut functions = Vec::new();
    let mut edges = Vec::new();
    for (id, n, files) in [
        ("spread", 10, 5),
        ("narrow", 14, 4),
        ("mono", 15, 1),
        ("star", 15, 15),
        ("few", 9, 9),
    ] {
        functions.push(func(id, "src/lib.cpp", json!({"endLine": 10})));
        callers(id, n, files, &mut functions, &mut edges);
    }
    let items = only(&plain(functions, edges), SmellKind::Hub);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score))
        .collect();
    assert_eq!(
        got,
        [
            ("star", HIGH, 45.0),
            ("spread", MEDIUM, 20.0),
            ("mono", MEDIUM, 17.0)
        ]
    );
    assert_eq!(items[1].reason, "fanIn=10, callerFiles=5, callerCrates=2");
    assert_eq!(
        items[1].metrics,
        json!({"fanIn": 10, "fanOut": 0, "callerFiles": 5, "callerCrates": 2})
    );
}

#[test]
fn hub_demotes_trivial_leaf_accessors_below_domain_hubs() {
    let mut functions = vec![
        // one line, calls nothing
        func("accessor", "src/lib.cpp", json!({})),
        // nine lines with nothing active in them, as an empty destructor under `#if`
        func("dtor", "src/lib.cpp", json!({"endLine": 9, "semLines": 0})),
        // four lines, but it calls something
        func("instance", "src/lib.cpp", json!({"endLine": 4})),
        func("impl", "src/lib.cpp", json!({})),
        func("domain", "src/lib.cpp", json!({"endLine": 10})),
        // calls nothing, but its six active lines are more than an accessor's
        func("leaf", "src/lib.cpp", json!({"endLine": 4, "semLines": 6})),
    ];
    let mut edges = vec![call("instance", "impl")];
    for (id, n, files) in [
        ("accessor", 15, 15),
        ("dtor", 15, 15),
        ("instance", 15, 15),
        ("domain", 10, 5),
        ("leaf", 10, 5),
    ] {
        callers(id, n, files, &mut functions, &mut edges);
    }
    let items = only(&plain(functions, edges), SmellKind::Hub);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score))
        .collect();
    assert_eq!(
        got,
        [
            ("instance", HIGH, 45.0),
            ("domain", MEDIUM, 20.0),
            ("leaf", MEDIUM, 20.0),
            ("accessor", LOW, 45.0),
            ("dtor", LOW, 45.0),
        ]
    );
    for i in &items {
        let trivial = i.severity == LOW;
        assert_eq!(
            i.metrics.get("trivialLeaf"),
            trivial.then_some(&json!(true))
        );
    }
    assert_eq!(items[3].reason, "fanIn=15, callerFiles=15, callerCrates=2");
    assert_eq!(
        items[0].metrics,
        json!({"fanIn": 15, "fanOut": 1, "callerFiles": 15, "callerCrates": 2})
    );
}

#[test]
fn module_cycle_finds_two_and_three_module_cycles_only() {
    let functions = vec![
        func("a1", "src/a/x.cpp", json!({})),
        func("a2", "src/a/y.cpp", json!({})),
        func("b1", "src\\b\\x.cpp", json!({})),
        func("c1", "src/c/x.cpp", json!({})),
        func("d1", "src/d/x.cpp", json!({})),
        func("e1", "src/e/x.cpp", json!({})),
        func("p1", "src/p/x.cpp", json!({})),
        func("q1", "src/q/x.cpp", json!({})),
        // no directory: the module is the crate
        func("top", "main.cpp", json!({})),
        func("rec", "src/r/x.cpp", json!({})),
    ];
    let edges = vec![
        call("a1", "b1"),
        call("a2", "b1"),
        call("b1", "a2"),
        // inside one module, and a function calling itself
        call("a1", "a2"),
        call("rec", "rec"),
        call("c1", "d1"),
        call("d1", "e1"),
        call("e1", "c1"),
        // one way only: between the cycles, and a chain
        call("a1", "c1"),
        call("top", "a1"),
        call("p1", "q1"),
        call("q1", "top"),
    ];
    let a = plain(functions, edges);
    let items = only(&a, SmellKind::ModuleCycle);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score, i.reason.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "src/c <-> src/d <-> src/e",
                MEDIUM,
                33.0,
                "modules=3, edges=3"
            ),
            ("src/a <-> src/b", MEDIUM, 23.0, "modules=2, edges=3"),
        ]
    );
    assert_eq!(
        items[1].metrics,
        json!({"moduleCount": 2, "edgeCount": 3, "modules": ["src/a", "src/b"],
            "sampleEdges": [{"from": "src/a", "to": "src/b", "edges": 2},
                {"from": "src/b", "to": "src/a", "edges": 1}]})
    );
    assert_eq!((items[1].file.as_deref(), items[1].line), (None, None));
    // a cycle is kept when one of its modules has a function in scope
    let scoped = SmellOptions {
        kind: Some(SmellKind::ModuleCycle),
        scope_prefix: Some("src/d/".into()),
        ..SmellOptions::default()
    };
    assert_eq!(
        targets(&run(&a, &scoped).items),
        ["src/c <-> src/d <-> src/e"]
    );
}

#[test]
fn module_cycle_of_many_modules_is_high_and_shortens_its_target() {
    let functions = (0..5).map(|i| func(&format!("f{i}"), &format!("m{i}/x.cpp"), json!({})));
    let edges = (0..5).map(|i| call(&format!("f{i}"), &format!("f{}", (i + 1) % 5)));
    let items = only(
        &plain(functions.collect(), edges.collect()),
        SmellKind::ModuleCycle,
    );
    assert_eq!(targets(&items), ["m0 <-> m1 <-> m2 <-> ... (5 modules)"]);
    assert_eq!((items[0].severity, items[0].score), (HIGH, 55.0));
}

#[test]
fn duplicate_groups_by_sem_hash_then_hash_at_distinct_places() {
    let long = |id: &str, file: &str, line: u32, extra: Value| {
        let mut f = func(id, file, extra);
        f["line"] = json!(line);
        if f.get("endLine").is_none() {
            f["endLine"] = json!(line + 19);
        }
        f
    };
    let functions = vec![
        // the same semHash under different hashes
        long("s2", "src/b.cpp", 5, json!({"semHash": "S", "hash": "x2"})),
        long(
            "s1",
            "src/a.cpp",
            9,
            json!({"semHash": "S", "hash": "x1", "endLine": 68}),
        ),
        // no semHash: the hash
        long("h1", "src/a.cpp", 100, json!({"hash": "H"})),
        long("h2", "src/c.cpp", 1, json!({"hash": "H"})),
        // a semHash is not compared with a hash
        long("mixed", "src/d.cpp", 1, json!({"semHash": "H"})),
        // 14 lines
        long("t1", "src/a.cpp", 200, json!({"hash": "T", "endLine": 213})),
        long("t2", "src/b.cpp", 200, json!({"hash": "T", "endLine": 213})),
        // one header function built into two targets
        long("v@core", "inc/v.h", 3, json!({"semHash": "V"})),
        long("v@ui", "inc/v.h", 3, json!({"semHash": "V", "crate": "ui"})),
        // four places
        long("q1", "src/q1.cpp", 1, json!({"semHash": "Q"})),
        long("q2", "src/q2.cpp", 1, json!({"semHash": "Q"})),
        long("q3", "src/q3.cpp", 1, json!({"semHash": "Q"})),
        long(
            "q4",
            "src/q4.cpp",
            1,
            json!({"semHash": "Q", "crate": "ui"}),
        ),
        long("q4b", "src/q4.cpp", 1, json!({"semHash": "Q"})),
    ];
    let a = plain(functions, vec![]);
    let items = only(&a, SmellKind::Duplicate);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score))
        .collect();
    assert_eq!(
        got,
        [
            ("semHash:S", HIGH, 120.0),
            ("semHash:Q", HIGH, 80.0),
            ("hash:H", MEDIUM, 40.0)
        ]
    );
    let s = &items[0];
    assert_eq!(s.reason, "count=2, lines=60, hashKind=semHash");
    assert_eq!((s.file.as_deref(), s.line), (Some("src/a.cpp"), Some(9)));
    assert_eq!(
        s.metrics,
        json!({"hashKind": "semHash", "hash": "S", "count": 2, "lines": 60,
            "functions": [{"id": "s1", "file": "src/a.cpp", "line": 9},
                {"id": "s2", "file": "src/b.cpp", "line": 5}]})
    );
    assert_eq!(items[1].metrics["count"], json!(4));
    // a group is kept when one member is in scope
    let scoped = SmellOptions {
        kind: Some(SmellKind::Duplicate),
        scope_prefix: Some("src/c.cpp".into()),
        ..SmellOptions::default()
    };
    assert_eq!(targets(&run(&a, &scoped).items), ["hash:H"]);
}

#[test]
fn duplicate_skips_inactive_ifdef_stubs_by_sem_lines() {
    let at = |id: &str, extra: Value| func(id, &format!("src/{id}.cpp"), extra);
    let mut functions: Vec<Value> = (0..4)
        .map(|i| {
            let stub = json!({"semHash": "STUB", "endLine": 81, "semLines": 5});
            at(&format!("stub{i}"), stub)
        })
        .collect();
    for id in ["real1", "real2"] {
        let real = json!({"semHash": "REAL", "endLine": 30, "semLines": 15});
        functions.push(at(id, real));
    }
    // 14 lines, 10 of them active: counted by its active lines
    for id in ["short1", "short2"] {
        let short = json!({"semHash": "SHORT", "endLine": 14, "semLines": 10});
        functions.push(at(id, short));
    }
    let items = only(&plain(functions, vec![]), SmellKind::Duplicate);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score))
        .collect();
    assert_eq!(
        got,
        [
            ("semHash:REAL", MEDIUM, 30.0),
            ("semHash:SHORT", MEDIUM, 20.0)
        ]
    );
    assert_eq!(items[0].reason, "count=2, lines=30, hashKind=semHash");
    assert_eq!(
        items[0].metrics,
        json!({"hashKind": "semHash", "hash": "REAL", "count": 2, "lines": 30,
            "activeLines": 15,
            "functions": [{"id": "real1", "file": "src/real1.cpp", "line": 1},
                {"id": "real2", "file": "src/real2.cpp", "line": 1}]})
    );
}

#[test]
fn duplicate_lists_at_most_twenty_functions() {
    let functions = (0..22).map(|i| {
        func(
            &format!("d{i:02}"),
            &format!("src/d{i:02}.cpp"),
            json!({"hash": "D", "endLine": 15}),
        )
    });
    let items = only(&plain(functions.collect(), vec![]), SmellKind::Duplicate);
    let m = &items[0].metrics;
    assert_eq!(
        (
            m["count"].as_u64(),
            m["totalFunctions"].as_u64(),
            m["functions"].as_array().map(Vec::len)
        ),
        (Some(22), Some(22), Some(20))
    );
}

/// `main` (a command) calls `used`; `fmt` implements a library trait and calls `under`; a test
/// enters `tested`, which calls `helper`; nothing reaches `orphan` (90 lines, calls `used`) and
/// `stray`.
fn reach_atlas(commands: bool, tests: bool) -> Atlas {
    let functions = vec![
        func("main", "src/main.cpp", json!({})),
        func("used", "src/a.cpp", json!({})),
        func(
            "fmt",
            "src/a.cpp",
            json!({"libTrait": "core::fmt::Display"}),
        ),
        func("under", "src/a.cpp", json!({})),
        func("tested", "src/a.cpp", json!({})),
        func("helper", "src/a.cpp", json!({})),
        func("orphan", "src/a.cpp", json!({"endLine": 90})),
        func("stray", "src/b.cpp", json!({"endLine": 3})),
    ];
    let edges = vec![
        call("main", "used"),
        call("fmt", "under"),
        call("tested", "helper"),
        call("orphan", "used"),
    ];
    let commands = if commands {
        json!([{"id": "run", "group": "g", "verb": "run", "label": "run", "root": "main"}])
    } else {
        json!([])
    };
    let top = if tests {
        json!({"tests": [{"name": "t", "entry": ["tested"]}]})
    } else {
        json!({})
    };
    atlas(functions, edges, commands, top)
}

#[test]
fn unreached_skips_what_a_command_a_library_trait_or_a_test_reaches() {
    let items = only(&reach_atlas(true, true), SmellKind::Unreached);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score, i.reason.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "orphan",
                MEDIUM,
                91.0,
                "commands=1, nowhereReach=unreached, lines=90, fanIn=0"
            ),
            (
                "stray",
                LOW,
                3.0,
                "commands=1, nowhereReach=unreached, lines=3, fanIn=0"
            ),
        ]
    );
    assert_eq!(
        items[0].metrics,
        json!({"lines": 90, "fanIn": 0, "fanOut": 1, "commandCount": 1, "reachKind": "unreached"})
    );
}

#[test]
fn unreached_says_when_there_are_no_commands_or_no_test_roots() {
    // no test list: what only a test would reach cannot be told apart
    let items = only(&reach_atlas(true, false), SmellKind::Unreached);
    assert_eq!(targets(&items), ["orphan", "stray", "tested", "helper"]);
    for i in &items {
        assert!(
            i.reason.starts_with("commands=1, nowhereReach=unknown, "),
            "{}",
            i.reason
        );
        assert_eq!(i.metrics["reachKind"], json!("unknown"));
    }
    // no commands: everything outside the library trait and the test is unreached, and the
    // reason shows why
    let items = only(&reach_atlas(false, true), SmellKind::Unreached);
    assert_eq!(targets(&items), ["orphan", "stray", "main", "used"]);
    for i in &items {
        assert!(
            i.reason.starts_with("commands=0, nowhereReach=unreached, "),
            "{}",
            i.reason
        );
        assert_eq!(i.metrics["commandCount"], json!(0));
    }
}

fn sym(symbol: &str, kind: RefKind) -> RefSymbol {
    RefSymbol {
        symbol: format!("c:@{symbol}"),
        name: symbol.into(),
        kind,
        file: "inc/globals.h".into(),
        line: 7,
    }
}

/// Symbols: 0 `g_shared` (one writer, one reader), 1 `g_const` (two readers), 2 `g_own` (one
/// function reads and writes it), 3 `g_hot` (three writers), 4 the field `S::f` (two writers).
fn globals_atlas() -> Atlas {
    let functions = (["w1", "w2", "w3", "r1"].iter())
        .map(|id| func(id, &format!("src/{id}.cpp"), json!({})))
        .collect();
    let top = json!({"couplings": [{"id": "pair", "label": "pair", "functions": ["w1", "w2"]}]});
    let mut a = atlas(functions, vec![], json!([]), top);
    let u = |sym, access| RefUse {
        sym,
        access,
        lines: vec![2],
    };
    a.refs = Some(RefIndex {
        symbols: vec![
            sym("g_shared", RefKind::Global),
            sym("g_const", RefKind::Global),
            sym("g_own", RefKind::Global),
            sym("g_hot", RefKind::Global),
            sym("S::f", RefKind::Field),
        ],
        by_fn: [
            ("gone", vec![u(0, 2), u(1, 2)]),
            ("r1", vec![u(0, 1), u(1, 1)]),
            ("w1", vec![u(0, 2), u(1, 1), u(2, 3), u(3, 3), u(4, 2)]),
            ("w2", vec![u(3, 2), u(4, 2)]),
            ("w3", vec![u(3, 2)]),
        ]
        .into_iter()
        .map(|(id, uses)| (id.to_string(), uses))
        .collect(),
    });
    a
}

#[test]
fn global_state_takes_written_globals_that_functions_share() {
    let a = globals_atlas();
    let items = only(&a, SmellKind::GlobalState);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score, i.reason.as_str()))
        .collect();
    // read-only globals, a global of one function, fields, functions outside the snapshot and
    // (with a reference index) couplings are left out
    assert_eq!(
        got,
        [
            ("c:@g_hot", HIGH, 18.0, "writers=3, readers=1, total=3"),
            ("c:@g_shared", MEDIUM, 7.0, "writers=1, readers=1, total=2"),
        ]
    );
    assert_eq!(
        items[0].metrics,
        json!({"source": "refs", "symbol": "c:@g_hot", "name": "g_hot", "readers": 1,
            "writers": 3, "total": 3, "writerSample": ["w1", "w2", "w3"]})
    );
    assert_eq!(
        (items[0].file.as_deref(), items[0].line),
        (Some("inc/globals.h"), Some(7))
    );
    // the same without a prepared index
    let engine = Engine::new(&a).expect("engine");
    let view = engine.view(0);
    let opts = SmellOptions {
        kind: Some(SmellKind::GlobalState),
        ..SmellOptions::default()
    };
    let unindexed = smells(&a, &view, &compute_static_metrics(&a, &view), None, &opts);
    assert_eq!(unindexed.items, items);
    // the scope takes the symbol's file or a referencing function's; the crate, a function's
    let scoped = |scope_prefix: Option<&str>, krate: Option<&str>| {
        let opts = SmellOptions {
            kind: Some(SmellKind::GlobalState),
            scope_prefix: scope_prefix.map(String::from),
            krate: krate.map(String::from),
        };
        run(&a, &opts).items
    };
    assert_eq!(
        targets(&scoped(Some("inc/"), None)),
        ["c:@g_hot", "c:@g_shared"]
    );
    assert_eq!(targets(&scoped(Some("src/w3"), None)), ["c:@g_hot"]);
    assert_eq!(targets(&scoped(Some("inc/"), Some("ui"))), [] as [&str; 0]);
}

#[test]
fn global_state_without_refs_falls_back_to_couplings_and_app_vars() {
    let functions = (["a", "b", "c"].iter())
        .map(|id| func(id, &format!("src/{id}.cpp"), json!({})))
        .collect();
    let top = json!({
        "couplings": [
            {"id": "cache", "label": "shared cache", "functions": ["a", "b", "c"]},
            {"id": "alone", "label": "alone", "functions": ["a"]},
        ],
        "surfaces": [
            {"kind": "app_var", "name": "verbose", "handlers": ["a", "b"]},
            {"kind": "app_var", "name": "quiet", "handlers": ["a"]},
            {"kind": "tcl_command", "name": "run", "handlers": ["a", "b"]},
        ],
    });
    let a = atlas(functions, vec![], json!([]), top);
    let items = only(&a, SmellKind::GlobalState);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score, i.reason.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("cache", MEDIUM, 3.0, "source=couplings, functions=3"),
            ("verbose", MEDIUM, 2.0, "source=app_var, functions=2"),
        ]
    );
    assert_eq!(
        items[0].metrics,
        json!({"source": "couplings", "name": "shared cache", "total": 3,
            "functions": ["a", "b", "c"]})
    );
    let scoped = SmellOptions {
        kind: Some(SmellKind::GlobalState),
        scope_prefix: Some("src/c".into()),
        ..SmellOptions::default()
    };
    assert_eq!(targets(&run(&a, &scoped).items), ["cache"]);
}

/// One smell of every kind but `global_state` in crate `core` under `src/`, and a long function
/// of crate `ui` under `ui/`.
fn mixed() -> Atlas {
    let mut functions = vec![
        func("god", "src/a/god.cpp", json!({"endLine": 260})),
        func(
            "ui_god",
            "ui/w/god.cpp",
            json!({"endLine": 150, "crate": "ui"}),
        ),
        func("back", "src/b/back.cpp", json!({})),
        func("dup1", "src/a/dup.cpp", json!({"hash": "D", "endLine": 20})),
        func("dup2", "src/b/dup.cpp", json!({"hash": "D", "endLine": 20})),
        func("hub", "src/a/hub.cpp", json!({})),
    ];
    let mut edges = vec![call("god", "back"), call("back", "god")];
    callers("hub", 15, 3, &mut functions, &mut edges);
    plain(functions, edges)
}

#[test]
fn nested_loop_takes_direct_calls_in_a_loop_to_functions_that_loop() {
    let looping = |id: &str| json!({"code": format!("void {id}() {{ for (;;) {{ step(); }} }}")});
    let functions = vec![
        func("outer", "src/a.cpp", json!({})),
        func("inner", "src/b.cpp", looping("inner")),
        // `--no-code` data: the depth was stored when the body was dropped
        func(
            "stripped",
            "src/b.cpp",
            json!({"code": "", "metrics": {"cyclomatic": 3, "maxNesting": 2, "params": 0,
                "loopDepth": 2}}),
        ),
        func("again", "src/b.cpp", json!({})),
        func("flat", "src/b.cpp", json!({})),
        func("virt", "src/b.cpp", looping("virt")),
        func("once", "src/c.cpp", json!({})),
    ];
    let at = |from: &str, to: &str, sites: Value| json!({"from": from, "to": to, "kind": "call", "sites": sites});
    let mut dynamic = at("outer", "virt", json!([{"line": 8, "loopDepth": 1}]));
    dynamic["kind"] = json!("dyn");
    dynamic["conf"] = json!("inferred");
    let edges = vec![
        at(
            "outer",
            "inner",
            json!([{"line": 3}, {"line": 5, "loopDepth": 1}]),
        ),
        at(
            "outer",
            "stripped",
            json!([{"line": 6, "loopDepth": 1}, {"line": 7, "loopDepth": 1}]),
        ),
        at("outer", "again", json!([{"line": 9, "loopDepth": 2}])),
        call("again", "again"),
        // the callee has no loop; the edge is a guess; the call is outside any loop
        at("outer", "flat", json!([{"line": 4, "loopDepth": 1}])),
        dynamic,
        at("once", "inner", json!([{"line": 2}])),
    ];
    let a = plain(functions, edges);
    let items = only(&a, SmellKind::NestedLoop);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score, i.line, &i.metrics))
        .collect();
    let metrics = |outer: u32, inner: u32, callee: &str, line: u32| {
        json!({"callerLoopDepth": outer, "calleeLoopDepth": inner, "callee": callee,
            "callLine": line})
    };
    assert_eq!(
        got,
        [
            ("outer", HIGH, 3.0, Some(6), &metrics(1, 2, "stripped", 6)),
            ("outer", HIGH, 3.0, Some(9), &metrics(2, 1, "again", 9)),
            ("outer", MEDIUM, 2.0, Some(5), &metrics(1, 1, "inner", 5)),
        ]
    );
    assert_eq!(
        items[2].reason,
        "outer at loop depth 1 calls inner, loop depth 1"
    );
    assert_eq!(items[2].file.as_deref(), Some("src/a.cpp"));
}

/// Function `id` of `file` whose `code` starts at `line`.
fn body(id: &str, file: &str, line: u32, code: &str) -> Value {
    func(id, file, json!({"line": line, "code": code}))
}

fn hot_ops(functions: Vec<Value>) -> Vec<SmellItem> {
    only(&plain(functions, vec![]), SmellKind::LoopHotOp)
}

#[test]
fn loop_hot_op_takes_rust_allocations_locks_and_io_inside_a_loop_only() {
    let work = "fn work(v: &[String], m: &Mutex<u32>) {
    let before = v.to_vec().clone();
    let s = String::new();
    for x in v {
        let a = x.clone();
        let g = m.lock().unwrap();
        let t = fs::read_to_string(x);
    }
    let f = File::open(\"p\");
}";
    let outside = "fn outside(m: &Mutex<u32>) {
    let a = format!(\"{}\", 1);
    let g = m.lock();
    for x in 0..3 { step(x); }
}";
    let items = hot_ops(vec![
        body("work", "src/a.rs", 10, work),
        body("outside", "src/a.rs", 30, outside),
        // not a language the scanner reads
        body("script", "tools/a.py", 1, work),
    ]);
    assert_eq!(targets(&items), ["work"]);
    let i = &items[0];
    assert_eq!((i.severity, i.score, i.line), (HIGH, 7.0, Some(14)));
    assert_eq!(
        i.reason,
        "loop depth 1 contains 3 hot ops (alloc: .clone; lock: .lock; io: fs::read_to_string)"
    );
    assert_eq!(
        i.metrics,
        json!({"maxLoopDepth": 1, "count": 3, "byKind": {"alloc": 1, "lock": 1, "io": 1},
            "ops": [{"kind": "alloc", "op": ".clone", "line": 14, "loopDepth": 1},
                {"kind": "lock", "op": ".lock", "line": 15, "loopDepth": 1},
                {"kind": "io", "op": "fs::read_to_string", "line": 16, "loopDepth": 1}]})
    );
    assert_eq!(
        (i.file.as_deref(), i.krate.as_deref()),
        (Some("src/a.rs"), Some("core"))
    );
}

#[test]
fn loop_hot_op_takes_c_calls_and_new_but_not_placement_new_or_renew() {
    let fill = "void fill(Pool *p) {
  char *pre = (char *)malloc(8);
  for (int i = 0; i < n; i++) {
    char *a = (char *)malloc(8);
    Foo *f = new Foo(a);
    Foo *g = new (buf) Foo(a);
    renew(p); p->renew(a); p->new_item(); x.lock_count();
    pthread_mutex_lock(&mu);
    FILE *fp = fopen(\"x\", \"r\");
  }
}";
    let items = hot_ops(vec![body("fill", "src/A.CPP", 1, fill)]);
    assert_eq!(targets(&items), ["fill"]);
    let i = &items[0];
    assert_eq!((i.severity, i.score, i.line), (HIGH, 8.0, Some(4)));
    assert_eq!(
        i.reason,
        "loop depth 1 contains 4 hot ops (alloc: malloc, new; lock: pthread_mutex_lock; io: fopen)"
    );
    assert_eq!(i.metrics["byKind"], json!({"alloc": 2, "lock": 1, "io": 1}));
    let lines: Vec<_> = (i.metrics["ops"].as_array().expect("ops").iter())
        .map(|o| (o["op"].as_str().expect("op"), o["line"].as_u64()))
        .collect();
    assert_eq!(
        lines,
        [
            ("malloc", Some(4)),
            ("new", Some(5)),
            ("pthread_mutex_lock", Some(8)),
            ("fopen", Some(9))
        ]
    );
}

#[test]
fn loop_hot_op_line_counts_the_lines_of_a_block_comment_before_the_loop() {
    let code = "void copy(const char *s) {
  /* one
     two malloc(
     three */
  const char *t = \"a\\
b\";
  while (more()) {
    p = strdup(s);
  }
}";
    let items = hot_ops(vec![body("copy", "src/a.c", 40, code)]);
    assert_eq!(targets(&items), ["copy"]);
    assert_eq!(
        (items[0].severity, items[0].score, items[0].line),
        (MEDIUM, 1.0, Some(47))
    );
    assert_eq!(
        items[0].reason,
        "loop depth 1 contains 1 hot op (alloc: strdup)"
    );
}

#[test]
fn loop_hot_op_leaves_out_a_rust_for_header() {
    let once = "fn once(v: &Vec<String>) {
    for x in v.clone() {
        step(x);
    }
}";
    // the inner header runs once for each pass of the outer loop
    let inner = "fn inner(v: &Vec<Vec<u8>>) {
    for a in v.clone() {
        for b in a.clone() {
            step(b);
        }
    }
}";
    let items = hot_ops(vec![
        body("once", "src/a.rs", 1, once),
        body("inner", "src/a.rs", 20, inner),
    ]);
    assert_eq!(targets(&items), ["inner"]);
    assert_eq!(
        items[0].metrics["ops"],
        json!([{"kind": "alloc", "op": ".clone", "line": 22, "loopDepth": 1}])
    );
}

#[test]
fn loop_hot_op_skips_comments_and_strings() {
    let rust = "fn quiet() {
    loop {
        // x.clone()
        let s = \"malloc( .clone( format!(\";
        /* m.lock()
           File::open(p) */
        step(s);
    }
}";
    let c = "void quiet_c() {
  while (1) {
    puts(\"malloc( new Foo\"); // fopen(
    /* new Foo */
  }
}";
    let items = hot_ops(vec![
        body("quiet", "src/a.rs", 1, rust),
        body("quiet_c", "src/a.cc", 1, c),
    ]);
    assert_eq!(targets(&items), [] as [&str; 0]);
}

#[test]
fn loop_hot_op_in_a_nested_loop_is_high() {
    let flat = "fn flat(v: &[u32]) {
    for x in v {
        out.push(x.to_string());
    }
}";
    let nested = "fn nested(v: &[Vec<u32>]) {
    for row in v {
        let label = String::new();
        while let Some(x) = row.next() {
            out.push(x.to_string());
        }
    }
}";
    // bodies without braces
    let single = "void single(int n) {
  for (int i = 0; i < n; i++)
    for (int j = 0; j < n; j++)
      grid[i][j] = new Cell;
}";
    let items = hot_ops(vec![
        body("flat", "src/a.rs", 1, flat),
        body("nested", "src/a.rs", 10, nested),
        body("single", "src/a.cpp", 1, single),
    ]);
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.score, i.line))
        .collect();
    assert_eq!(
        got,
        [
            ("nested", HIGH, 3.0, Some(14)),
            ("single", HIGH, 2.0, Some(4)),
            ("flat", MEDIUM, 1.0, Some(3)),
        ]
    );
    assert_eq!(
        items[0].reason,
        "loop depth 2 contains 2 hot ops (alloc: .to_string, String::new)"
    );
    assert_eq!(items[0].metrics["maxLoopDepth"], json!(2));
}

#[test]
fn counts_name_all_eight_kinds_and_items_come_most_severe_first() {
    let a = mixed();
    let all = run(&a, &SmellOptions::default());
    assert_eq!(all, run(&a, &SmellOptions::default()));
    assert_eq!(
        serde_json::to_value(&all.counts).expect("json"),
        json!({"duplicate": 1, "global_state": 0, "god_function": 2, "hub": 1,
            "loop_hot_op": 0, "module_cycle": 1, "nested_loop": 0, "unreached": 21})
    );
    assert_eq!(all.total, all.items.len());
    assert_eq!(all.total, 26);
    let rank = |i: &SmellItem| (i.severity, -i.score);
    assert!(all.items.windows(2).all(|w| rank(&w[0]) <= rank(&w[1])));
    let head: Vec<_> = (all.items.iter().take(5))
        .map(|i| (i.kind.as_str(), i.target.as_str(), i.severity))
        .collect();
    assert_eq!(
        head,
        [
            ("god_function", "god", HIGH),
            ("unreached", "god", MEDIUM),
            ("unreached", "ui_god", MEDIUM),
            ("duplicate", "hash:D", MEDIUM),
            ("module_cycle", "src/a <-> src/b", MEDIUM),
        ]
    );
    // the serialized item
    assert_eq!(
        serde_json::to_value(&all.items[0]).expect("json"),
        json!({"kind": "god_function", "severity": "high", "score": 2.283, "target": "god",
            "file": "src/a/god.cpp", "line": 1, "crate": "core",
            "reason": "lines=260, cyclomatic=1, maxNesting=0, fanOut=1",
            "metrics": {"lines": 260, "cyclomatic": 1, "maxNesting": 0, "params": 0,
                "fanIn": 1, "fanOut": 1}})
    );
}

#[test]
fn kind_scope_and_crate_narrow_the_answer() {
    let a = mixed();
    for kind in SmellKind::ALL {
        let opts = SmellOptions {
            kind: Some(kind),
            ..SmellOptions::default()
        };
        let r = run(&a, &opts);
        assert!(r.items.iter().all(|i| i.kind == kind), "{kind:?}");
        assert_eq!(r.counts.len(), 8);
        assert_eq!(r.counts[kind.as_str()], r.total);
    }
    let gods = |scope_prefix: Option<&str>, krate: Option<&str>| {
        let opts = SmellOptions {
            kind: Some(SmellKind::GodFunction),
            scope_prefix: scope_prefix.map(String::from),
            krate: krate.map(String::from),
        };
        run(&a, &opts)
            .items
            .iter()
            .map(|i| i.target.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(gods(None, None), ["god", "ui_god"]);
    assert_eq!(gods(Some("ui/"), None), ["ui_god"]);
    assert_eq!(gods(Some("./src\\a"), None), ["god"]);
    assert_eq!(gods(None, Some("ui")), ["ui_god"]);
    assert_eq!(gods(Some("src/"), Some("ui")), [] as [&str; 0]);
    // a hub's callers of crate `ui` do not make the hub one of crate `ui`
    let ui = SmellOptions {
        krate: Some("ui".into()),
        ..SmellOptions::default()
    };
    let r = run(&a, &ui);
    assert_eq!(r.counts["hub"], 0);
    assert!(r.items.iter().all(|i| i.krate.as_deref() == Some("ui")));
}
