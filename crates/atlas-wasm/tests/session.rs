use atlas_model::{Atlas, History};
use atlas_wasm::Session;
use serde_json::Value;

const STRATA: &str = include_str!("../../../fixtures/strata/atlas-data.json");
const SYNTH: &str = include_str!("../../../fixtures/synth-small/atlas-data.json");

fn parse(s: &str) -> Value {
    serde_json::from_str(s).expect("session answers JSON")
}

#[test]
fn records_of_a_view_are_its_snapshot() {
    let atlas = Atlas::from_json(STRATA).unwrap();
    let history = History::new(&atlas);
    let mut s = Session::new(STRATA).unwrap();
    assert_eq!(s.len(), history.len());
    for i in 0..history.len() {
        let snap = history.snapshot(i);
        let key = format!("s:{i}");
        let ids = parse(&s.ids(&key).unwrap());
        assert_eq!(ids.as_array().unwrap().len(), snap.functions.len());
        for (id, f) in &snap.functions {
            let row = parse(&s.function(&key, id).unwrap());
            assert_eq!(row[0], **id);
            assert_eq!(row[3], f.name);
            assert_eq!(row[8], f.code);
            assert!(row[12].is_null(), "no marks outside a comparison");
        }
        let cmds = parse(&s.commands(&key).unwrap());
        assert_eq!(cmds.as_array().unwrap().len(), snap.commands.len());
        let sources = parse(&s.sources(&key).unwrap());
        let edges: usize = sources
            .as_array()
            .unwrap()
            .iter()
            .map(|from| {
                let list = parse(&s.edges(&key, from.as_str().unwrap()).unwrap());
                list.as_array().unwrap().len()
            })
            .sum();
        assert_eq!(edges, snap.edges.values().map(Vec::len).sum::<usize>());
        assert_eq!(s.function(&key, "no_such_fn").unwrap(), "null");
        assert_eq!(s.edges(&key, "no_such_fn").unwrap(), "[]");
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
            let key = format!("d:{b}:{h}");
            for id in parse(&s.ids(&key).unwrap()).as_array().unwrap() {
                let row = parse(&s.function(&key, id.as_str().unwrap()).unwrap());
                let mark = row[12].as_str().unwrap().to_string();
                // a changed function carries the code it had at the base
                assert_eq!(mark == "mod", !row[13].is_null(), "{b}..{h} {id}");
                marks.insert(mark);
            }
        }
    }
    assert_eq!(
        marks.into_iter().collect::<Vec<_>>(),
        ["", "add", "del", "mod"]
    );
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(bytes).unwrap();
    enc.finish().unwrap()
}

/// A session over packed data answers as one over the JSON, code bodies once they are handed over.
#[test]
fn packed_sessions_answer_as_json_ones() {
    for text in [STRATA, SYNTH] {
        let atlas = Atlas::from_json(text).unwrap();
        let (structure, code) = atlas_model::packed::encode(&atlas);
        let mut j = Session::new(text).unwrap();
        let mut p = Session::from_packed(&structure).unwrap();
        assert_eq!(p.meta(), j.meta());
        let meta = parse(&p.meta());
        assert!(
            meta["commits"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c.get("delta").is_none())
        );
        assert_eq!(meta["base"]["functions"], serde_json::json!([]));
        let n = j.len();
        let mut keys: Vec<String> = (0..n).map(|i| format!("s:{i}")).collect();
        keys.extend((1..n).map(|h| format!("d:{}:{h}", h - 1)));
        keys.push(format!("d:0:{}", n - 1));
        // without code: every field but the bodies
        let blank = |mut v: Value| {
            v[8] = Value::Null;
            v[13] = Value::Null;
            v
        };
        for key in &keys {
            assert_eq!(p.ids(key).unwrap(), j.ids(key).unwrap());
            assert_eq!(p.commands(key).unwrap(), j.commands(key).unwrap());
            for id in parse(&j.ids(key).unwrap()).as_array().unwrap() {
                let id = id.as_str().unwrap();
                let row = parse(&p.function(key, id).unwrap());
                assert!(row[8].is_null() && row[13].is_null());
                assert_eq!(
                    row,
                    blank(parse(&j.function(key, id).unwrap())),
                    "{key} {id}"
                );
                assert_eq!(p.edges(key, id).unwrap(), j.edges(key, id).unwrap());
            }
        }
        let (_, lens) = atlas_model::packed::decode(&structure).unwrap();
        let chunks = atlas_model::packed::code_chunks(&lens, &code).unwrap();
        let some = parse(&j.ids("s:0").unwrap())[0]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            parse(&p.missing_code("s:0", &some).unwrap()),
            serde_json::json!([0])
        );
        assert!(p.add_code(0, chunks[0]).is_err(), "chunks are gzip'd");
        for (k, c) in chunks.iter().enumerate() {
            p.add_code(k, &gzip(c)).unwrap();
        }
        assert_eq!(p.missing_code("s:0", &some).unwrap(), "[]");
        for key in &keys {
            for id in parse(&j.ids(key).unwrap()).as_array().unwrap() {
                let id = id.as_str().unwrap();
                assert_eq!(
                    p.function(key, id).unwrap(),
                    j.function(key, id).unwrap(),
                    "{key} {id}"
                );
            }
        }
        for h in 1..n {
            assert_eq!(p.diff(h - 1, h).unwrap(), j.diff(h - 1, h).unwrap());
            assert_eq!(p.touched(0, h, "x").unwrap(), j.touched(0, h, "x").unwrap());
        }
        assert!(j.add_code(0, &gzip(&code)).is_err());
        assert_eq!(j.missing_code("s:0", &some).unwrap(), "[]");
    }
}

#[test]
fn touched_lists_the_commits_that_changed_a_function() {
    let atlas = Atlas::from_json(SYNTH).unwrap();
    let s = Session::new(SYNTH).unwrap();
    let n = s.len();
    for (k, c) in atlas.commits().iter().enumerate() {
        let fx = c.delta.as_ref().and_then(|d| d.functions.as_ref());
        let Some(f) = fx.and_then(|fx| {
            fx.added
                .iter()
                .flatten()
                .chain(fx.modified.iter().flatten())
                .next()
        }) else {
            continue;
        };
        let hits: Vec<usize> = serde_json::from_str(&s.touched(0, n - 1, &f.id).unwrap()).unwrap();
        assert!(hits.contains(&(k + 1)), "{} in commit {}", f.id, k + 1);
        let none: Vec<usize> =
            serde_json::from_str(&s.touched(k + 1, k + 1, &f.id).unwrap()).unwrap();
        assert!(none.is_empty());
    }
    assert!(s.touched(2, 1, "x").is_err());
    assert!(s.touched(0, n, "x").is_err());
}

#[test]
fn bad_requests_are_errors_not_panics() {
    let mut s = Session::new(STRATA).unwrap();
    for key in ["", "s", "s:99", "s:-1", "d:3:1", "d:0", "x:0"] {
        assert!(s.ids(key).is_err(), "{key}");
        assert!(s.function(key, "x").is_err(), "{key}");
        assert!(s.edges(key, "x").is_err(), "{key}");
        assert!(s.commands(key).is_err(), "{key}");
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
    assert!(Session::from_packed(b"not packed").is_err());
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

/// `statsOf` gives each command the numbers `stats` gives it, whatever else is asked with it:
/// one command, a reversed list, and a list longer than one 64-command batch with repeats.
#[test]
fn stats_of_any_commands_match_stats() {
    for text in [STRATA, SYNTH] {
        let mut s = Session::new(text).unwrap();
        let last = s.len() - 1;
        for key in [
            "s:0".to_string(),
            format!("s:{last}"),
            format!("d:0:{last}"),
        ] {
            let all = parse(&s.stats(&key).unwrap());
            let n = all.as_array().unwrap().len();
            let mut lists: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
            lists.push((0..n).rev().collect());
            lists.push((0..65 + 3 * n).map(|k| (k * 5 + 3) % n).collect());
            assert!(
                lists.last().unwrap().len() > 64,
                "{key}: fewer than 65 places"
            );
            for at in lists {
                let got = parse(
                    &s.stats_of(&key, &serde_json::json!(at).to_string())
                        .unwrap(),
                );
                let want: Vec<Value> = at.iter().map(|&i| all[i].clone()).collect();
                assert_eq!(got, Value::Array(want), "{key} {at:?}");
            }
            assert!(s.stats_of(&key, &format!("[{n}]")).is_err());
            assert!(s.stats_of(&key, "not json").is_err());
        }
    }
}

/// `summary`: functions reached per crate in the order first reached, and the indirect edges
/// leaving them, as the engine's shortest paths give them (functions found by id).
#[test]
fn summary_counts_the_reached_functions_by_crate() {
    for text in [STRATA, SYNTH] {
        let atlas = Atlas::from_json(text).unwrap();
        let engine = atlas_engine::Engine::new(&atlas).unwrap();
        let n = engine.history().len();
        let mut s = Session::new(text).unwrap();
        for (key, view) in [
            ("s:0".to_string(), engine.view(0)),
            (format!("s:{}", n - 1), engine.view(n - 1)),
            (format!("d:0:{}", n - 1), engine.merged(0, n - 1).view),
        ] {
            let g = &view.graph;
            for c in &view.snapshot.commands {
                let mut crates: Vec<(String, u32)> = Vec::new();
                let mut bounds = 0;
                for &m in view.shortest(&c.id).unwrap().order() {
                    if let Some(f) = view.snapshot.functions.get(g.id(m)) {
                        match crates.iter_mut().find(|(k, _)| *k == f.krate) {
                            Some((_, k)) => *k += 1,
                            None => crates.push((f.krate.clone(), 1)),
                        }
                    }
                    bounds += g.out(m).filter(|(_, e)| e.kind.is_indirect()).count();
                }
                let got = parse(&s.summary(&key, &c.id).unwrap());
                assert_eq!(
                    got,
                    serde_json::json!({"crates": crates, "bounds": bounds}),
                    "{key} {}",
                    c.id
                );
            }
        }
    }
}
