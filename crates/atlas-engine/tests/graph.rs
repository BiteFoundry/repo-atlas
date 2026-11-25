//! The reverse searches used for test selection agree with a forward search from every node.
use atlas_engine::{Graph, Node};
use atlas_model::{Atlas, History};
use std::path::PathBuf;

fn snapshot(name: &str) -> atlas_model::Snapshot<'static> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
        .join("atlas-data.json");
    let atlas: &'static Atlas = Box::leak(Box::new(
        Atlas::from_json(&std::fs::read_to_string(p).unwrap()).unwrap(),
    ));
    let h = History::new(atlas);
    h.snapshot(h.len() - 1)
}

#[test]
fn nearest_and_reaches_match_forward_search() {
    for name in ["strata", "synth-small"] {
        let s = snapshot(name);
        let g = Graph::new(&s);
        let all: Vec<Node> = g.functions().collect();
        // targets in an order unlike node order, so ties are decided by list position
        for step in [3usize, 7, 11] {
            let targets: Vec<Node> = all.iter().rev().step_by(step).copied().collect();
            let near = g.nearest(&targets);
            let reaching: Vec<Vec<bool>> = targets.iter().map(|&t| g.reaches(t)).collect();
            for &u in &all {
                let r = g.bfs(u);
                let mut want: Option<(u32, u32)> = None;
                for (i, &t) in targets.iter().enumerate() {
                    if let Some(st) = r.get(t)
                        && want.is_none_or(|(d, _)| st.d - 1 < d)
                    {
                        want = Some((st.d - 1, i as u32));
                    }
                }
                let got = (near.hops[u as usize] != u32::MAX)
                    .then(|| (near.hops[u as usize], near.first[u as usize]));
                assert_eq!(got, want, "{name}: node {}", g.id(u));
                for (i, &t) in targets.iter().enumerate() {
                    assert_eq!(
                        reaching[i][u as usize],
                        r.has(t),
                        "{name}: {} reaches {}",
                        g.id(u),
                        g.id(t)
                    );
                }
            }
        }
    }
}
