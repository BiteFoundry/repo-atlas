//! Times `atlas_model::validate` alone, without reading and parsing the JSON, the way 8단계 measured
//! it. Prints the time of each run; the shortest is the one to compare.
//! usage: cargo run --release -p atlas-model --example validate_time -- <atlas-data.json> [runs]
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: validate_time <atlas-data.json> [runs]");
        std::process::exit(2);
    };
    let runs: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let t = Instant::now();
    let data: serde_json::Value =
        serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{path}: {e}"));
    println!("parse    {:>8.1} ms", t.elapsed().as_secs_f64() * 1e3);
    for _ in 0..runs {
        let t = Instant::now();
        let report = atlas_model::validate(&data);
        println!(
            "validate {:>8.1} ms (errors {}, warnings {})",
            t.elapsed().as_secs_f64() * 1e3,
            report.errors.len(),
            report.warnings.len()
        );
    }
}
