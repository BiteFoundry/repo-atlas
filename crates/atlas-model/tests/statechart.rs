//! The optional `statechart` field (DATA-SCHEMA 11장) with fixtures/statechart-strata.
mod common;

use atlas_model::{Atlas, packed, validate};
use pretty_assertions::assert_eq;

#[test]
fn fixture_validates_with_the_expected_warnings() {
    let d = common::read_json("statechart-strata/atlas-data.json");
    let want = &common::read_json("statechart-strata/expected.json")["validate"];
    let r = validate(&d);
    let codes = |l: &[atlas_model::Issue]| -> Vec<String> {
        l.iter().map(|i| i.code.to_string()).collect()
    };
    assert_eq!(
        serde_json::to_value(codes(&r.errors)).unwrap(),
        want["errors"]
    );
    assert_eq!(
        serde_json::to_value(codes(&r.warnings)).unwrap(),
        want["warnings"]
    );
}

#[test]
fn chart_reads_and_writes_back_the_same() {
    let d = common::read_json("statechart-strata/atlas-data.json");
    let atlas = Atlas::from_value(d.clone()).unwrap();
    let sc = atlas.statechart.as_ref().unwrap();
    assert_eq!(sc.states.len(), 6);
    assert_eq!(sc.transitions.len(), 9);
    assert_eq!(serde_json::to_value(&atlas).unwrap(), d);
}

#[test]
fn packed_form_keeps_the_chart() {
    let d = common::read_json("statechart-strata/atlas-data.json");
    let atlas = Atlas::from_value(d).unwrap();
    let (structure, code) = packed::encode(&atlas);
    assert_eq!(packed::decode_with_code(&structure, &code).unwrap(), atlas);
}

/// Without the field nothing changes: no key is written, and the packed form is the same as for
/// the data with the field taken out.
#[test]
fn data_without_a_chart_is_unchanged() {
    let strata = common::read_json("strata/atlas-data.json");
    let atlas = Atlas::from_value(strata).unwrap();
    assert!(atlas.statechart.is_none());
    assert!(
        !String::from_utf8(packed::rest(&atlas))
            .unwrap()
            .contains("statechart")
    );
    let mut charted =
        Atlas::from_value(common::read_json("statechart-strata/atlas-data.json")).unwrap();
    let with = packed::structure(&charted);
    charted.statechart = None;
    let without = packed::structure(&charted);
    assert!(with.len() > without.len());
    let mut v = common::read_json("statechart-strata/atlas-data.json");
    v.as_object_mut().unwrap().remove("statechart");
    assert_eq!(packed::structure(&Atlas::from_value(v).unwrap()), without);
}
