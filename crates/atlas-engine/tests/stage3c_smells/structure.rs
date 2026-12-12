use super::*;

use pretty_assertions::assert_eq;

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
