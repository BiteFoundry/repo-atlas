//! Functions no command reaches, split by whether library code calls them (`libTrait`).

use atlas_engine::{Engine, Reached};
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
