//! Every map of the fixtures lays out: finite points, no two nodes of a layer overlapping, region
//! boxes apart (with the padding the viewer draws), each node in its box, same result twice.

use atlas_engine::{Engine, LIMIT, Scene, View};
use atlas_layout::{Layout, Node, Options, layout};
use atlas_model::Atlas;

const FIXTURES: [(&str, &str); 4] = [
    (
        "strata",
        include_str!("../../../fixtures/strata/atlas-data.json"),
    ),
    (
        "synth-small",
        include_str!("../../../fixtures/synth-small/atlas-data.json"),
    ),
    (
        "extract-mini",
        include_str!("../../../fixtures/extract-mini/atlas-data.json"),
    ),
    (
        "extract-svc",
        include_str!("../../../fixtures/extract-svc/atlas-data.json"),
    ),
];

fn input(s: &Scene<'_>) -> (Vec<Node>, Vec<(u32, u32)>) {
    // sizes like the viewer's: wider for longer names
    let nodes = s
        .nodes
        .iter()
        .map(|n| {
            let label = format!("{:?}", n.item);
            Node {
                w: 30.0 + 7.3 * (label.len() as f64 / 2.0),
                h: if n.rank == 0 { 34.0 } else { 30.0 },
                rank: n.rank,
                cluster: n.region as u32,
            }
        })
        .collect();
    let edges = s
        .edges
        .iter()
        .map(|e| (e.from as u32, e.to as u32))
        .collect();
    (nodes, edges)
}

fn check(what: &str, nodes: &[Node], edges: &[(u32, u32)], regions: usize, l: &Layout) {
    check_nodes(what, nodes, l);
    check_paths(what, edges, l);
    check_regions(what, nodes, regions, l);
}

fn check_nodes(what: &str, nodes: &[Node], l: &Layout) {
    let opt = Options::default();
    assert_eq!(l.nodes.len(), nodes.len(), "{what}");
    for p in &l.nodes {
        assert!(p.x.is_finite() && p.y.is_finite(), "{what}");
    }
    for i in 0..nodes.len() {
        for j in i + 1..nodes.len() {
            // a wide layer goes on several lines: nodes overlap only on the same line
            if nodes[i].rank != nodes[j].rank || (l.nodes[i].y - l.nodes[j].y).abs() > 0.5 {
                continue;
            }
            let gap = (l.nodes[i].x - l.nodes[j].x).abs() - (nodes[i].w + nodes[j].w) / 2.0;
            assert!(
                gap >= opt.node_sep - 0.01,
                "{what}: nodes {i} and {j} overlap ({gap})"
            );
        }
    }
}

fn check_paths(what: &str, edges: &[(u32, u32)], l: &Layout) {
    assert_eq!(l.edges.len(), edges.len(), "{what}");
    for pts in &l.edges {
        assert!(
            pts.len() >= 2 && pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()),
            "{what}"
        );
    }
}

fn check_regions(what: &str, nodes: &[Node], regions: usize, l: &Layout) {
    assert_eq!(l.clusters.len(), regions, "{what}");
    for a in 0..regions {
        for b in a + 1..regions {
            for p in &l.clusters[a].rects {
                for q in &l.clusters[b].rects {
                    let apart = p.x + p.w <= q.x + 0.01
                        || q.x + q.w <= p.x + 0.01
                        || p.y + p.h <= q.y + 0.01
                        || q.y + q.h <= p.y + 0.01;
                    assert!(apart, "{what}: regions {a} and {b} overlap: {p:?} {q:?}");
                }
            }
        }
    }
    for (i, n) in nodes.iter().enumerate() {
        let p = l.nodes[i];
        let inside = l.clusters[n.cluster as usize].rects.iter().any(|c| {
            p.x - n.w / 2.0 >= c.x - 0.01
                && p.x + n.w / 2.0 <= c.x + c.w + 0.01
                && p.y - n.h / 2.0 >= c.y - 0.01
                && p.y + n.h / 2.0 <= c.y + c.h + 0.01
        });
        assert!(inside, "{what}: node {i} outside its region");
    }
}

fn run(what: &str, s: &Scene<'_>) -> usize {
    let (nodes, edges) = input(s);
    let l = layout(&nodes, &edges, s.regions.len(), &Options::default());
    check(what, &nodes, &edges, s.regions.len(), &l);
    let again = layout(&nodes, &edges, s.regions.len(), &Options::default());
    assert_eq!(
        format!("{:?}", l),
        format!("{:?}", again),
        "{what}: not the same twice"
    );
    1
}

fn views<'a>(e: &'a Engine<'a>) -> Vec<(String, View<'a>)> {
    let n = e.history().len();
    let mut out: Vec<(String, View<'a>)> = (0..n).map(|i| (format!("s:{i}"), e.view(i))).collect();
    for b in 0..n {
        for h in b + 1..n {
            out.push((format!("d:{b}:{h}"), e.merged(b, h).view));
        }
    }
    out
}

#[test]
fn every_map_of_the_fixtures_lays_out() {
    let mut maps = 0;
    for (name, text) in FIXTURES {
        let atlas = Atlas::from_json(text).unwrap();
        let e = Engine::new(&atlas).unwrap();
        for (key, view) in views(&e) {
            for c in &view.snapshot.commands {
                let s = view.command_scene(&c.id, LIMIT).unwrap();
                maps += run(&format!("{name} {key} {}", c.id), &s);
            }
            maps += run(&format!("{name} {key} all"), &view.repo_scene(LIMIT));
        }
    }
    assert!(maps > 400, "{maps}");
}

/// Small limits force the cut and the fold on the fixtures.
#[test]
fn cut_and_folded_maps_lay_out() {
    let atlas = Atlas::from_json(FIXTURES[1].1).unwrap();
    let e = Engine::new(&atlas).unwrap();
    let view = e.view(e.history().len() - 1);
    for limit in [1, 5, 20] {
        for c in &view.snapshot.commands {
            let s = view.command_scene(&c.id, limit).unwrap();
            assert_eq!(s.shown, s.total.min(limit));
            let more: usize = s
                .nodes
                .iter()
                .filter_map(|n| match n.item {
                    atlas_engine::Item::More { count, .. } => Some(count),
                    _ => None,
                })
                .sum();
            assert_eq!(s.shown + more, s.total, "{} {limit}", c.id);
            run(&format!("{} {limit}", c.id), &s);
        }
        let s = view.repo_scene(limit);
        let crates: usize = s
            .nodes
            .iter()
            .filter_map(|n| match n.item {
                atlas_engine::Item::Crate { count, .. } => Some(count),
                _ => None,
            })
            .sum();
        assert_eq!(crates, view.snapshot.functions.len());
        run(&format!("all {limit}"), &s);
    }
}

/// A layer far wider than the wrap width goes on several lines and the map keeps a sane shape.
#[test]
fn wide_layers_wrap() {
    let mut nodes = vec![Node {
        w: 120.0,
        h: 34.0,
        rank: 0,
        cluster: 0,
    }];
    let mut edges = Vec::new();
    for i in 0..300u32 {
        nodes.push(Node {
            w: 140.0,
            h: 30.0,
            rank: 1,
            cluster: 1 + i % 7,
        });
        edges.push((0, i + 1));
    }
    let l = layout(&nodes, &edges, 8, &Options::default());
    check("wide", &nodes, &edges, 8, &l);
    assert!(l.width < 2600.0, "{}", l.width);
    let mut lines: Vec<i64> = l.nodes[1..].iter().map(|p| p.y.round() as i64).collect();
    lines.sort_unstable();
    lines.dedup();
    assert!(lines.len() >= 10, "{} lines", lines.len());
}
