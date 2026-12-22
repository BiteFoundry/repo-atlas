//! Typed reading of the example data.
mod common;

use atlas_model::schema::{Test, TestDep, TestDepKind, TestEntryCtx};
use atlas_model::{Atlas, CallGraph, LoadError};
use pretty_assertions::assert_eq;

#[test]
fn round_trip_keeps_every_value() {
    let original = common::read_json("strata/atlas-data.json");
    let atlas = Atlas::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(&atlas).unwrap(), original);
}

#[test]
fn unknown_field_is_refused() {
    let mut v = common::read_json("strata/atlas-data.json");
    v["base"]["functions"][0]["sumary"] = "typo".into();
    let err = Atlas::from_value(v).unwrap_err().to_string();
    assert!(err.contains("sumary"), "{err}");
}

#[test]
fn other_schema_is_refused() {
    let mut v = common::read_json("strata/atlas-data.json");
    v["schema"] = "repo-atlas/2".into();
    assert!(matches!(
        Atlas::from_value(v),
        Err(LoadError::Schema { .. })
    ));
}

/// `index` (the cargo features the data was indexed with) is read, checked and written back as
/// it was; wrong types and unknown keys are refused like everywhere else, at `where: root`.
#[test]
fn index_settings_are_optional_and_checked() {
    let mut v = common::read_json("strata/atlas-data.json");
    v["index"] = serde_json::json!({"features": ["self-update", "uv-dev/render"], "noDefaultFeatures": true});
    assert!(atlas_model::validate(&v).ok());
    let atlas = Atlas::from_value(v.clone()).unwrap();
    let index = atlas.index.as_ref().unwrap();
    assert_eq!(index.all_features, None);
    assert_eq!(index.no_default_features, Some(true));
    assert_eq!(serde_json::to_value(&atlas).unwrap(), v);
    for (bad, code) in [
        (
            serde_json::json!({"features": "self-update"}),
            "field_type_invalid",
        ),
        (serde_json::json!({"features": [1]}), "field_type_invalid"),
        (
            serde_json::json!({"allFeatures": "yes"}),
            "field_type_invalid",
        ),
        (serde_json::json!({"feature": ["a"]}), "field_unknown"),
        (serde_json::json!("all"), "field_type_invalid"),
    ] {
        let mut w = v.clone();
        w["index"] = bad.clone();
        let r = atlas_model::validate(&w);
        let codes: Vec<&str> = r.errors.iter().map(|e| e.code).collect();
        assert_eq!(codes, [code], "{bad}");
        assert_eq!(r.errors[0].location, "root", "{bad}");
    }
}

#[test]
fn json_reader_preserves_optional_site_lists() {
    let mut v = common::read_json("strata/atlas-data.json");
    v["base"]["edges"] = serde_json::json!([
        {"from":"a","to":"b","kind":"call"},
        {"from":"a","to":"c","kind":"call","sites":null},
        {"from":"a","to":"d","kind":"call","sites":[]},
        {"from":"a","to":"e","kind":"call","sites":[{"line":1}]},
        {"from":"a","to":"f","kind":"call","sites":[{"line":2},{"line":3,"col":4}]}
    ]);
    let atlas = Atlas::from_json(&v.to_string()).unwrap();
    v["base"]["edges"][1]
        .as_object_mut()
        .unwrap()
        .shift_remove("sites");
    assert_eq!(serde_json::to_value(atlas).unwrap(), v);

    v["base"]["edges"][3]["sites"] = serde_json::json!([{"line":1}, {"col":2}]);
    assert!(matches!(
        Atlas::from_json(&v.to_string()),
        Err(LoadError::Json(_))
    ));
}

/// Everything but the bodies and the tests, from a file with commits; and the next plain read on
/// the same thread, after a success or a failure, has them again.
#[test]
fn graph_reader_leaves_out_only_bodies_and_tests() {
    let mut v = common::read_json("strata/atlas-data.json");
    v["base"]["tests"] = v["tests"].clone();
    let text = v.to_string();
    let full = Atlas::from_json(&text).unwrap();
    let mut want = full.clone();
    want.tests = None;
    want.base.tests = None;
    let deltas = want.commits.iter_mut().flatten();
    let changed = deltas
        .filter_map(|c| c.delta.as_mut()?.functions.as_mut())
        .flat_map(|fx| fx.added.iter_mut().chain(&mut fx.modified).flatten());
    for f in want.base.functions.iter_mut().chain(changed) {
        assert!(!std::mem::take(&mut f.code).is_empty(), "{}", f.id);
    }
    assert_eq!(Atlas::graph_from_json(&text).unwrap(), want);
    assert_eq!(Atlas::from_json(&text).unwrap(), full);

    assert!(Atlas::graph_from_json(&text[..text.len() - 1]).is_err());
    assert_eq!(Atlas::from_json(&text).unwrap(), full);
}

/// What the graph reader leaves out is checked as before: each field of a test that has them all
/// is removed, renamed or given values of other types, and the two readers take the same ones. So
/// does the reader of the call graph, which has records of its own.
#[test]
fn graph_reader_refuses_what_the_full_reader_refuses() {
    fn same(v: &serde_json::Value) -> bool {
        let text = v.to_string();
        let full = Atlas::from_json(&text).is_ok();
        assert_eq!(Atlas::graph_from_json(&text).is_ok(), full, "{text}");
        let graph = CallGraph::read(&mut text.as_bytes(), text.len());
        assert_eq!(graph.is_some(), full, "{text}");
        full
    }
    let s = |s: &str| s.to_string();
    let test = Test {
        id: Some(s("t")),
        name: s("t"),
        krate: Some(s("storage")),
        kind: Some(s("unit")),
        framework: Some(s("gtest")),
        entry: Some(vec![s("wal_append")]),
        deps: Some(vec![TestDep {
            id: s("d"),
            kind: TestDepKind::Const,
            hash: s("0"),
        }]),
        entry_ctx: Some(vec![TestEntryCtx {
            entry: s("wal_append"),
            ctx: vec![s("c")],
        }]),
        unresolved: Some(vec![s("u")]),
        input_files: Some(vec![s("a.txt")]),
        since: Some(s("abc")),
    };
    let mut v = common::read_json("strata/atlas-data.json");
    v["tests"] = serde_json::json!([test]);
    v["base"]["tests"] = v["tests"].clone();
    v["base"]["testCoverage"] = serde_json::Value::Null;
    v["base"]["edges"][0] = serde_json::json!({
        "from": "a", "to": "b", "kind": "call", "cond": null, "via": null, "conf": null,
        "ctx": null, "candidates": null,
        "sites": [{"line": 1, "col": null, "loopDepth": null, "cond": null}],
    });
    for k in "doc hub note libTrait endLine unresolvedCalls indirectCalls unindexedCalls meta \
        externalCalls partial semHash semLines depHash signature metrics"
        .split_whitespace()
    {
        v["base"]["functions"][0][k] = serde_json::Value::Null;
    }
    assert!(same(&v));

    let at = |v: &serde_json::Value, p: &str| v.pointer(p).unwrap().as_object().unwrap().clone();
    let mut refused = 0;
    for p in [
        "/tests/0",
        "/tests/0/deps/0",
        "/tests/0/entryCtx/0",
        "/base/tests/0",
        "/base/functions/0",
        "/base/edges/0",
        "/base/edges/0/sites/0",
        "/base",
        "",
    ] {
        for k in at(&v, p).keys() {
            let mut variants = vec![at(&v, p), at(&v, p)];
            variants[0].shift_remove(k);
            let moved = variants[1].shift_remove(k).unwrap();
            variants[1].insert(format!("{k}2"), moved);
            for bad in [
                "null", "7", "true", "\"x\"", "[]", "[7]", "[\"x\"]", "{}", "[{}]",
            ] {
                let mut m = at(&v, p);
                m[k] = serde_json::from_str(bad).unwrap();
                variants.push(m);
            }
            for m in variants {
                let mut w = v.clone();
                *w.pointer_mut(p).unwrap() = m.into();
                refused += usize::from(!same(&w));
            }
        }
    }
    assert!(refused > 100, "{refused}");
    // a string that is no valid text is refused in a body too
    let text = v.to_string();
    let code = serde_json::to_string(&v["base"]["functions"][0]["code"]).unwrap();
    for bad in [r#""\ud800""#, "\"\n\"", r#""\x""#] {
        let text = text.replacen(&code, bad, 1);
        assert!(Atlas::from_json(&text).is_err(), "{bad}");
        assert!(Atlas::graph_from_json(&text).is_err(), "{bad}");
    }
}
