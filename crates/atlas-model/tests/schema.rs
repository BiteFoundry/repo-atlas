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
