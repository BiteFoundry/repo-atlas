//! History replay against fixtures/strata/golden/snapshots.json (functions, edges, commands).
mod common;

use atlas_model::{Atlas, History};
use pretty_assertions::assert_eq;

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
