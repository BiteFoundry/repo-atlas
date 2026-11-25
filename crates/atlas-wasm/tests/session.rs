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
    assert_eq!(s.step("s:0", "no-such-command", "x").unwrap(), "null");
    assert_eq!(s.path("s:0", "no-such-command", "x").unwrap(), "null");
    assert_eq!(
        s.summary("s:0", "no-such-command").unwrap(),
        r#"{"crates":[],"bounds":0}"#
    );
    assert_eq!(
        s.reaching("s:0", "no_such_fn", r#"["a"]"#).unwrap(),
        "[false]"
    );
    assert!(s.reaching("s:0", "x", "not json").is_err());
    assert!(Session::new("{").is_err());
}

/// `stats`, `step` and `path` answer what the engine's shortest paths say, in every view.
#[test]
fn steps_and_paths_follow_the_shortest_paths() {
    let atlas = Atlas::from_json(SYNTH).unwrap();
    let engine = atlas_engine::Engine::new(&atlas).unwrap();
    let n = engine.history().len();
    let mut s = Session::new(SYNTH).unwrap();
    for (key, view) in [
        ("s:0".to_string(), engine.view(0)),
        (format!("s:{}", n - 1), engine.view(n - 1)),
        (format!("d:0:{}", n - 1), engine.merged(0, n - 1).view),
    ] {
        let stats = parse(&s.stats(&key).unwrap());
        for (i, c) in view.snapshot.commands.iter().enumerate() {
            let r = view.shortest(&c.id).unwrap();
            let far = r
                .order()
                .iter()
                .map(|&m| r.get(m).unwrap().d)
                .max()
                .unwrap();
            assert_eq!(
                stats[i],
                serde_json::json!([r.order().len(), far]),
                "{key} {}",
                c.id
            );
            for &m in r.order() {
                let id = view.graph.id(m);
                let st = r.get(m).unwrap();
                let got = parse(&s.step(&key, &c.id, id).unwrap());
                assert_eq!(got[0], st.d, "{key} {} {id}", c.id);
                assert_eq!(got[2].as_str(), st.prev.map(|p| view.graph.id(p)));
                let path = parse(&s.path(&key, &c.id, id).unwrap());
                let ids: Vec<&str> = path
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r[0].as_str().unwrap())
                    .collect();
                let (want, _) = view.path_to(&c.id, id).unwrap();
                assert_eq!(ids, want);
            }
        }
    }
}
