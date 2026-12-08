//! Static metrics (lines, cyclomatic, nesting, parameters, fan-in/out) and hotspot ranking (C9)
//! over small hand-made atlases.

use atlas_engine::{
    Engine, HotspotOptions, HotspotSort, HotspotWeights, HotspotsResult, METRICS_SCHEMA,
    MetricsSidecar, StaticMetrics, StaticMetricsIndex, compute_static_metrics, hotspots,
};
use atlas_model::Atlas;
use serde_json::{Value, json};

/// Function `id` of crate `core` in `src/<id>.cpp` at line 1, symbol `usr:<id>`; `extra` replaces
/// fields.
fn func(id: &str, code: &str, extra: Value) -> Value {
    let mut f = json!({"id": id, "symbol": format!("usr:{id}"), "crate": "core", "name": id,
        "file": format!("src/{id}.cpp"), "line": 1, "code": code, "hash": "h"});
    for (k, v) in extra.as_object().unwrap() {
        f[k] = v.clone();
    }
    f
}

fn call(from: &str, to: &str) -> Value {
    json!({"from": from, "to": to, "kind": "call"})
}

fn atlas(functions: Vec<Value>, edges: Vec<Value>) -> Atlas {
    Atlas::from_value(json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "t"},
        "crates": [{"id": "core", "name": "core"}, {"id": "ui", "name": "ui"}],
        "base": {"commit": {"sha": "c0"}, "functions": functions, "edges": edges, "commands": []},
    }))
    .unwrap()
}

fn static_metrics(a: &Atlas) -> StaticMetricsIndex {
    compute_static_metrics(a, &Engine::new(a).unwrap().view(0))
}

fn rank(a: &Atlas, sidecar: Option<&MetricsSidecar>, opts: &HotspotOptions) -> HotspotsResult {
    let engine = Engine::new(a).unwrap();
    let view = engine.view(0);
    hotspots(a, &view, &compute_static_metrics(a, &view), sidecar, opts)
}

fn ids(r: &HotspotsResult) -> Vec<String> {
    r.rows.iter().map(|row| row.id.clone()).collect()
}

fn scores(r: &HotspotsResult) -> Vec<f64> {
    r.rows.iter().map(|row| row.score).collect()
}

/// `big` calls `mid` and `leaf`, and `mid` calls `leaf`; complexity and size shrink down the chain.
fn trio() -> Atlas {
    let big = "void big() { if (a) { if (b) { if (c) {} } } }";
    atlas(
        vec![
            func("big", big, json!({"endLine": 40})),
            func(
                "mid",
                "void mid() { if (a) {} }",
                json!({"endLine": 20, "file": "src\\mid.cpp"}),
            ),
            func("leaf", "void leaf() {}", json!({"endLine": 8})),
        ],
        vec![call("big", "mid"), call("big", "leaf"), call("mid", "leaf")],
    )
}

/// Profile: `mid` by id, `leaf` by symbol. History: `big` (with OWNERS) and `mid`.
fn sidecar() -> MetricsSidecar {
    let doc = json!({
        "schema": METRICS_SCHEMA,
        "profile": {"mid": {"selfPct": 30.0}, "usr:leaf": {"selfPct": 60.0, "samples": 600}},
        "history": {
            "src/big.cpp": {"commits": 10, "authors": 3, "owners": ["alice", "bob"]},
            "src/mid.cpp": {"commits": 5},
        },
    });
    MetricsSidecar::from_json(&doc.to_string()).unwrap()
}

fn weights(complexity: f64, fan_in: f64, fan_out: f64, churn: f64, profile: f64) -> HotspotWeights {
    HotspotWeights {
        complexity,
        fan_in,
        fan_out,
        churn,
        profile,
    }
}

#[test]
fn comments_and_literals_are_not_counted() {
    let cpp = r#"int strip_cpp(const char* s, int n) {
    // if (a && b) while for /* not a block comment
    /* case x: y || z ? w : v; catch { */
    const char* t = "for (;;) { if (x && y) } \" while {";
    auto r = R"x(a)" if (b) { "c)x";
    char q = '?', e = '\'', o = '{', d = '"', z = '\x1b';
    if (n > 0 && s) { return n; }
    return 0;
}"#;
    let rust = r##"fn pick<'a>(x: &'a str, y: &'static str, c: char) -> &'a str {
    let raw = r#"a" if b { "c"#;
    let byte = b'?';
    'outer: loop {
        if c == '?' || c == '\'' {
            break 'outer;
        }
    }
    x
}"##;
    let a = atlas(
        vec![
            func("strip_cpp", cpp, json!({})),
            func("pick", rust, json!({})),
        ],
        vec![],
    );
    let m = static_metrics(&a);
    let got = |id: &str| {
        let x = m.by_id[id];
        (x.cyclomatic, x.max_nesting, x.params)
    };
    // only the last `if` and its `&&` count; the raw string hides a `)"` before its end
    assert_eq!(got("strip_cpp"), (3, 1, 2));
    // `if` and `||`; lifetimes and the loop label open no char literal
    assert_eq!(got("pick"), (3, 2, 3));
}

#[test]
fn nesting_and_parameter_lists() {
    // (name, code, params, max_nesting, cyclomatic)
    let cases = [
        ("empty", "void empty() {}", 0, 0, 1),
        (
            "coalesce",
            "int coalesce(int* p) { return p ?? q ? 1 : 0; }",
            1,
            0,
            3,
        ),
        (
            "voided",
            "int voided(void) {\n  if (a) {\n    while (b) {\n      for (;;) { c(); }\n    }\n  } \
             else if (d) {}\n  return e ? 1 : 2;\n}",
            0,
            3,
            6,
        ),
        (
            "templated",
            "void templated(std::map<int, std::string> m, int x) {}",
            2,
            0,
            1,
        ),
        (
            "Cmp::operator()",
            "bool Cmp::operator()(int a, int b) const { return a < b; }",
            2,
            0,
            1,
        ),
        (
            "Rows::trailing",
            "pub fn trailing(\n    a: u32,\n    b: Vec<(u8, u8)>,\n) -> Option<u32> {\n    None\n}",
            2,
            0,
            1,
        ),
        (
            "Foo::Foo",
            "Foo::Foo(int a, int b) : x_{a}, y_(b) {}",
            2,
            0,
            1,
        ),
        ("Foo::~Foo", "Foo::~Foo() noexcept(true) {}", 0, 0, 1),
        (
            "braced",
            "void braced(std::vector<int> v = {1, 2}, int n) {}",
            2,
            0,
            1,
        ),
        // no name in the code: the list after the captures
        (
            "lambda",
            "[x = f(1)](int a, int b) { return a + b; }",
            2,
            0,
            1,
        ),
        (
            "apply",
            "fn apply<F: Fn(u32) -> u32>(f: F, x: u32) -> u32 {\n    f(x)\n}",
            2,
            0,
            1,
        ),
        (
            "mod.Handler.handle",
            "def handle(self, a, b=(1, 2), *args):\n    return a",
            4,
            0,
            1,
        ),
        (
            "LruCache<std::string, std::shared_ptr<Entry>>::get(const std::string &)",
            "V LruCache<K, V>::get(const K &key) {\n  return map_.at(key);\n}",
            1,
            0,
            1,
        ),
    ];
    let functions = (cases.iter().enumerate())
        .map(|(i, (name, code, ..))| func(&format!("f{i}"), code, json!({"name": name})))
        .collect();
    let m = static_metrics(&atlas(functions, vec![]));
    for (i, &(name, _, params, nesting, cyclomatic)) in cases.iter().enumerate() {
        let got = m.by_id[&format!("f{i}")];
        let got = (got.params, got.max_nesting, got.cyclomatic);
        assert_eq!(got, (params, nesting, cyclomatic), "{name}");
    }
}

#[test]
fn loop_depth_counts_nested_loop_statements() {
    // (what, code, loop_depth)
    let cases = [
        (
            "rust for, while let and loop, then a second for",
            "fn f(xs: &[u32]) {\n    for x in xs {\n        while let Some(y) = it.next() {\n            \
             loop {\n                break;\n            }\n        }\n    }\n    for z in zs {}\n}",
            3,
        ),
        (
            "the while that closes a do block is no loop of the if after it",
            "void f() {\n  do {\n    step();\n  } while (more());\n  if (x) {\n    y();\n  }\n}",
            1,
        ),
        (
            "a for without braces ends at its statement",
            "void f() {\n  for (int i = 0; i < n; i++) a(i);\n  if (x) {\n    b();\n  }\n}",
            1,
        ),
        (
            "two fors without braces",
            "void f() {\n  for (int i = 0; i < n; i++)\n    for (int j = 0; j < n; j++) a(i, j);\n}",
            2,
        ),
        (
            "a C variable named loop",
            "void f(uv_loop_t* loop) {\n  uv_run(loop);\n  if (loop) {\n    stop(loop);\n  }\n}",
            0,
        ),
        (
            "for<'a> in a where clause",
            "fn f<F>(g: F)\nwhere\n    F: for<'a> Fn(&'a str),\n{\n    if on {\n        g(\"x\");\n    }\n}",
            0,
        ),
        (
            "a closure block in the loop header",
            "fn f() {\n    for x in xs.iter().filter(|x| { x.ok() }) {\n        g(x);\n    }\n}",
            1,
        ),
        (
            "a range for with a lambda in its header, around a while",
            "void f() {\n  for (auto& x : pick([] { return 1; })) {\n    while (x.next()) {\n      \
             g(x);\n    }\n  }\n}",
            2,
        ),
        (
            "python has no braced body: its dict is no loop",
            "def f(xs):\n    for x in xs:\n        d = {\"a\": x}\n    return d",
            0,
        ),
    ];
    let functions = (cases.iter().enumerate())
        .map(|(i, (_, code, _))| func(&format!("f{i}"), code, json!({"name": "f"})))
        .collect();
    let m = static_metrics(&atlas(functions, vec![]));
    for (i, &(what, _, loop_depth)) in cases.iter().enumerate() {
        assert_eq!(m.by_id[&format!("f{i}")].loop_depth, loop_depth, "{what}");
    }
}

#[test]
fn lines_come_from_end_line_or_the_code() {
    let a = atlas(
        vec![
            func("spanned", "x", json!({"line": 10, "endLine": 14})),
            func("inverted", "a\nb", json!({"line": 10, "endLine": 3})),
            func("counted", "a\nb\nc\n", json!({})),
            func("blank", "", json!({})),
        ],
        vec![],
    );
    let m = static_metrics(&a);
    let lines: Vec<u32> = (["spanned", "inverted", "counted", "blank"].iter())
        .map(|&id| m.by_id[id].lines)
        .collect();
    assert_eq!(lines, [5, 2, 3, 1]);
}

#[test]
fn fan_in_and_fan_out_count_the_edges() {
    let names = ["a", "b", "c", "d"];
    let inferred = json!({"from": "d", "to": "c", "kind": "dyn", "conf": "inferred"});
    let a = atlas(
        names.map(|id| func(id, "", json!({}))).to_vec(),
        vec![call("a", "b"), call("a", "c"), call("b", "c"), inferred],
    );
    let m = static_metrics(&a);
    let fans: Vec<(u32, u32)> = (names.iter())
        .map(|&id| (m.by_id[id].fan_in, m.by_id[id].fan_out))
        .collect();
    assert_eq!(fans, [(0, 2), (1, 1), (3, 0), (0, 1)]);
}

#[test]
fn static_only_scores_spread_the_weights_over_static_signals() {
    let r = rank(&trio(), None, &HotspotOptions::default());
    assert!(!r.has_profile && !r.has_history);
    assert_eq!(r.history_granularity, None);
    assert_eq!(r.total_candidates, 3);
    assert_eq!(ids(&r), ["big", "mid", "leaf"]);
    assert_eq!(scores(&r), [64.29, 48.21, 43.43]);
    let big = &r.rows[0];
    let expected = StaticMetrics {
        lines: 40,
        cyclomatic: 4,
        max_nesting: 3,
        params: 0,
        loop_depth: 0,
        fan_in: 0,
        fan_out: 2,
    };
    assert_eq!(big.metrics, expected);
    // churn and profile have no data: the other three weights are scaled to sum to 1
    let factors: Vec<_> = (big.factors.iter())
        .map(|f| (f.name.as_str(), f.normalized, f.weight, f.contribution))
        .collect();
    assert_eq!(
        factors,
        [
            ("complexity", 1.0, 0.4286, 42.86),
            ("fan_in", 0.0, 0.3571, 0.0),
            ("fan_out", 1.0, 0.2143, 21.43),
        ]
    );
    assert!(big.profile.is_none() && big.history.is_none() && big.owners.is_empty());
}

#[test]
fn sidecar_adds_churn_profile_and_owners() {
    let r = rank(&trio(), Some(&sidecar()), &HotspotOptions::default());
    assert!(r.has_profile && r.has_history);
    // the sidecar names no granularity: history is per file
    assert_eq!(r.history_granularity.as_deref(), Some("file"));
    assert_eq!(ids(&r), ["big", "mid", "leaf"]);
    assert_eq!(scores(&r), [60.0, 48.75, 45.4]);
    let [big, mid, leaf] = &r.rows[..] else {
        panic!("three rows");
    };
    assert_eq!(big.owners, ["alice", "bob"]);
    assert_eq!(big.history.as_ref().map(|h| h.commits), Some(10));
    let names: Vec<&str> = big.factors.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        ["complexity", "fan_in", "fan_out", "churn", "profile"]
    );
    // `src\mid.cpp` finds `src/mid.cpp`; `leaf`'s profile is keyed by its symbol
    assert_eq!(mid.history.as_ref().map(|h| h.commits), Some(5));
    assert_eq!(mid.profile.as_ref().map(|p| p.self_pct), Some(30.0));
    assert_eq!(leaf.profile.as_ref().and_then(|p| p.samples), Some(600));
    assert!(leaf.history.is_none() && leaf.owners.is_empty());

    // a profile alone: churn's weight is spread over the rest, and the profile lifts `leaf`
    let doc = json!({"schema": METRICS_SCHEMA, "profile": {"leaf": {"selfPct": 5.0}}});
    let profile_only = MetricsSidecar::from_json(&doc.to_string()).unwrap();
    let r = rank(&trio(), Some(&profile_only), &HotspotOptions::default());
    assert!(r.has_profile && !r.has_history && r.history_granularity.is_none());
    assert_eq!(ids(&r), ["leaf", "big", "mid"]);
    assert_eq!(scores(&r), [53.41, 52.94, 39.71]);
}

#[test]
fn filters_by_scope_crate_and_min_lines() {
    let a = atlas(
        vec![
            func(
                "db_get",
                "void db_get() {}",
                json!({"file": "src/db/get.cpp", "endLine": 30}),
            ),
            func(
                "db_put",
                "void db_put() {}",
                json!({"file": "src\\db\\put.cpp", "endLine": 5}),
            ),
            func(
                "dbx",
                "void dbx() {}",
                json!({"file": "src/dbx/x.cpp", "endLine": 10}),
            ),
            func(
                "ui_draw",
                "void ui_draw() {}",
                json!({"file": "./src/ui/draw.cpp", "crate": "ui", "endLine": 50}),
            ),
        ],
        vec![],
    );
    let run = |scope: Option<&str>, krate: Option<&str>, min_lines: Option<u32>| {
        let opts = HotspotOptions {
            scope_prefix: scope.map(Into::into),
            krate: krate.map(Into::into),
            min_lines,
            ..HotspotOptions::default()
        };
        let r = rank(&a, None, &opts);
        assert_eq!(r.total_candidates, r.rows.len());
        r
    };
    let sorted = |r: HotspotsResult| {
        let mut ids = ids(&r);
        ids.sort();
        ids
    };
    assert_eq!(
        sorted(run(Some("./src\\db/"), None, None)),
        ["db_get", "db_put"]
    );
    assert_eq!(sorted(run(Some("src/ui"), None, None)), ["ui_draw"]);
    assert_eq!(sorted(run(None, Some("ui"), None)), ["ui_draw"]);
    assert_eq!(
        sorted(run(None, None, Some(10))),
        ["db_get", "dbx", "ui_draw"]
    );
    assert_eq!(
        sorted(run(Some("src/db/"), Some("core"), Some(10))),
        ["db_get"]
    );
    assert!(run(None, Some("nope"), None).rows.is_empty());
    // signals are scaled within the candidates: `db_get` has the most lines among them
    let r = run(Some("src/db/"), None, None);
    assert_eq!(ids(&r), ["db_get", "db_put"]);
    assert_eq!(r.rows[0].factors[0].normalized, 0.75);
}

#[test]
fn weights_are_clamped_and_renormalized() {
    let a = trio();
    let with = |weights| {
        rank(
            &a,
            None,
            &HotspotOptions {
                weights,
                ..HotspotOptions::default()
            },
        )
    };
    let r = with(weights(0.0, 2.0, 0.0, 0.0, 0.0));
    assert_eq!(ids(&r), ["leaf", "mid", "big"]);
    assert_eq!(scores(&r), [100.0, 50.0, 0.0]);
    let f = &r.rows[0].factors;
    assert_eq!((f.len(), f[0].name.as_str()), (1, "fan_in"));
    assert_eq!((f[0].weight, f[0].contribution), (1.0, 100.0));
    // infinite, negative and NaN weights count as 0, and there is no history to weigh churn
    let r = with(weights(f64::INFINITY, -2.0, 3.0, 5.0, f64::NAN));
    assert_eq!(ids(&r), ["big", "mid", "leaf"]);
    assert_eq!(scores(&r), [100.0, 50.0, 0.0]);
    assert!(
        r.rows
            .iter()
            .all(|row| row.factors.len() == 1 && row.factors[0].name == "fan_out")
    );
    // nothing weighted: every score is 0 and the ids decide
    let r = with(weights(0.0, 0.0, 0.0, 0.0, 0.0));
    assert_eq!(ids(&r), ["big", "leaf", "mid"]);
    assert_eq!(scores(&r), [0.0; 3]);
    assert!(r.rows.iter().all(|row| row.factors.is_empty()));
}

#[test]
fn sort_modes_rank_by_their_signal() {
    use HotspotSort::*;
    let (a, s) = (trio(), sidecar());
    let order = |weights, sort_by| {
        let opts = HotspotOptions {
            weights,
            sort_by,
            ..HotspotOptions::default()
        };
        ids(&rank(&a, Some(&s), &opts))
    };
    // scores put leaf, mid, big first; each mode below reverses that
    let by_fan_in = weights(0.0, 1.0, 0.0, 0.0, 0.0);
    assert_eq!(order(by_fan_in, Score), ["leaf", "mid", "big"]);
    for sort_by in [Complexity, FanOut, Churn, Lines] {
        assert_eq!(
            order(by_fan_in, sort_by),
            ["big", "mid", "leaf"],
            "{sort_by:?}"
        );
    }
    let by_fan_out = weights(0.0, 0.0, 1.0, 0.0, 0.0);
    assert_eq!(order(by_fan_out, Score), ["big", "mid", "leaf"]);
    for sort_by in [FanIn, Profile] {
        assert_eq!(
            order(by_fan_out, sort_by),
            ["leaf", "mid", "big"],
            "{sort_by:?}"
        );
    }
}

#[test]
fn ties_go_to_the_higher_score_then_the_lower_id() {
    use HotspotSort::*;
    // snapshot order b, c, a; only `c` branches
    let a = atlas(
        vec![
            func("b", "void b() {}", json!({})),
            func("c", "void c() { if (x) {} }", json!({})),
            func("a", "void a() {}", json!({})),
        ],
        vec![],
    );
    for sort_by in [Score, Complexity, FanIn, FanOut, Churn, Profile, Lines] {
        let opts = HotspotOptions {
            sort_by,
            ..HotspotOptions::default()
        };
        assert_eq!(ids(&rank(&a, None, &opts)), ["c", "a", "b"], "{sort_by:?}");
    }
}

#[test]
fn functions_missing_from_the_index_are_measured_on_the_fly() {
    let a = trio();
    let engine = Engine::new(&a).unwrap();
    let view = engine.view(0);
    let empty = StaticMetricsIndex::default();
    let r = hotspots(&a, &view, &empty, None, &HotspotOptions::default());
    assert_eq!(r.total_candidates, 3);
    let big = r.rows.iter().find(|row| row.id == "big").unwrap();
    // the code is read again; the edges are not
    let expected = StaticMetrics {
        lines: 40,
        cyclomatic: 4,
        max_nesting: 3,
        params: 0,
        loop_depth: 0,
        fan_in: 0,
        fan_out: 0,
    };
    assert_eq!(big.metrics, expected);
}
