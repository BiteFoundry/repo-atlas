//! `validate_atlas` against `validate` of the JSON the same records serialize to.

use super::{Report, validate, validate_atlas};
use crate::hash::body_hash;
use crate::schema::Atlas;
use serde_json::{Value, json};

/// Both validators on `a`: the same issues and stats, in the same order.
fn same(a: &Atlas) -> Report {
    let typed = validate_atlas(a);
    let raw = validate(&serde_json::to_value(a).expect("serializing an atlas"));
    let text = |r: &Report| serde_json::to_string_pretty(r).expect("serializing a report");
    pretty_assertions::assert_eq!(text(&typed), text(&raw));
    assert_eq!(typed, raw);
    typed
}

fn atlas(v: Value) -> Atlas {
    serde_json::from_value(v).expect("typed records")
}

fn codes(r: &Report) -> Vec<&str> {
    (r.errors.iter().chain(&r.warnings).chain(&r.infos))
        .map(|i| i.code)
        .collect()
}

fn func(id: &str) -> Value {
    let code = format!("fn {id}() {{}}");
    json!({"id": id, "symbol": format!("app::{id}"), "crate": "app", "name": id,
           "file": "src/a.rs", "line": 1, "summary": "s", "hash": body_hash(&code), "code": code})
}

fn edge(from: &str, to: &str) -> Value {
    json!({"from": from, "to": to, "kind": "call"})
}

fn cmd(id: &str, root: &str) -> Value {
    json!({"id": id, "group": "bin", "verb": "RUN", "label": id, "root": root, "reg": "src/a.rs:1"})
}

/// Every optional part filled in, with commits, call contexts, a state chart and a reference
/// index whose keys include array indexes: a valid atlas.
fn full() -> Value {
    let mut lib = func("fmt");
    lib["libTrait"] = json!("core::fmt::Display");
    let mut ctx_edge = edge("main", "b");
    ctx_edge["ctx"] = json!([{"to": "k"}]);
    ctx_edge["sites"] = json!([{"line": 2, "col": 3, "loopDepth": 1, "cond": "x"}]);
    let mut guarded = edge("b", "c");
    guarded["ctx"] = json!([{"from": "k", "to": "j"}]);
    json!({
        "schema": crate::SCHEMA,
        "repo": {"name": "t", "badge": "b", "example": false, "version": "1", "lang": "rust", "library": false},
        "index": {"features": ["x"], "allFeatures": false, "noDefaultFeatures": true},
        "snapshot": {"id": "P4:1", "label": "l", "toolVersion": "0"},
        "compileConfig": {"target": "x86", "stds": ["c++17"], "defines": ["A"], "defineSets": 1},
        "surfaces": [{"kind": "tcl_command", "name": "go", "handlers": ["main"], "reg": "a:1", "detail": "d"}],
        "refs": {"symbols": [{"symbol": "s", "name": "S", "kind": "field", "file": "a.h", "line": 1}],
                 "byFn": {"main": [{"sym": 0, "access": 3, "lines": [1, 2]}], "10": [{"sym": 0}], "9": [{"sym": 0}]}},
        "fileHashes": {"src/a.rs": "00"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {
            "testCoverage": [{"name": "app", "dir": ".", "deps": []}],
            "commit": {"sha": "s0", "title": "t", "pr": 1, "mergedAt": "2026"},
            "functions": [func("main"), func("b"), func("c"), lib],
            "edges": [ctx_edge, guarded],
            "commands": [cmd("bin:main", "main")],
            "tests": [{"name": "t0", "entry": ["main"]}],
        },
        "commits": [
            {"sha": "s1", "title": "one", "pr": 2, "mergedAt": "2026",
             "files": [{"path": "src/a.rs", "add": 1, "del": 0}],
             "delta": {
                "functions": {"added": [func("d")], "modified": [func("b")], "removed": []},
                "edges": {"added": [edge("b", "d")], "removed": [{"from": "b", "to": "c"}]},
                "commands": {"added": [cmd("bin:d", "d")], "removed": []},
                "tests": {"added": [{"name": "t1", "entry": ["d"], "since": "s1"}], "removed": []},
             }},
            {"sha": "s2", "title": "two", "delta": {"functions": {"removed": ["c"]}}},
            {"sha": "s3", "title": "three"},
        ],
        "tests": [{"id": "app::t0", "name": "t0", "crate": "app", "kind": "unit", "framework": "gtest",
                   "entry": ["main"], "deps": [{"id": "K", "kind": "const", "hash": "h"}],
                   "entryCtx": [{"entry": "main", "ctx": ["k"]}], "inputFiles": [], "unresolved": [], "since": "s0"}],
        "couplings": [{"id": "g", "label": "g", "functions": ["main", "c"], "note": "n"}],
        "policy": {"fullRunPaths": ["^Cargo\\.toml$"], "fullRunLabel": "all"},
        "ui": {"start": {"command": "bin:main", "function": "main"}, "samples": ["main"],
               "searchPlaceholder": "p", "catalogNote": "n"},
        "statechart": {
            "name": "sc", "variables": [{"name": "v", "maps": ["main"]}],
            "states": [{"id": "A", "label": "a", "init": true}, {"id": "B", "label": "b"}],
            "transitions": [{"from": "A", "to": "B", "action": "go"}],
            "actions": [{"name": "go", "functions": ["main"], "note": "n"}],
            "invariants": [{"name": "inv", "functions": ["c"], "tests": ["t0"]}],
            "bug": {"invariant": "inv", "states": ["A", "B"], "actions": ["go"]},
        },
    })
}

#[test]
fn a_full_valid_atlas_gives_the_same_clean_report() {
    let r = same(&atlas(full()));
    assert!(r.ok(), "{:?}", r.errors);
    assert_eq!(codes(&r), ["fn_library_called"]);
    let mut lib_only = full();
    lib_only["base"]["commands"] = json!([]);
    lib_only["repo"]["library"] = json!(true);
    lib_only["ui"] = json!({});
    same(&atlas(lib_only));
}

/// `refUse.access` above 7 is the field walk's one finding on typed records: in `Object.keys`
/// order, array-index keys first by value, then the others in map order.
#[test]
fn ref_access_over_7_in_js_key_order() {
    let mut d = full();
    let bad = json!([{"sym": 0, "access": 8}, {"sym": 3, "access": 255}]);
    d["refs"]["byFn"] = json!({"b": bad, "10": bad, "a": bad, "01": bad, "9": bad, "0": bad});
    let r = same(&atlas(d));
    let walked: Vec<&str> = (r.errors.iter())
        .filter(|i| i.code == "field_type_invalid")
        .map(|i| i.id.as_str().unwrap())
        .collect();
    let keys = ["0", "9", "10", "01", "a", "b"];
    let want: Vec<String> = (keys.iter())
        .flat_map(|k| [0, 1].map(|i| format!("refs.byFn.{k}[{i}].access")))
        .collect();
    assert_eq!(walked, want);
    let refs: Vec<&str> = (r.errors.iter())
        .filter(|i| i.code == "ref_sym_unknown")
        .map(|i| i.id.as_str().unwrap())
        .collect();
    assert_eq!(refs, keys);
    assert_eq!(r.errors[0].code, "ref_sym_unknown");
    assert!(
        r.errors
            .last()
            .unwrap()
            .message
            .ends_with("0 이상 7 이하 정수이어야 함")
    );
}

/// One break each, on top of the full atlas: every code typed records can still get.
#[test]
fn broken_atlases_give_the_same_report() {
    type Break = fn(&mut Value);
    let breaks: [(&str, Break); 22] = [
        ("schema_mismatch", |d| d["schema"] = json!("x/0")),
        ("repo_name_missing", |d| d["repo"]["name"] = json!("")),
        ("repo_lang_invalid", |d| d["repo"]["lang"] = json!("cobol")),
        (
            "crate_duplicate",
            |d| d["crates"] = json!([{"id": "app", "name": ""}, {"id": "app", "name": "x"}]),
        ),
        ("base_commit_missing", |d| {
            d["base"]["commit"]["sha"] = json!("")
        }),
        ("fn_hash_mismatch", |d| {
            d["base"]["functions"][1]["hash"] = json!("0000000000000000");
            d["commits"][0]["delta"]["functions"]["modified"][0]["hash"] = json!("x");
        }),
        ("fn_hash_mismatch", |d| {
            d["noCode"] = json!(true);
            d["base"]["functions"][0]["code"] = json!("");
            d["base"]["functions"][1]["code"] = json!("");
            d["base"]["functions"][1]["hash"] = json!("not hex");
        }),
        ("fn_field_missing", |d| {
            let f = &mut d["base"]["functions"][1];
            f["id"] = json!("");
            f["name"] = json!("");
            f["crate"] = json!("nope");
            f["symbol"] = json!("");
            f.as_object_mut().unwrap().remove("summary");
        }),
        ("id_numeric", |d| {
            d["base"]["functions"]
                .as_array_mut()
                .unwrap()
                .push(func("042"));
            d["base"]["functions"]
                .as_array_mut()
                .unwrap()
                .push(func("42"));
            d["base"]["commands"]
                .as_array_mut()
                .unwrap()
                .push(cmd("0", "main"));
        }),
        ("fn_duplicate", |d| {
            d["base"]["functions"]
                .as_array_mut()
                .unwrap()
                .push(func("b"))
        }),
        ("edge_from_unknown", |d| {
            let edges = d["base"]["edges"].as_array_mut().unwrap();
            edges.extend([edge("x", "main"), edge("main", "y"), edge("x", "y")]);
        }),
        ("cmd_duplicate", |d| {
            let cmds = d["base"]["commands"].as_array_mut().unwrap();
            cmds.extend([
                cmd("bin:main", "nope"),
                json!({"id": "", "group": "", "verb": "", "label": "", "root": ""}),
            ]);
        }),
        ("cmd_none", |d| d["base"]["commands"] = json!([])),
        ("commit_sha_invalid", |d| {
            let c = d["commits"][0].clone();
            let mut empty = json!({"sha": "", "files": [{"path": "", "add": 0, "del": 0}]});
            empty["delta"] = json!({"tests": {"added": [{"name": "", "since": "s9"}]}});
            d["commits"].as_array_mut().unwrap().extend([c, empty]);
        }),
        ("delta_fn_add_exists", |d| {
            let fx = &mut d["commits"][0]["delta"]["functions"];
            fx["added"] = json!([func("main"), func("d")]);
            fx["modified"] = json!([func("zz")]);
            fx["removed"] = json!(["c", "zz", "c"]);
        }),
        ("delta_edge_del_unknown", |d| {
            let ex = &mut d["commits"][0]["delta"]["edges"];
            ex["removed"] = json!([{"from": "b", "to": "c"}, {"from": "b", "to": "c"},
                                   {"from": "main", "to": "q"}, {"from": "main", "to": "b"}]);
            ex["added"] = json!([edge("d", "gone"), edge("b", "d"), edge("b", "d")]);
        }),
        ("delta_cmd_add_exists", |d| {
            let cx = &mut d["commits"][0]["delta"]["commands"];
            cx["added"] = json!([cmd("bin:main", "d"), cmd("bin:e", "c")]);
            cx["removed"] = json!(["bin:none"]);
        }),
        ("cmd_root_vanished", |d| {
            d["commits"][0]["delta"]["functions"]["removed"] = json!(["main", "c"]);
            let next = json!({"sha": "s4", "title": "four", "delta": {"functions": {"added": [func("main")]}}});
            d["commits"].as_array_mut().unwrap().push(next);
        }),
        ("test_entry_unknown", |d| {
            d["tests"] = json!([{"name": "t0", "entry": ["nope"], "since": "s7"}, {"name": "t2"}, {"name": ""}]);
            d["base"]["tests"] = json!([{"name": "tb", "entry": ["q"]}]);
            d["couplings"] = json!([{"id": "g", "label": "g", "functions": ["nope", "d"]}]);
            d["ui"]["start"] = json!({"command": "bin:nope", "function": "d"});
            d["policy"]["fullRunPaths"] = json!(["(?<=a)b", "(", "\\1"]);
        }),
        ("sc_bug_invalid", |d| {
            let sc = &mut d["statechart"];
            sc["states"] = json!([{"id": "A", "label": "a"}, {"id": "A", "label": "a"}]);
            sc["transitions"] = json!([{"from": "A", "to": "Z", "action": "stop"}]);
            sc["actions"] =
                json!([{"name": "go", "functions": []}, {"name": "go", "functions": ["nope"]}]);
            sc["invariants"] = json!([{"name": "inv", "functions": ["nope"], "tests": ["t9"]}]);
            sc["bug"] = json!({"invariant": "none", "states": ["A", "Q", "A"], "actions": ["go"]});
        }),
        ("fn_unreachable", |d| {
            let fns = d["base"]["functions"].as_array_mut().unwrap();
            fns.extend((0..10).map(|i| func(&format!("orphan{i}"))));
            let mut lib = func("drop");
            lib["libTrait"] = json!("core::ops::Drop");
            fns.push(lib);
            d["base"]["edges"]
                .as_array_mut()
                .unwrap()
                .push(edge("drop", "orphan0"));
        }),
        ("fn_unreachable", |d| {
            // without context rules the walk takes every edge
            d["base"]["edges"] = json!([edge("main", "b")]);
            d.as_object_mut().unwrap().remove("commits");
        }),
    ];
    for (code, f) in breaks {
        let mut d = full();
        f(&mut d);
        let r = same(&atlas(d));
        assert!(codes(&r).contains(&code), "{code}: {:?}", codes(&r));
    }
}

/// The hashes made at once are found again by each record's address in both validators.
#[test]
fn hash_checks_are_keyed_by_the_records() {
    let a = atlas(full());
    let typed = super::typed::hash_checks(&a, false);
    let fns = a.base.functions.iter();
    assert!(
        fns.clone()
            .all(|f| typed.get(&super::addr(f)) == Some(&true))
    );
    let d = serde_json::to_value(&a).unwrap();
    let raw = super::hash_checks(&d, &d["base"], false);
    let fns = d["base"]["functions"].as_array().unwrap().iter();
    assert!(fns.clone().all(|f| raw.get(&super::addr(f)) == Some(&true)));
    assert_eq!((typed.len(), raw.len()), (6, 6));
}

/// Every case of fixtures/validate/cases.json whose data reads as typed records.
#[test]
fn fixture_cases_give_the_same_report() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/validate/cases.json"
    );
    let text = std::fs::read_to_string(path).expect("fixtures/validate/cases.json");
    let file: Value = serde_json::from_str(&text).expect("cases.json");
    let typed: Vec<Atlas> = (file["cases"].as_array().expect("cases").iter())
        .filter_map(|c| serde_json::from_value(c["data"].clone()).ok())
        .collect();
    assert!(
        typed.len() > 40,
        "only {} cases read as typed records",
        typed.len()
    );
    for a in &typed {
        same(a);
    }
}

/// External JSON validation keeps explicit `null` checks and preserves non-numeric key order
/// (neither survives a typed `Atlas` round-trip, which is why external readers stay on `Value`).
#[test]
fn external_value_validator_keeps_explicit_null_and_key_order() {
    let mut v = full();
    v["base"]["edges"][0]["conf"] = Value::Null;
    let r = validate(&v);
    assert!(
        r.errors.iter().any(|i| i.code == "edge_conf_invalid"),
        "expected edge_conf_invalid for explicit null conf, got: {:?}",
        codes(&r)
    );
    let mut raw: Value = serde_json::from_str(&serde_json::to_string(&full()).unwrap()).unwrap();
    raw["refs"]["byFn"] =
        serde_json::from_str(r#"{"z":[{"sym":0,"access":9}],"a":[{"sym":0,"access":9}]}"#).unwrap();
    let paths: Vec<String> = validate(&raw)
        .errors
        .iter()
        .filter(|i| i.code == "field_type_invalid")
        .map(|i| i.id.to_string())
        .collect();
    assert_eq!(
        paths,
        vec!["\"refs.byFn.z[0].access\"", "\"refs.byFn.a[0].access\""]
    );
}
