//! What a comparison sees of a [`CallGraph`], however the graph was made.
use atlas_engine::{GraphDiffOptions, compare_graphs};
use atlas_model::{Atlas, CallGraph, History};

/// Against an empty graph a comparison lists everything, and against the same one nothing.
#[test]
fn a_graph_is_the_last_snapshot_of_its_atlas() {
    let o = GraphDiffOptions::default();
    let report = |base: &CallGraph, head: &CallGraph| {
        serde_json::to_string_pretty(&compare_graphs(base, head, &o)).unwrap()
    };
    for name in ["strata", "synth-small", "cpp-synth", "extract-svc"] {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures");
        let text = std::fs::read_to_string(format!("{dir}/{name}/atlas-data.json")).unwrap();
        let mut data: serde_json::Value = serde_json::from_str(&text).unwrap();
        // then with a function that is there twice, and an edge away from those of its source
        for list in ["", "functions", "edges"] {
            if let Some(list) = data["base"].get_mut(list).and_then(|v| v.as_array_mut()) {
                let mut again = list[0].clone();
                let mut fields = again.as_object_mut().unwrap().values_mut();
                *fields.nth(1).unwrap() = "again".into(); // symbol, or to
                list.push(again);
            }
            let text = data.to_string();
            let atlas = Atlas::from_json(&text).unwrap();
            let last = History::new(&atlas).into_last();
            let mut flat = atlas.clone();
            flat.base.functions = last.functions.into_values().cloned().collect();
            flat.base.edges = last.edges.into_values().flatten().cloned().collect();
            flat.base.commands = last.commands.into_iter().cloned().collect();
            (flat.commits.iter_mut().flatten()).for_each(|c| c.delta = None);
            let (none, flat) = (CallGraph::default(), CallGraph::of(&flat));
            let read = CallGraph::read(&mut text.as_bytes(), text.len()).unwrap();
            for graph in [CallGraph::of(&atlas), read] {
                assert_eq!(report(&none, &graph), report(&none, &flat), "{name}");
                assert_eq!(report(&flat, &graph), report(&flat, &flat), "{name}");
            }
        }
    }
}
