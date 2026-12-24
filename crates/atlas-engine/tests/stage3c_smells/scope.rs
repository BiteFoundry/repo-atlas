use super::*;

use pretty_assertions::assert_eq;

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
fn only_commandless_libraries_skip_unreached() {
    let mut a = mixed();
    assert!(a.base.commands.is_empty());
    let counts = |a: &Atlas| run(a, &SmellOptions::default()).counts;
    let mut expected = counts(&a);
    a.repo.library = Some(false);
    assert_eq!(counts(&a), expected);
    a.repo.library = Some(true);
    assert_eq!(expected.insert("unreached".into(), 0), Some(21));
    assert_eq!(counts(&a), expected);

    let mut with_commands = reach_atlas(true, true);
    with_commands.repo.library = Some(true);
    assert_eq!(counts(&with_commands)["unreached"], 2);
}

#[test]
fn counts_name_all_nine_kinds_and_items_come_most_severe_first() {
    let a = mixed();
    let all = run(&a, &SmellOptions::default());
    assert_eq!(all, run(&a, &SmellOptions::default()));
    assert_eq!(
        serde_json::to_value(&all.counts).expect("json"),
        json!({"duplicate": 1, "global_state": 0, "god_function": 2, "hub": 1,
            "loop_hot_op": 0, "module_cycle": 1, "nested_loop": 0, "redundant_call": 0, "unreached": 21})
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
        assert_eq!(r.counts.len(), 9);
        assert_eq!(SmellKind::parse(kind.as_str()), Some(kind));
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
