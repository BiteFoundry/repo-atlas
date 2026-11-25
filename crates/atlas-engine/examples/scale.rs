//! Times the engine's steps on a large atlas (for example the 56k data from
//! `cargo run --release -p atlas-model --example synth`).
//! usage: cargo run --release -p atlas-engine --example scale -- <atlas-data.json>
use atlas_engine::{Engine, Graph};
use atlas_model::Atlas;
use std::time::Instant;

fn time<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    println!("{label:<32} {:>8.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    r
}

fn main() {
    let path = std::env::args().nth(1).expect("atlas-data.json");
    let text = std::fs::read_to_string(&path).expect("read");
    let atlas = time("parse", || Atlas::from_json(&text).expect("atlas"));
    let engine = time("engine", || Engine::new(&atlas).expect("engine"));
    let h = engine.history();
    let n = h.len();
    let last = time("snapshot(last)", || h.snapshot(n - 1));
    time("graph (own map)", || Graph::new(&last).len());
    let g = time("graph", || Graph::with_ids(&last, engine.ids(), |_| false));
    let root = g.node(&last.commands[0].root).expect("root");
    time("bfs x1", || g.bfs(root).order().len());
    time("bfs x310", || {
        last.commands
            .iter()
            .filter_map(|c| g.node(&c.root))
            .map(|r| g.bfs(r).order().len())
            .sum::<usize>()
    });
    let view = time("view(last)", || engine.view(n - 1));
    time("merged(last-1, last)", || {
        engine.merged(n - 2, n - 1).changes.len()
    });
    let id = *view.snapshot.functions.keys().nth(1234).expect("fn");
    time("kinship", || view.kinship(id).len());
    time("reach_counts (all commands)", || view.reach_counts().len());
    time("verdicts (all commits)", || engine.verdicts().len());
    time("diff(last-1, last)", || {
        engine.diff(n - 2, n - 1).impact.len()
    });
    time("diff(0, last)", || engine.diff(0, n - 1).impact.len());
    // last: it holds every snapshot at once
    time("snapshots(all)", || h.snapshots().len());
}
