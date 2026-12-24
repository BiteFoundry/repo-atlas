use super::*;

use pretty_assertions::assert_eq;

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

/// The redundant calls of `caller` (at line 10 of `file`), which calls each of `callees` directly.
fn redundant(file: &str, caller: &str, callees: &[(&str, Value)]) -> Vec<SmellItem> {
    let mut functions = vec![body("caller", file, 10, caller)];
    functions.extend(callees.iter().map(|(id, f)| func(id, file, f.clone())));
    let edges = callees.iter().map(|(id, _)| call("caller", id)).collect();
    only(&plain(functions, edges), SmellKind::RedundantCall)
}

fn declared(signature: &str) -> Value {
    json!({"code": "", "signature": signature, "endLine": 30})
}

#[test]
fn redundant_call_takes_a_repeated_call_and_a_dropped_value() {
    let caller = "int caller(int x) {
  int a = cost(x, 3);
  int b = cost(x, 3);
  refresh(a);
  return a + b;
}";
    let refresh = "int refresh(int a) { while (a) a--; return a; }";
    let items = redundant(
        "src/a.cpp",
        caller,
        &[
            (
                "cost",
                json!({"code": "int cost(int x, int k) { return x * k; }"}),
            ),
            ("refresh", json!({"code": refresh})),
        ],
    );
    let got: Vec<_> = (items.iter())
        .map(|i| (i.target.as_str(), i.severity, i.line, &i.metrics))
        .collect();
    assert_eq!(
        got,
        [
            (
                "caller",
                LOW,
                Some(13),
                &json!({"callee": "refresh", "calleeLines": 1, "calleeLoopDepth": 1,
                    "repeatedLines": [], "discardedLines": [13]})
            ),
            (
                "caller",
                LOW,
                Some(12),
                &json!({"callee": "cost", "calleeLines": 1, "calleeLoopDepth": 0,
                    "repeatedLines": [11, 12], "discardedLines": []})
            ),
        ]
    );
    for i in &items {
        assert!(i.reason.starts_with("heuristic: "), "{}", i.reason);
        assert!(i.reason.contains("side effects"), "{}", i.reason);
    }
}

#[test]
fn redundant_call_reads_the_declaration_of_a_stripped_callee_but_no_stripped_caller() {
    let caller = "int caller(int x) { return cost(x) + cost(x); }";
    let sig = declared("int cost(int x)");
    let items = redundant("src/a.cpp", caller, &[("cost", sig.clone())]);
    assert_eq!(targets(&items), ["caller"]);
    assert_eq!(items[0].severity, MEDIUM);
    // the signature is read before the code, and without either nothing is known
    let void = json!({"signature": "void cost(int x)", "code": "int cost(int x) {}"});
    let bare = json!({"code": "", "endLine": 30});
    for callee in [void, bare] {
        assert!(redundant("src/a.cpp", caller, &[("cost", callee)]).is_empty());
    }
    assert!(redundant("src/a.cpp", "", &[("cost", sig)]).is_empty());
}

#[test]
fn redundant_call_needs_a_returned_type() {
    let cpp = "int caller(int x) { cost(x); cost(x); return 0; }";
    let rust = "fn caller(x: u32) { cost(x); cost(x); }";
    let found = |file: &str, name: &str, sig: &str| {
        let mut callee = declared(sig);
        callee["name"] = json!(name);
        let caller = if file.ends_with(".rs") { rust } else { cpp };
        !redundant(file, caller, &[("cost", callee)]).is_empty()
    };
    for sig in [
        "int cost(int x)",
        "static inline const std::vector<int> &ns::cost(int x)",
        "void *cost(int x)",
        "[[nodiscard]] bool cost(int x)",
        "auto cost(int x) -> int",
        "template <class T> T cost(T x)",
        "template <class T = void> int cost(T x)",
        "template <> int *C<void>::cost(int x)",
        "std::function<void()> cost(int x)",
    ] {
        assert!(found("src/a.cpp", "cost", sig), "{sig}");
    }
    for sig in [
        "void cost(int x)",
        "static inline void cost(int x)",
        "virtual void S::cost(int x) const",
        "constexpr void cost(int x)",
        "API void cost(int x)",
        "template<> void C<int*>::cost(int x)",
        "template <> void ns::C<std::pair<int *, T *>>::cost(int x)",
        "template <> void cost<int *>(int x)",
        "auto cost(int x) -> void",
        "auto cost(int x)",
        "explicit cost(int x)",
        "cost(int x)",
        "COST_IMPL",
    ] {
        assert!(!found("src/a.cpp", "cost", sig), "{sig}");
    }
    assert!(!found("src/a.cpp", "cost::cost", "API cost::cost(int x)"));
    assert!(!found("src/a.cpp", "cost::~cost", "API cost::~cost()"));
    for sig in [
        "fn cost(x: u32) -> u32",
        "pub fn cost<F: Fn(u32) -> u32>(x: F) -> Result<(), E>",
        "fn cost(x: u32) -> ( (), u32)",
    ] {
        assert!(found("src/a.rs", "cost", sig), "{sig}");
    }
    for sig in [
        "fn cost(x: u32)",
        "fn cost(x: u32) -> ()",
        "fn cost(x: i32) -> ( )",
        "fn cost(x: i32) -> (/* unit */)",
        "fn cost(x: u32) -> !",
        "fn cost(x: u32) -> Self",
        "fn cost(x: impl Fn(u32) -> u32)",
    ] {
        assert!(!found("src/a.rs", "cost", sig), "{sig}");
    }
    assert!(!found("tools/a.py", "cost", "int cost(int x)"));
}

/// The lines of the edge's calls, and a scope written at a call, tell another function of the name
/// apart.
#[test]
fn redundant_call_counts_only_the_calls_of_the_callee() {
    let found = |lines: &[u32], body: &str| {
        let code = format!("int caller(int x) {{\n{body}\nreturn 0; }}");
        let mut cost = declared("int cost(int x)");
        cost["name"] = json!("cost");
        let functions = vec![
            body_of("caller", &code),
            func("app::cost", "src/a.cpp", cost),
        ];
        let mut edge = call("caller", "app::cost");
        if !lines.is_empty() {
            let sites: Vec<_> = lines.iter().map(|l| json!({"line": l})).collect();
            edge["sites"] = json!(sites);
        }
        let items = only(&plain(functions, vec![edge]), SmellKind::RedundantCall);
        items.first().map(|i| i.metrics["repeatedLines"].clone())
    };
    let other = "a = cost(x);\nb = other::cost(x);\nc = other::cost(x);";
    assert_eq!(found(&[2], other), None);
    assert_eq!(found(&[], other), None);
    // on the line of a call of the callee, too
    let one_line = "a = cost(x); b = other::cost(x); c = other::cost(x);";
    assert_eq!(found(&[2], one_line), None);
    // calls the edge does not list
    let same = "a = cost(x);\nb = cost(x);\nc = cost(x);";
    assert_eq!(found(&[2], same), None);
    assert_eq!(found(&[2, 4], same), Some(json!([2, 4])));
    assert_eq!(found(&[], same), Some(json!([2, 3, 4])));
    let scoped = "a = app::cost(x);\nb = app::cost(x);\nc = ::app::cost(x);";
    assert_eq!(found(&[2, 3], scoped), Some(json!([2, 3])));
}

/// Another call of the name on the same line or around the callee's own is not one of the callee.
#[test]
fn redundant_call_is_at_the_column_of_its_site_not_around_or_beside_it() {
    let found = |sites: Value, body: &str| {
        let code = format!("int caller(int x, Obj &obj) {{\n{body}\nreturn 0; }}");
        let named = |id: &str, name: &str| {
            let mut f = declared("int cost(int x)");
            f["name"] = json!(name);
            func(id, "src/a.cpp", f)
        };
        let functions = vec![
            body_of("caller", &code),
            named("app::cost", "cost"),
            named("app::load", "load"),
        ];
        let mut edges = Vec::new();
        for (id, sites) in sites.as_object().expect("sites by callee") {
            let mut edge = call("caller", id);
            edge["sites"] = sites.clone();
            edges.push(edge);
        }
        let items = only(&plain(functions, edges), SmellKind::RedundantCall);
        (items.iter())
            .map(|i| {
                (
                    i.metrics["callee"].clone(),
                    i.metrics["discardedLines"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let cost = |sites: Value| json!({"app::cost": sites});
    let hit = |lines: Value| vec![(json!("app::cost"), lines)];

    let around = "obj.cost(\n app::cost(x)\n);";
    let beside = "int a = app::cost(x); obj.cost(x);";
    for (sites, body) in [
        (json!([{"line": 3, "col": 2}]), around),
        (json!([{"line": 3}]), around),
        (json!([{"line": 2, "col": 9}]), beside),
        // the name's own column, as Rust sites have it
        (json!([{"line": 2, "col": 14}]), beside),
        (json!([{"line": 2, "col": 0}]), beside),
        (json!([{"line": 2}]), beside),
        // a call written by a macro
        (
            json!([{"line": 2, "col": 1}]),
            "M(obj.cost(x)); obj.cost(x);",
        ),
        // which of the two is not told
        (json!([{"line": 2}]), "app::cost(x); obj.cost(x);"),
        (json!([{"line": 2}]), "app::cost<int>(x); obj.cost(x);"),
        // without another site to anchor the indent, col 14 can be obj.cost at indent 9 or app::cost at 0
        (
            json!([{"line": 2, "col": 14}]),
            "obj.cost(x); app::cost(x);",
        ),
    ] {
        assert_eq!(found(cost(sites.clone()), body), [], "{sites} {body}");
    }
    for (sites, body) in [
        (json!([{"line": 2, "col": 1}]), "app::cost(x); obj.cost(x);"),
        (
            json!([{"line": 2, "col": 17}]),
            "other::cost(x); app::cost(x);",
        ),
        (json!([{"line": 2, "col": 6}]), "app::cost(x); obj.cost(x);"),
        (json!([{"line": 2}]), "app::cost(x);"),
    ] {
        assert_eq!(found(cost(sites), body), hit(json!([2])), "{body}");
    }

    // the code of a method lost its indent, here 4, and the sites did not
    let indented = |col: u32| {
        json!({"app::cost": [{"line": 2, "col": col}],
            "app::load": [{"line": 3, "col": 13}]})
    };
    let load = "\nint b = load(x);";
    assert_eq!(found(indented(13), &format!("{beside}{load}")), []);
    let first = format!("app::cost(x); obj.cost(x);{load}");
    assert_eq!(found(indented(5), &first), hit(json!([2])));
    // tied indent candidates (e.g. 0 vs 8) must never arbitrarily prefer 0
    for stripped in [0u32, 4, 8, 9] {
        let body = "    int a = cost(); obj.cost();";
        let sites = cost(json!([{"line": 2, "col": 13 + stripped}]));
        assert_eq!(found(sites, body), [], "stripped={stripped}");
    }
    // nothing else tells the indent: 1 puts the site on the first call, 8 on the second
    let close = "cost(x+cost(x));";
    assert_eq!(found(cost(json!([{"line": 2, "col": 9}])), close), []);
}

fn body_of(id: &str, code: &str) -> Value {
    body(id, "src/a.cpp", 1, code)
}

#[test]
fn redundant_call_skips_changed_arguments_other_branches_and_guessed_edges() {
    // short and without a loop: only a repeated call counts
    let cost = json!({"code": "int cost(int x) { return x; }"});
    let found = |body: &str| {
        let caller = format!("int caller(int x, int y) {{ {body} }}");
        !redundant("src/a.cpp", &caller, &[("cost", cost.clone())]).is_empty()
    };
    for body in [
        "a = cost(x); b = cost(x);",
        "while (y) { a = cost(x); if (a) { b = cost(x); } y--; }",
        "a = cost(\"k\"); b = cost(\"k\");",
        "a = ns::cost(x); y = 2; if (x == 3 && x <= y) g(); b = ns::cost(x);",
    ] {
        assert!(found(body), "{body}");
    }
    for body in [
        "a = cost(x); b = cost(y);",
        "a = cost(\"k\"); b = cost(\"m\");",
        "a = cost(x); x = 2; b = cost(x);",
        "a = cost(x); x += 2; b = cost(x);",
        "a = cost(x); x++; b = cost(x);",
        "a = cost(x); --x; b = cost(x);",
        "a = cost(x); set(&x); b = cost(x);",
        "a = cost(x); x.clear(); b = cost(x);",
        "x = cost(x); b = cost(x);",
        "for (int x : v) cost(x); for (int x : w) cost(x);",
        "if (y) { a = cost(x); } else { a = cost(x); }",
        "if (y) a = cost(x); else a = cost(x);",
        "if (y) return cost(x); g(); return cost(x);",
        "switch (y) { case 1: a = cost(x); break; case 2: a = cost(x); }",
        "a = y ? cost(x) : cost(x);",
        "a = cost(x + 1); b = cost(x + 1);",
        "a = cost(); b = cost();",
        "a = p->cost(x); b = p->cost(x);",
        "// cost(x); cost(x);",
        "(void)cost(x);",
    ] {
        assert!(!found(body), "{body}");
    }

    let caller = body(
        "caller",
        "src/a.cpp",
        1,
        "void caller(int x) { cost(x); cost(x); }",
    );
    let twin = |id: &str| {
        let mut f = declared("int cost(int x)");
        f["name"] = json!("cost");
        func(id, "src/a.cpp", f)
    };
    let functions = vec![caller, twin("cost"), twin("cost#2")];
    let of = |edges: Vec<Value>| only(&plain(functions.clone(), edges), SmellKind::RedundantCall);
    assert_eq!(of(vec![call("caller", "cost")]).len(), 1);
    let mut guessed = call("caller", "cost");
    guessed["conf"] = json!("inferred");
    assert!(of(vec![guessed]).is_empty());
    let mut dynamic = call("caller", "cost");
    dynamic["kind"] = json!("dyn");
    assert!(of(vec![dynamic]).is_empty());
    // the name may be either overload
    assert!(of(vec![call("caller", "cost"), call("caller", "cost#2")]).is_empty());
}
