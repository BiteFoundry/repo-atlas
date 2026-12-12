use super::cpp::cpp_case;
use super::workspace::{Case, Op, atlas, git};
use serde_json::{Value, json};
use std::fs;

#[test]
fn perf_mode_drops_a_small_gain_and_commits_a_large_one_listing_the_lost_call() {
    let case = Case::new(
        "perf",
        &[
            vec![Op::Write("bench.txt", "99\n".into())],
            vec![Op::Write("bench.txt", "80\n".into())],
        ],
    );
    // the optimization dropped the call from double to helper
    fs::write(case.side.join("head.json"), atlas(0, false)).unwrap();
    let metrics = case.side.join("metrics.json");
    let profile =
        r#"{"schema": "repo-atlas-metrics/1", "profile": {"demo::double": {"selfPct": 70.0}}}"#;
    fs::write(&metrics, profile).unwrap();
    let common = [
        "--mode",
        "perf",
        "--limit",
        "1",
        "--max-attempts",
        "2",
        "--metrics",
        metrics.to_str().unwrap(),
    ];

    let out = case.run(&common);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--mode perf needs --bench-bin or --bench-cmd"),
        "{stderr}"
    );
    assert!(
        !case.state("").exists(),
        "nothing is made before the options are known to be usable"
    );

    let bench = if cfg!(windows) {
        "type bench.txt"
    } else {
        "cat bench.txt"
    };
    let out = case.run(&[&common[..], &["--bench-cmd", bench]].concat());
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("1 of 1 candidates committed"),
        "{stdout}"
    );

    let log = case.log();
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(
        (&log[0]["candidate"], &log[0]["kind"]),
        (&json!("demo::double"), &json!("profile"))
    );
    assert_eq!(
        (&log[0]["outcome"], &log[0]["stage"]),
        (&json!("fail"), &json!(2))
    );
    let small = json!({"metric": "bench-cmd", "before": 100.0, "after": 99.0, "speedupPct": 1.0, "rssPct": null});
    assert_eq!(log[0]["bench"], small);
    assert_eq!(
        log[0]["reason"],
        "bench-cmd went from 100 to 99: 1.00% faster, and 5% is needed"
    );
    assert_eq!(log[1]["outcome"], "commit");
    assert_eq!(log[1]["bench"]["speedupPct"], 20.0);
    assert_eq!(
        log[1]["violations"].as_array().unwrap().len(),
        2,
        "{}",
        log[1]
    );
    assert_eq!(log[1]["violations"][0]["from"], "demo::double");
    assert!(
        case.prompt(1)
            .starts_with("Make the function `demo::double` in src/lib.rs faster.")
    );
    assert!(case.prompt(1).contains(&format!("Benchmark: {bench}\n")));
    assert!(case.prompt(1).contains("- profile: self 70%"));
    assert!(case.prompt(2).contains("1.00% faster, and 5% is needed"));

    let wt = case.worktree();
    assert_eq!(git(&wt, &["show", "HEAD:bench.txt"]), "80");
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%s"]),
        "atlas-harness(perf): demo::double"
    );
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

/// A google/benchmark JSON file of these repetitions, with the aggregate rows it adds.
fn gbench(times: &[f64]) -> String {
    let mut rows: Vec<Value> = (times.iter().enumerate())
        .map(|(i, t)| {
            json!({"name": "BM_Double", "run_type": "iteration", "repetitions": times.len(),
                "repetition_index": i, "real_time": t, "cpu_time": t, "time_unit": "ns"})
        })
        .collect();
    for aggregate in ["mean", "median", "stddev"] {
        rows.push(
            json!({"name": format!("BM_Double_{aggregate}"), "run_type": "aggregate",
            "aggregate_name": aggregate, "real_time": 1e9, "cpu_time": 1e9}),
        );
    }
    json!({"context": {"num_cpus": 8}, "benchmarks": rows}).to_string()
}

#[test]
fn cpp_perf_mode_reads_google_benchmark_and_drops_a_gain_within_the_noise() {
    let before = gbench(&[80.0, 120.0, 90.0, 130.0, 100.0, 140.0, 85.0, 125.0, 110.0]);
    let noisy = gbench(&[78.0, 118.0, 88.0, 128.0, 98.0, 95.0, 83.0, 123.0, 104.0]);
    let fast = gbench(&[50.0, 51.0, 52.0, 53.0, 54.0, 55.0, 56.0, 57.0, 58.0]);
    let steps = [
        vec![Op::Write("gbench.json", noisy)],
        vec![Op::Write("gbench.json", fast)],
    ];
    // the optimization dropped the call from double to helper
    let delta = json!({"schema": "repo-atlas-delta/1", "base": {"functions": 2, "edges": 1},
        "edges": {"demo::double": []}});
    let files = [("gbench.json", before.as_str())];
    let Some(case) = cpp_case("cpp-perf", &steps, &files, "Demo.doubles", delta) else {
        return;
    };
    // stands for a google/benchmark binary: whatever its arguments, it writes the worktree's
    // gbench.json where the harness asked for the output
    let out = case.state("gbench.json").display().to_string();
    let script = if cfg!(windows) {
        format!("@type gbench.json >\"{out}\"\r\n")
    } else {
        format!("cat gbench.json > \"{out}\"\n")
    };
    fs::write(case.script("gbench"), script).unwrap();
    let metrics = case.side.join("metrics.json");
    let profile =
        r#"{"schema": "repo-atlas-metrics/1", "profile": {"demo::double": {"selfPct": 70.0}}}"#;
    fs::write(&metrics, profile).unwrap();
    let out = case.run(&[
        "--mode",
        "perf",
        "--limit",
        "1",
        "--max-attempts",
        "2",
        "--metrics",
        metrics.to_str().unwrap(),
        "--gbench",
        &case.command("gbench"),
    ]);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("1 of 1 candidates committed"),
        "{stdout}"
    );

    let log = case.log();
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(
        (&log[0]["outcome"], &log[0]["stage"]),
        (&json!("fail"), &json!(2)),
        "{log:#?}"
    );
    // the medians of the nine iteration rows: the aggregate rows are not read
    let bench = &log[0]["bench"];
    assert_eq!(
        (&bench["metric"], &bench["before"], &bench["after"]),
        (&json!("gbench real_time"), &json!(110.0), &json!(98.0))
    );
    assert_eq!(
        log[0]["reason"],
        "the benchmark's change is within its noise: Mann-Whitney U p=0.402, and under 0.05 is needed"
    );
    assert_eq!(log[1]["outcome"], "commit", "{log:#?}");
    assert_eq!(log[1]["bench"]["after"], 54.0);
    assert!(log[1]["bench"]["pValue"].as_f64().unwrap() < 0.001);
    // the lost call is listed, and does not fail an optimization
    assert_eq!(
        log[1]["violations"][0]["from"], "demo::double",
        "{}",
        log[1]
    );
    assert!(case.prompt(2).contains(&format!(
        "Benchmark: {} --benchmark_repetitions=9",
        case.command("gbench")
    )));
    assert!(case.prompt(2).contains("within its noise"));
    let wt = case.worktree();
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%s"]),
        "atlas-harness(perf): demo::double"
    );
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}
