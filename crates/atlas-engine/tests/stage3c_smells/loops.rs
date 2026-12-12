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
