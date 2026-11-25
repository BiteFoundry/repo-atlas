use atlas_model::{Atlas, History};
use atlas_wasm::Session;
use serde_json::Value;

const STRATA: &str = include_str!("../../../fixtures/strata/atlas-data.json");
const SYNTH: &str = include_str!("../../../fixtures/synth-small/atlas-data.json");

fn parse(s: &str) -> Value {
    serde_json::from_str(s).expect("session answers JSON")
}

#[test]
fn describe_lists_every_record_of_the_view() {
    let atlas = Atlas::from_json(STRATA).unwrap();
    let history = History::new(&atlas);
    let mut s = Session::new(STRATA).unwrap();
    assert_eq!(s.len(), history.len());
    for i in 0..history.len() {
        let snap = history.snapshot(i);
        let v = parse(&s.describe(&format!("s:{i}")).unwrap());
        assert_eq!(
            v["functions"].as_array().unwrap().len(),
            snap.functions.len()
        );
        assert_eq!(v["commands"].as_array().unwrap().len(), snap.commands.len());
        let edges: usize = v["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e[1].as_array().unwrap().len())
            .sum();
        assert_eq!(edges, snap.edges.values().map(Vec::len).sum::<usize>());
        assert!(
            v["functions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f[2].is_null())
        );
    }
}

#[test]
fn a_comparison_marks_its_records() {
    let atlas = Atlas::from_json(SYNTH).unwrap();
    let n = History::new(&atlas).len();
    let mut s = Session::new(SYNTH).unwrap();
    let mut marks = std::collections::BTreeSet::new();
    for b in 0..n {
        for h in b + 1..n {
            let d = parse(&s.describe(&format!("d:{b}:{h}")).unwrap());
            for f in d["functions"].as_array().unwrap() {
                marks.insert(f[2].as_str().unwrap().to_string());
            }
            let modified = d["functions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f[2] == "mod")
                .count();
            assert_eq!(
                d["previous"].as_object().unwrap().len(),
                modified,
                "{b}..{h}"
            );
        }
    }
    assert_eq!(
        marks.into_iter().collect::<Vec<_>>(),
        ["", "add", "del", "mod"]
    );
}

#[test]
fn bad_requests_are_errors_not_panics() {
    let mut s = Session::new(STRATA).unwrap();
    for key in ["", "s", "s:99", "s:-1", "d:3:1", "d:0", "x:0"] {
        assert!(s.describe(key).is_err(), "{key}");
    }
    assert!(s.diff(3, 1).is_err());
    assert!(s.diff(0, 99).is_err());
    assert_eq!(s.shortest("s:0", "no-such-command").unwrap(), "[]");
    assert_eq!(s.bfs("s:0", "no_such_fn").unwrap(), "[]");
    assert!(Session::new("{").is_err());
}
