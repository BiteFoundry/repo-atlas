//! The engine's steps on one atlas, each run several times: the least CPU time of this thread
//! (from /proc/thread-self/schedstat) and of wall time. The least is what the step costs when
//! nothing else takes the machine, so it compares builds on a busy machine better than one run.
//! usage: cargo run --release -p atlas-engine --example steps -- <atlas-data.json> [runs] [steps]
//! steps: a comma list of engine, history, ids, snapshot, view, reach, search, merged, diff,
//! verdicts, decode (default all), or `queries` alone: the hits of a fixed list of queries, to
//! check that two builds find the same
use atlas_engine::{Engine, Ids, View};
use atlas_model::{Atlas, History};
use std::time::Instant;

fn cpu() -> u64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

fn step<T>(label: &str, runs: usize, mut f: impl FnMut() -> T) {
    let (mut best_cpu, mut best_wall) = (f64::MAX, f64::MAX);
    for _ in 0..runs {
        let c = cpu();
        let t = Instant::now();
        let r = f();
        let wall = t.elapsed().as_secs_f64() * 1000.0;
        let c = (cpu() - c) as f64 / 1e6;
        drop(r);
        best_cpu = best_cpu.min(c);
        best_wall = best_wall.min(wall);
    }
    println!("{label:<22} cpu min {best_cpu:>8.1} ms  wall min {best_wall:>8.1} ms  ({runs} runs)");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("atlas-data.json");
    let runs: usize = args.next().map_or(5, |s| s.parse().expect("runs"));
    let only = args.next().unwrap_or_default();
    let on = |s: &str| only.is_empty() || only.split(',').any(|x| x == s);
    let text = std::fs::read_to_string(&path).expect("read");
    let atlas = Atlas::from_json(&text).expect("atlas");
    drop(text);
    let engine = Engine::new(&atlas).expect("engine");
    let last = engine.history().len() - 1;
    measure_snapshot(&engine, last, runs, on);
    if last > 0 {
        measure_changes(&engine, last, runs, on);
    }
    if only == "queries" {
        print_queries(engine.view(last));
        return;
    }
    if on("nearest") {
        measure_nearest(engine.view(last), runs);
    }
    if on("decode") {
        let structure = atlas_model::packed::structure(&atlas);
        step("packed::decode", runs, || {
            atlas_model::packed::decode(&structure).expect("decode")
        });
    }
}

fn measure_snapshot(engine: &Engine<'_>, last: usize, runs: usize, on: impl Fn(&str) -> bool) {
    let atlas = engine.atlas();
    if on("engine") {
        step("Engine::new", runs, || Engine::new(atlas).expect("engine"));
    }
    if on("history") {
        step("History::new", runs, || History::new(atlas));
    }
    if on("ids") {
        step("Ids::new", runs, || Ids::new(atlas));
    }
    if on("snapshot") {
        step("snapshot(last)", runs, || engine.history().snapshot(last));
    }
    if on("view") {
        step("view(last)", runs, || engine.view(last));
    }
    if on("reach") {
        let v = engine.view(last);
        step("reach_counts", runs, || v.reach_counts());
    }
    if on("search") {
        step("search index", runs, || {
            let v: View<'_> = engine.view(last);
            v.prepare_search(usize::MAX);
            v
        });
    }
}

fn measure_changes(engine: &Engine<'_>, last: usize, runs: usize, on: impl Fn(&str) -> bool) {
    if on("merged") {
        step("merged(last-1, last)", runs, || {
            engine.merged(last - 1, last)
        });
    }
    if on("diff") {
        step("diff(last-1, last)", runs, || engine.diff(last - 1, last));
    }
    if on("verdicts") {
        step("verdicts", runs, || engine.verdicts());
    }
}

fn print_queries(v: View<'_>) {
    // every hit of a fixed list of queries, to compare builds: words of function names and
    // summaries, and a few Korean and mixed ones
    let mut qs: Vec<String> = [
        "handler",
        "삭제하면 어디서",
        "fsync한다",
        "replayed",
        "compaction",
        "read write",
        "points search",
        "configuration loading",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for f in v.snapshot.functions.values().step_by(97) {
        qs.push(f.name.clone());
        if let Some(s) = &f.summary {
            qs.push(s.split_whitespace().take(3).collect::<Vec<_>>().join(" "));
        }
    }
    for q in qs.iter().take(400) {
        let hits: Vec<String> = v
            .search(q)
            .iter()
            .map(|h| format!("{}={}", h.function.id, h.score))
            .collect();
        println!("{q}\t{}", hits.join(" "));
    }
}

fn measure_nearest(v: View<'_>, runs: usize) {
    // nearest_command against the first of kinship, for every function; and their times
    let ids: Vec<&str> = v.snapshot.functions.keys().copied().collect();
    let differ = ids
        .iter()
        .filter(|id| v.nearest_command(id) != v.kinship(id).into_iter().next())
        .count();
    println!(
        "nearest_command = kinship[0]: {} of {} differ",
        differ,
        ids.len()
    );
    let some: Vec<&str> = ids.iter().copied().step_by(ids.len() / 200 + 1).collect();
    step("kinship x200", runs, || {
        some.iter().map(|id| v.kinship(id).len()).sum::<usize>()
    });
    step("nearest_command x200", runs, || {
        some.iter()
            .filter(|id| v.nearest_command(id).is_some())
            .count()
    });
}
