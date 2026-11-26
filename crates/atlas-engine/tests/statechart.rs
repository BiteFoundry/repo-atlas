//! The state chart report against fixtures/statechart-strata/expected.json.
use atlas_engine::{Engine, chart_report};
use atlas_model::Atlas;
use atlas_model::schema::{ScAction, ScTransition};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::path::PathBuf;

fn read(rel: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/statechart-strata")
        .join(rel);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn report_of(atlas: &Atlas) -> Value {
    let engine = Engine::new(atlas).unwrap();
    let view = engine.view(engine.history().len() - 1);
    serde_json::to_value(chart_report(&view, atlas.statechart.as_ref().unwrap())).unwrap()
}

#[test]
fn fixture_report_is_the_hand_written_one() {
    let atlas = Atlas::from_value(read("atlas-data.json")).unwrap();
    assert_eq!(report_of(&atlas), read("expected.json")["report"]);
}

#[test]
fn every_list_of_the_report() {
    let mut atlas = Atlas::from_value(read("atlas-data.json")).unwrap();
    let sc = atlas.statechart.as_mut().unwrap();
    // a function the snapshot does not have (a chart kept from older data)
    sc.actions[0].functions.push("gone".into());
    // an action with no transition and no function
    sc.actions.push(ScAction {
        name: "Idle".into(),
        functions: Vec::new(),
        note: None,
    });
    // an invariant nothing checks
    sc.invariants.as_mut().unwrap()[0].tests = None;
    // a transition more does not change the lists
    sc.transitions.push(ScTransition {
        from: sc.states[0].id.clone(),
        to: sc.states[0].id.clone(),
        action: "Crash".into(),
    });
    sc.bug = None;
    let got = report_of(&atlas);
    assert_eq!(
        got,
        serde_json::json!({
            "name": "ObjectLifecycle", "states": 6, "transitions": 10, "actions": 8, "invariants": 2,
            "unmapped": ["Crash", "Idle"],
            "unused": ["Idle"],
            "unchecked": ["TypeOK"],
            "offPath": [
                {"action": "Put", "functions": [], "missing": ["gone"]},
                {"action": "Repair", "functions": ["repair_range"]}
            ]
        })
    );
}
