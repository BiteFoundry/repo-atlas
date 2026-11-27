//! Times the steps of reading a large atlas as the CLI and the viewer's engine do them: parsing,
//! validate, the typed records, the packed form, the engine's parts, one view with its search
//! index, a comparison, and Session::from_packed (what the page does when it opens). Each step
//! shows its wall time, the CPU time of this thread (from /proc/thread-self/schedstat: what the
//! step itself took, less what other programs on a busy machine took from it; a step that uses
//! other threads shows only this thread's share) and how much the resident memory peaked above
//! where it was (from /proc/self/status).
//! usage: cargo run --release -p atlas-wasm --example phases -- <atlas-data.json> [runs]
use atlas_engine::{Engine, Ids, View};
use atlas_model::{Atlas, History};
use atlas_wasm::Session;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

fn kb(field: &str) -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find_map(|l| l.strip_prefix(field))
        .and_then(|v| v.trim().trim_end_matches(" kB").trim().parse().ok())
        .unwrap_or(0)
}

/// CPU time of this thread in ns.
fn cpu() -> u64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

fn time<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let rss = kb("VmRSS:");
    let c = cpu();
    let t = Instant::now();
    let r = f();
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let c = (cpu() - c) as f64 / 1e6;
    let peak = kb("VmHWM:");
    println!(
        "{label:<28} {ms:>8.1} ms  cpu {c:>8.1} ms  peak +{:>7} kB",
        peak.saturating_sub(rss)
    );
    r
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("atlas-data.json");
    let runs: usize = args.next().map_or(1, |s| s.parse().expect("runs"));
    for run in 0..runs {
        println!("run {}", run + 1);
        let text = time("read", || std::fs::read_to_string(&path).expect("read"));
        let value: serde_json::Value =
            time("parse Value", || serde_json::from_str(&text).expect("json"));
        let report = time("validate", || atlas_model::validate(&value));
        assert!(report.ok());
        drop(report);
        let atlas = time("Atlas::deserialize(Value)", || {
            Atlas::deserialize(&value).expect("atlas")
        });
        drop(atlas);
        drop(value);
        let atlas = time("Atlas::from_json", || {
            Atlas::from_json(&text).expect("atlas")
        });
        drop(text);
        let structure = time("packed::structure", || {
            atlas_model::packed::structure(&atlas)
        });
        time("History::new", || History::new(&atlas).len());
        time("Ids::new", || Arc::new(Ids::new(&atlas)));
        let engine = time("Engine::new", || Engine::new(&atlas).expect("engine"));
        let n = engine.history().len();
        let last = n - 1;
        let snap = time("snapshot(last)", || engine.history().snapshot(last));
        let view = time("View::with_ids(last)", || {
            View::with_ids(snap, engine.ids(), |_| false)
        });
        time("reach_counts", || view.reach_counts().len());
        time("prepare_search(all)", || view.prepare_search(usize::MAX));
        time("search(handler)", || view.search("handler").len());
        drop(view);
        if n > 1 {
            time("merged(last-1, last)", || {
                engine.merged(last - 1, last).changes.len()
            });
            time("diff(last-1, last)", || {
                engine.diff(last - 1, last).impact.len()
            });
            time("verdicts", || engine.verdicts().len());
        }
        drop(engine);
        drop(atlas);
        time("packed::decode", || {
            atlas_model::packed::decode(&structure)
                .expect("decode")
                .1
                .len()
        });
        let mut s = time("Session::from_packed", || {
            Session::from_packed(&structure).expect("session")
        });
        time("Session::meta", || s.meta().len());
        let key = format!("s:{last}");
        time("Session::commands", || {
            s.commands(&key).expect("commands").len()
        });
        time("Session::stats", || s.stats(&key).expect("stats").len());
        time("Session::repo_scene", || {
            s.repo_scene(&key, 400).expect("scene").len()
        });
        if n > 1 {
            let d = format!("d:{}:{last}", last - 1);
            time("Session::commands(d)", || {
                s.commands(&d).expect("commands").len()
            });
            time("Session::diff", || {
                s.diff(last - 1, last).expect("diff").len()
            });
        }
        drop(s);
    }
}
