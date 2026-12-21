//! Typed reading of the example data.
mod common;

use atlas_model::{Atlas, LoadError};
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
