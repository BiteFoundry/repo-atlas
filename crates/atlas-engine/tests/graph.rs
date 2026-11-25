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
    for name in ["strata", "synth-small", "extract-svc"] {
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

/// The backward search and the forward walk give what a forward search from every node gives:
/// the same (steps, indirect crossings, target) and the same path.
#[test]
fn toward_and_walk_match_forward_search() {
    for name in ["strata", "synth-small", "extract-svc"] {
        let s = snapshot(name);
        // hiding dyn edges checks that both directions skip the same edges
        for g in [
            Graph::new(&s),
            Graph::with_hidden(&s, |e| e.kind == atlas_model::schema::EdgeKind::Dyn),
        ] {
            let all: Vec<Node> = g.functions().collect();
            for step in [1usize, 5, 13] {
                let targets: Vec<Node> = all.iter().rev().step_by(step).copied().collect();
                let t = g.toward(&targets);
                for &u in &all {
                    let r = g.bfs(u);
                    let mut want: Option<(u32, u32, usize)> = None;
                    for (i, &x) in targets.iter().enumerate() {
                        if let Some(st) = r.get(x)
                            && want.is_none_or(|(d, ind, _)| (st.d - 1, st.ind) < (d, ind))
                        {
                            want = Some((st.d - 1, st.ind, i));
                        }
                    }
                    let got = (t.hops[u as usize] != u32::MAX).then(|| {
                        (
                            t.hops[u as usize],
                            t.ind[u as usize],
                            t.first[u as usize] as usize,
                        )
                    });
                    assert_eq!(got, want, "{name}: node {}", g.id(u));
                    if let Some((_, _, i)) = want {
                        let (nodes, edges) = g.walk(u, &t).expect("reachable");
                        let (bn, be) = r.chain(targets[i]);
                        assert_eq!(nodes, bn, "{name}: path from {}", g.id(u));
                        assert!(edges.iter().zip(&be).all(|(a, b)| std::ptr::eq(*a, *b)));
                    }
                }
            }
        }
    }
}

#[test]
fn reach_counts_match_forward_search() {
    for name in ["strata", "synth-small", "extract-svc"] {
        let s = snapshot(name);
        let g = Graph::with_hidden(&s, |e| e.kind == atlas_model::schema::EdgeKind::Dyn);
        // more than 64 starts, so a second batch runs, and one unknown start
        let mut starts: Vec<Option<Node>> = g.functions().map(Some).collect();
        starts.extend(starts.clone());
        starts.insert(3, None);
        let got = g.reach_counts(&starts);
        for (i, s) in starts.iter().enumerate() {
            let want = s.map_or((0, 0), |n| {
                let r = g.bfs(n);
                (
                    r.order().len() as u32,
                    r.order()
                        .iter()
                        .map(|&m| r.get(m).expect("reached").d)
                        .max()
                        .unwrap_or(0),
                )
            });
            assert_eq!(got[i], want, "{name}: start {i}");
        }
    }
}

/// A graph built through the atlas's numbers is the same graph as one with its own id map.
#[test]
fn shared_ids_give_the_same_graph() {
    for name in ["strata", "synth-small", "extract-mini", "extract-svc"] {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name)
            .join("atlas-data.json");
        let atlas = Atlas::from_json(&std::fs::read_to_string(p).unwrap()).unwrap();
        let ids = std::sync::Arc::new(atlas_engine::Ids::new(&atlas));
        let h = History::new(&atlas);
        for i in 0..h.len() {
            let s = h.snapshot(i);
            let (a, b) = (Graph::new(&s), Graph::with_ids(&s, &ids, |_| false));
            assert_eq!(a.len(), b.len(), "{name} {i}");
            for n in 0..a.len() as Node {
                assert_eq!(a.id(n), b.id(n));
                assert_eq!(b.node(a.id(n)), Some(n));
                let out = |g: &Graph<'_>| -> Vec<(Node, usize)> {
                    g.out(n)
                        .map(|(t, e)| (t, std::ptr::from_ref(e) as usize))
                        .collect()
                };
                assert_eq!(out(&a), out(&b), "{name} {i}: edges of {}", a.id(n));
            }
            assert_eq!(b.node("no such function"), None);
        }
    }
}
