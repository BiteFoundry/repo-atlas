//! History replay against fixtures/strata/golden/snapshots.json (functions, edges, commands).
mod common;

use atlas_model::{Atlas, History, Snapshot};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

#[test]
fn snapshots_match_golden() {
    let text = std::fs::read_to_string(common::fixture("strata/atlas-data.json")).unwrap();
    let atlas = Atlas::from_json(&text).unwrap();
    let golden = common::read_json("strata/golden/snapshots.json");
    let golden = golden.as_array().unwrap();
    let h = History::new(&atlas);
    assert_eq!(h.len(), golden.len());
    let all = h.snapshots();
    for (i, g) in golden.iter().enumerate() {
        let s = h.snapshot(i);
        assert_eq!(
            s, all[i],
            "snapshot {i}: one-shot and incremental replay differ"
        );
        let strs = |k: &str| -> Vec<String> {
            g[k].as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(h.sha(i), g["commit"].as_str().unwrap());
        assert_eq!(
            s.functions.keys().cloned().collect::<Vec<_>>(),
            strs("functions"),
            "functions of {}",
            h.sha(i)
        );
        assert_eq!(s.edge_keys(), strs("edges"), "edges of {}", h.sha(i));
        assert_eq!(
            s.commands.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
            strs("commands"),
            "commands of {}",
            h.sha(i)
        );
    }
}

/// Replaying all commits at once (edges into removed functions dropped at the end) equals applying
/// them one by one, also when a removed function comes back and gets a new incoming edge.
#[test]
fn deferred_removal_matches_step_by_step() {
    let text = std::fs::read_to_string(common::fixture("synth-small/atlas-data.json")).unwrap();
    let mut v: Value = serde_json::from_str(&text).unwrap();
    // the function with the most incoming edges goes away and comes back
    let edges = v["base"]["edges"].as_array().unwrap().clone();
    let mut count = std::collections::HashMap::<String, usize>::new();
    for e in &edges {
        *count
            .entry(e["to"].as_str().unwrap().to_string())
            .or_default() += 1;
    }
    let (target, _) = count
        .iter()
        .max_by_key(|(id, n)| (**n, std::cmp::Reverse(id.to_string())))
        .unwrap();
    let record = v["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == json!(target))
        .unwrap()
        .clone();
    let caller = v["base"]["functions"][0]["id"].clone();
    let commits = v["commits"].as_array_mut().unwrap();
    commits.push(
        json!({"sha": "dead001", "title": "remove", "delta": {"functions": {"removed": [target]}}}),
    );
    commits.push(json!({"sha": "back002", "title": "back", "delta": {
        "functions": {"added": [record]},
        "edges": {"added": [{"from": caller, "to": target, "kind": "call"}]}
    }}));
    let atlas = Atlas::from_json(&v.to_string()).unwrap();
    let h = History::new(&atlas);
    let mut step: Snapshot = h.snapshot(0);
    for (i, c) in atlas.commits().iter().enumerate() {
        step.apply(c);
        assert_eq!(h.snapshot(i + 1), step, "commit {}", c.sha);
    }
    assert_eq!(History::new(&atlas).into_last(), step);
    let last = h.snapshot(h.len() - 1);
    let into: Vec<&str> = last
        .edges
        .iter()
        .flat_map(|(from, l)| l.iter().filter(|e| e.to == *target).map(|_| *from))
        .collect();
    assert_eq!(
        into,
        [caller.as_str().unwrap()],
        "only the edge added after the return"
    );
}
