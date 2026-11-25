//! `View::callers` reads the graph's incoming arcs; it gives what a scan of every edge list gives.

use atlas_engine::Engine;
use atlas_model::Atlas;

#[test]
fn callers_match_a_scan_of_every_edge() {
    for text in [
        include_str!("../../../fixtures/strata/atlas-data.json"),
        include_str!("../../../fixtures/synth-small/atlas-data.json"),
    ] {
        let atlas = Atlas::from_json(text).unwrap();
        let engine = Engine::new(&atlas).unwrap();
        let n = engine.history().len();
        let mut views: Vec<_> = (0..n).map(|i| engine.view(i)).collect();
        views.extend((1..n).map(|h| engine.merged(h - 1, h).view));
        for v in &views {
            let mut ids: Vec<&str> = v.snapshot.functions.keys().copied().collect();
            ids.extend(v.snapshot.edges.values().flatten().map(|e| e.to.as_str()));
            ids.push("no_such_function");
            for id in ids {
                let scan: Vec<(&str, usize)> = v
                    .snapshot
                    .edges
                    .iter()
                    .flat_map(|(&from, list)| {
                        list.iter()
                            .enumerate()
                            .filter(|(_, e)| e.to == id)
                            .map(move |(i, _)| (from, i))
                    })
                    .collect();
                let got: Vec<(&str, usize)> =
                    v.callers(id).iter().map(|&(f, i, _)| (f, i)).collect();
                assert_eq!(got, scan, "{id}");
            }
        }
    }
}
