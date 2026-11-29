//! Functions no command reaches, split by whether library code calls them (`libTrait`).

use atlas_engine::{Engine, NowhereReach, Reached};
use atlas_model::Atlas;
use serde_json::{Value, json};

fn function(id: &str) -> Value {
    json!({"id": id, "crate": "strata-storage", "name": id, "file": "x.rs", "line": 1, "code": "fn x() {}", "hash": "0"})
}

/// strata with `Item::fmt` (Display, calls `show` and the reached `put_object`), `show`,
/// `orphan`, and `put_object` marked too.
fn atlas() -> Atlas {
    let mut d: Value =
        serde_json::from_str(include_str!("../../../fixtures/strata/atlas-data.json")).unwrap();
    let base = &mut d["base"];
    let fs = base["functions"].as_array_mut().unwrap();
    let mut fmt = function("fmt");
    fmt["libTrait"] = json!("core::fmt::Display");
    fs.extend([fmt, function("show"), function("orphan")]);
    fs[0]["libTrait"] = json!("serde_core::ser::Serialize");
    let es = base["edges"].as_array_mut().unwrap();
    es.push(json!({"from": "fmt", "to": "show", "kind": "call"}));
    es.push(json!({"from": "fmt", "to": "put_object", "kind": "call"}));
    Atlas::from_value(d).unwrap()
}

#[test]
fn unreached_functions_are_split_by_library_calls() {
    let a = atlas();
    let engine = Engine::new(&a).unwrap();
    let v = engine.view(0);
    assert_eq!(v.snapshot.functions.get_index(0).unwrap().0, &"put_object");
    let r = |id| v.reached(id);
    assert_eq!(r("put_object"), Some(Reached::Command));
    assert_eq!(r("fmt"), Some(Reached::Library));
    assert_eq!(r("show"), Some(Reached::UnderLibrary));
    assert_eq!(r("orphan"), Some(Reached::Nowhere));
    assert_eq!(r("no_such_function"), None);
    let u = v.unreached();
    assert_eq!(
        (u.library, u.under_library, u.nowhere, u.traits),
        (
            vec!["fmt"],
            vec!["show"],
            vec!["orphan"],
            vec![("core::fmt::Display", 1)]
        )
    );
    assert_eq!(v.library_callers("show"), ["fmt"]);
    assert_eq!(v.library_callers("fmt"), ["fmt"]);
    assert!(v.library_callers("orphan").is_empty());
    assert!(v.library_callers("put_object").is_empty());
}

#[test]
fn data_without_lib_trait_has_only_command_and_nowhere() {
    for text in [
        include_str!("../../../fixtures/strata/atlas-data.json"),
        include_str!("../../../fixtures/synth-small/atlas-data.json"),
    ] {
        let a = Atlas::from_json(text).unwrap();
        let engine = Engine::new(&a).unwrap();
        let v = engine.view(engine.history().len() - 1);
        for &id in v.snapshot.functions.keys() {
            let want = if v.kinship(id).is_empty() {
                Reached::Nowhere
            } else {
                Reached::Command
            };
            assert_eq!(v.reached(id), Some(want), "{id}");
        }
        let u = v.unreached();
        assert!(u.library.is_empty() && u.under_library.is_empty() && u.traits.is_empty());
    }
}

#[test]
fn nowhere_reach_partitions_nowhere_without_overlap_and_handles_missing_roots() {
    let mut d: Value =
        serde_json::from_str(include_str!("../../../fixtures/strata/atlas-data.json")).unwrap();
    let base = &mut d["base"];
    let fs = base["functions"].as_array_mut().unwrap();
    let mut fmt = function("lib_fmt");
    fmt["libTrait"] = json!("core::fmt::Display");
    fs.extend([
        fmt,
        function("only_test_root"),
        function("only_test_leaf"),
        function("only_ex_root"),
        function("only_ex_leaf"),
        function("shared_leaf"),
        function("truly_unreached"),
    ]);
    let es = base["edges"].as_array_mut().unwrap();
    es.extend([
        json!({"from": "only_test_root", "to": "only_test_leaf", "kind": "call"}),
        json!({"from": "only_test_leaf", "to": "shared_leaf", "kind": "call"}),
        json!({"from": "only_ex_root", "to": "only_ex_leaf", "kind": "call"}),
        json!({"from": "only_ex_leaf", "to": "shared_leaf", "kind": "call"}),
    ]);
    let a = Atlas::from_value(d).unwrap();
    let engine = Engine::new(&a).unwrap();
    let v = engine.view(0);
    let u = v.unreached();
    assert_eq!(u.library, ["lib_fmt"]);
    assert_eq!(
        u.nowhere,
        [
            "only_test_root",
            "only_test_leaf",
            "only_ex_root",
            "only_ex_leaf",
            "shared_leaf",
            "truly_unreached",
        ]
    );

    let got = v.nowhere_reach(
        Some(&["only_test_root", "put_object", "missing_id"]),
        Some(&["only_ex_root", "lib_fmt"]),
    );
    assert_eq!(
        got,
        NowhereReach::Complete {
            test_only: vec!["only_test_root", "only_test_leaf"],
            example_only: vec!["only_ex_root", "only_ex_leaf"],
            test_and_example: vec!["shared_leaf"],
            unreached: vec!["truly_unreached"],
        }
    );
    if let NowhereReach::Complete {
        test_only,
        example_only,
        test_and_example,
        unreached,
    } = got
    {
        assert_eq!(
            test_only.len() + example_only.len() + test_and_example.len() + unreached.len(),
            u.nowhere.len()
        );
    }

    assert_eq!(
        v.nowhere_reach(None, Some(&["only_ex_root"])),
        NowhereReach::Unknown
    );
    assert_eq!(
        v.nowhere_reach(Some(&["only_test_root"]), None),
        NowhereReach::Unknown
    );
    assert_eq!(v.nowhere_reach(None, None), NowhereReach::Unknown);
}
