//! What v0.9.0 adds to a run: its status, live progress, a coverage sidecar, retries on top of the
//! last edits, and the fallback from instructions to wall time. On the project of `v057_rsi`, and
//! on a small Git repository for version 1.
use super::v057_rsi::{Project, failure, read, success, text, value};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

/// The holdout of `with_holdout`, and what it measures when it is slow.
const SECRETS: [&str; 2] = ["secretcase", "987654"];

/// Adds a holdout, which `HOLDOUT` makes slow or broken after a change.
fn with_holdout() -> Project {
    let mut p = Project::new();
    p.config = (p.config).replace("\"{measure_out}\"]", "\"{measure_out}\", \"{workload}\"]");
    let train = p.config[p.config.find("[[workloads]]").unwrap()..].to_owned();
    p.config += &train.replace("\"train\"", "\"secretcase\"\nholdout = true");
    p.set("rsi", "max_attempts = 2");
    p
}
/// A new run. The export folder belongs to the one before it.
fn run(p: &Project, args: &[&str]) {
    let _ = fs::remove_dir_all(p.dir.join("export"));
    success(p.cmd("run", args));
}
fn harness(dir: &Path, args: &[&str]) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    let out = c.current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", text(&out));
    String::from_utf8(out.stdout).unwrap()
}
/// The status of the last run, and the page for people.
fn status(dir: &Path, path: &str) -> (Value, String) {
    let v = harness(dir, &["status", path, "--format", "json"]);
    let page = harness(dir, &["status", path]);
    hides(&v, &SECRETS);
    hides(&page, &SECRETS);
    (serde_json::from_str(&v).unwrap(), page)
}
#[track_caller]
fn hides(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
}
fn events(file: &Path) -> Vec<Value> {
    (read(file).lines())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
fn names(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect()
}
fn of<'a>(events: &'a [Value], name: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["event"] == name).collect()
}
fn set_json(file: &Path, key: &str, v: Value) {
    let mut all = value(file);
    all[key] = v;
    fs::write(file, all.to_string()).unwrap();
}

#[test]
fn status_follows_a_run_from_s0_to_its_report() {
    let mut p = with_holdout();
    // The baseline has a change already, so the holdout can break while it is measured.
    let source = p.dir.join("src/product/core/a.cc");
    fs::write(&source, read(&source) + " // gain").unwrap();
    p.env = vec![("HOLDOUT", "crash".into())];
    success(p.cmd("run", &["--build-only"]));
    let (v, page) = status(&p.dir, "state");
    assert_eq!(
        (&v["layout"], &v["state"]),
        (&json!("v2"), &json!("partial_s0"))
    );
    assert_eq!(v["completedStages"].as_array().unwrap().len(), 4, "{v}");
    assert!(page.contains("state: partial_s0"), "{page}");

    let live = p.dir.join("live.jsonl");
    let go_on = [
        "--resume",
        "--baseline-only",
        "--progress-jsonl",
        "live.jsonl",
    ];
    failure(p.cmd("run", &go_on), "secretcase");
    let (v, page) = status(&p.dir, "state");
    assert_eq!(v["state"], "failed_s0", "{v}");
    assert_eq!(v["failedPhase"], "measure_baseline");
    assert_eq!(v["failedDetail"], "baseline_measurement_failed");
    assert!(page.contains("baseline_measurement_failed"), "{page}");
    hides(&read(&live), &["secretcase", "broke", "exit"]);
    let told = events(&live);
    let failed = of(&told, "s0_stage_done").pop().unwrap();
    assert_eq!(failed["error"], "baseline_measurement_failed");
    assert_eq!(told.last().unwrap()["stopReason"], "error");

    p.env.clear();
    success(p.cmd("run", &go_on));
    assert_eq!(names(&events(&live)).last(), Some(&"run_end"));
    let (v, _) = status(&p.dir, "state");
    assert_eq!(v["state"], "completed", "{v}");
    let reason = v["stopReason"].clone();

    // The run goes on, with the report of the stop before it still there.
    let budget = p.private().join("budget.json");
    set_json(&budget, "stopReason", Value::Null);
    let run = p.private().parent().unwrap().to_owned();
    for slot in ["slot-0-1", "slot-1-1", "slot-2-1"] {
        fs::create_dir_all(run.join("work").join(slot)).unwrap();
    }
    let log = p.private().join("log.jsonl");
    let row = json!({"round": 1, "outcome": "reject", "slot": "slot-0-1"});
    fs::write(&log, format!("{}{row}\n", read(&log))).unwrap();
    let passed = p.private().join("work-host/slot-1-1/attempt-1");
    fs::create_dir_all(&passed).unwrap();
    fs::write(passed.join("row.json"), "{}").unwrap();
    let (v, page) = status(&p.dir, "state");
    assert_eq!(
        (&v["state"], &v["phase"]),
        (&json!("in_progress_rsi"), &json!("optimize"))
    );
    assert_eq!((&v["rejected"], &v["committed"]), (&json!(1), &json!(0)));
    assert_eq!(v["unrecordedSlots"], json!(["slot-2-1"]));
    assert!(page.contains("unrecorded slots: slot-2-1"), "{page}");
    set_json(&budget, "stopReason", json!("max_rounds"));
    let (v, _) = status(&p.dir, "state");
    assert_eq!(
        (&v["state"], &v["phase"]),
        (&json!("in_progress_rsi"), &json!("finalizing"))
    );
    assert_ne!(v["stopReason"], reason);
}

#[test]
fn progress_tells_of_a_run_but_not_of_its_holdouts() {
    let mut p = with_holdout();
    p.set("gate", "final_verify = true");
    run(&p, &[]);
    let print = p.private().join("run_fingerprint.json");
    let plain = read(&print);
    hides(&plain, &["coverage"]);
    // A run without progress goes on with it: that is no part of the fingerprint.
    success(p.cmd("run", &["--resume", "--progress-jsonl", "late.jsonl"]));
    assert_eq!(read(&print), plain);
    assert_eq!(events(&p.dir.join("late.jsonl"))[0]["resume"], true);

    let live = p.dir.join("live.jsonl");
    let told = ["--progress-jsonl", "live.jsonl"];
    run(&p, &told);
    let all = events(&live);
    let stages = of(&all, "attempt_stage");
    let stages: Vec<_> = stages
        .iter()
        .map(|e| e["stage"].as_str().unwrap())
        .collect();
    assert_eq!(stages, ["agent", "build", "benchmark", "tests", "index"]);
    let s0 = of(&all, "s0_stage_start").len();
    assert!(s0 >= 6 && of(&all, "s0_stage_done").len() == s0);
    let rest: Vec<_> = (names(&all).into_iter())
        .filter(|n| !n.starts_with("s0_") && *n != "attempt_stage")
        .collect();
    assert_eq!(
        rest,
        [
            "run_start",
            "round_start",
            "attempt_start",
            "attempt_done",
            "candidate_promote",
            "round_end",
            "final_verify_start",
            "final_verify_done",
            "run_end"
        ]
    );
    let current = value(p.private().join("current.json"));
    assert_eq!(
        of(&all, "candidate_promote")[0]["snapshotId"],
        current["snapshotId"]
    );
    assert_eq!(of(&all, "round_end")[0]["promoted"], 1);
    assert_eq!(of(&all, "final_verify_done")[0]["passed"], true);

    // The same run adds to its file. No other run, and no other file, does.
    let before = read(&live);
    let resume = ["--resume", "--progress-jsonl", "live.jsonl"];
    success(p.cmd("run", &resume));
    let after = read(&live);
    let added = after.strip_prefix(&before).unwrap();
    let again: Value = serde_json::from_str(added.lines().next().unwrap()).unwrap();
    assert_eq!(again["resume"], true);
    assert_eq!(again["runId"], events(&live)[0]["runId"]);
    let _ = fs::remove_dir_all(p.dir.join("export"));
    failure(p.cmd("run", &told), "--progress-jsonl");
    p.env = vec![("HOLDOUT", "slow".into())];
    run(&p, &["--progress-jsonl", "slow.jsonl"]);
    failure(p.cmd("run", &resume), "the progress of another run");
    fs::write(p.dir.join("notes.txt"), "mine\n").unwrap();
    failure(
        p.cmd("run", &["--resume", "--progress-jsonl", "notes.txt"]),
        "not a atlas-harness-progress/1 file",
    );
    assert_eq!(read(p.dir.join("notes.txt")), "mine\n");
    assert_eq!(read(&live), after);
    failure(
        p.cmd("run", &["--resume", "--progress-jsonl", "src/live.jsonl"]),
        "overlaps",
    );

    p.env = vec![("HOLDOUT", "crash".into())];
    run(&p, &["--progress-jsonl", "crash.jsonl"]);
    for (file, reason) in [("slow", "holdout_regression"), ("crash", "holdout_failed")] {
        let file = p.dir.join(file).with_extension("jsonl");
        hides(
            &read(&file),
            &["secretcase", "987654", "987", "broke", "exit"],
        );
        let all = events(&file);
        let done = of(&all, "attempt_done");
        assert_eq!(done.len(), 2);
        assert!(done.iter().all(|e| e["reason"] == reason), "{done:?}");
        assert_eq!(of(&all, "final_verify_done")[0]["passed"], Value::Null);
    }

    let report = value(p.dir.join("export/report.json"));
    let memory = &report["memory"];
    assert_eq!(
        (&memory["enabled"], &memory["retryMemory"]),
        (&json!(true), &json!(false))
    );
    assert!(memory["loadedEntries"].as_u64() > Some(0), "{memory}");
    assert!(memory["writtenEntries"].is_u64() && memory["demotedCandidates"].is_array());
    for row in report["rows"].as_array().unwrap() {
        let ts = row["ts"].as_str().unwrap_or_default();
        assert!(ts.len() == 20 && ts.ends_with('Z'), "{row}");
        assert!(row["elapsedSeconds"].is_number(), "{row}");
    }
}

/// A coverage sidecar with `rest`.
fn coverage(p: &Project, file: &str, rest: &str) {
    let v = format!(r#"{{"schema":"repo-atlas-coverage/1",{rest}}}"#);
    fs::write(p.dir.join(file), v).unwrap();
}

#[test]
fn only_a_test_that_ran_gives_high_confidence() {
    let p = Project::indexed();
    let metrics =
        json!({"schema": "repo-atlas-metrics/1", "profile": {"core::hot0": {"selfPct": 90}}});
    fs::write(p.dir.join("metrics.json"), metrics.to_string()).unwrap();
    let page = |rest: &str| {
        coverage(&p, "cov.json", rest);
        let args = [
            "triage",
            "atlas.json",
            "--mode",
            "perf",
            "--limit",
            "1",
            "--metrics",
        ];
        let own = [
            "metrics.json",
            "--coverage",
            "cov.json",
            "--brief",
            "--format",
            "markdown",
        ];
        harness(&p.dir, &[&args[..], &own].concat())
    };
    let mapped = page(r#""tests":[{"id":"suite","mappedFiles":["core/a.cc"]}]"#);
    assert!(mapped.contains("core::hot0"), "{mapped}");
    assert!(mapped.contains("suite [file_map]"), "{mapped}");
    assert!(mapped.contains("confidence: medium"), "{mapped}");
    let ran = page(r#""symbols":["core::hot0"],"tests":[{"id":"suite","symbolIndices":[0]}]"#);
    assert!(ran.contains("confidence: high"), "{ran}");
    let none = page(r#""observedFiles":["core/other.cc"]"#);
    assert!(none.contains("tests: 0 (reason: out_of_scope)"), "{none}");
}

#[test]
fn a_run_holds_on_to_its_coverage_sidecar() {
    let mut p = Project::indexed();
    let hot =
        |id: &str| format!(r#""symbols":["{id}"],"tests":[{{"id":"suite","symbolIndices":[0]}}]"#);
    // An atlas with other ids, a sidecar with those of S0.
    let other = read(p.dir.join("atlas.json")).replace("\"core::", "\"external::");
    fs::write(p.dir.join("other.json"), other).unwrap();
    coverage(&p, "secretcov.json", &hot("core::hot0"));
    let plain = p.config.clone();
    p.set("rsi", "coverage = \"secretcov.json\"");
    let candidates = ["--atlas", "other.json", "--atlas-mode", "candidates-only"];
    run(&p, &[&candidates[..], &["--seed", "core::hot0"]].concat());
    let picked = value(p.private().join("round-1.json"));
    assert_eq!(
        (&picked[0]["id"], &picked[0]["tests"]),
        (&json!("core::hot0"), &json!(1)),
        "{picked}"
    );
    assert!(read(p.dir.join("prompts.log")).contains("suite"));

    run(&p, &["--baseline-only"]);
    let print = value(p.private().join("run_fingerprint.json"));
    assert_eq!(print["coverageSidecarSha256"].as_str().unwrap().len(), 64);
    success(p.cmd("run", &["--resume", "--baseline-only"]));
    let kept = read(p.dir.join("secretcov.json"));
    coverage(&p, "secretcov.json", &hot("core::sum0"));
    failure(p.cmd("run", &["--resume"]), "run fingerprint mismatch");
    fs::write(p.dir.join("secretcov.json"), kept).unwrap();
    success(p.cmd("run", &["--resume"]));
    // The option goes before the configuration, relative to the current folder.
    failure(p.cmd("run", &["--coverage", "gone.json"]), "gone.json");

    let absolute = p.dir.join("secretcov.json").display().to_string();
    for path in ["secretcov.json", &absolute.replace('\\', "/")] {
        p.config.clone_from(&plain);
        p.set("rsi", &format!("coverage = \"{path}\""));
        let v = p.plan(&["--redact"]).to_string();
        assert!(v.contains("\"coverage\":"), "{v}");
        hides(&v, &["secretcov"]);
    }
}

#[cfg(unix)]
mod unix {
    use super::super::workspace::{Case, LIB, Op};
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The first change of a file wins nothing, a second one on top of it does.
    const TWO_STEPS: &str = "f=$(grep -l '// gain' product/core/*.cc)
grep -q '// half' $f || { sed 's|// gain|// half|' $f > {tmp} && cat {tmp} > $f; rm {tmp}; }";

    fn two_steps(p: &Project) -> (&'static str, String) {
        let tmp = p.dir.join("edit.tmp").display().to_string();
        ("AGENT_SH", TWO_STEPS.replace("{tmp}", &tmp))
    }
    fn script(file: &Path, body: &str) {
        fs::write(file, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    /// The prompts of the agent, one for each attempt.
    fn prompts(p: &Project) -> Vec<String> {
        let all = read(p.dir.join("prompts.log"));
        let heads: Vec<_> = all
            .match_indices("Previous attempt")
            .map(|(i, _)| i)
            .collect();
        assert!(heads.len() < 2, "{all}");
        heads.first().map_or_else(
            || vec![all.clone()],
            |&i| vec![all[..i].into(), all[i..].into()],
        )
    }

    #[test]
    fn a_second_attempt_builds_on_the_first() {
        let mut p = with_holdout();
        p.env = vec![two_steps(&p)];
        run(&p, &[]);
        let log = p.log();
        assert_eq!(
            (&log[1]["outcome"], &log[2]["outcome"]),
            (&json!("reject"), &json!("commit")),
            "{log:?}"
        );
        assert_eq!(log[2]["attempt"], 2);
        // The patch has both steps, against the parent.
        let code = read(p.private().join("snapshots/s1/src/product/core/a.cc"));
        assert!(code.contains("// half // gain"), "{code}");
        let patch = read(p.dir.join("export/accepted.patch"));
        assert!(patch.contains("// half // gain"), "{patch}");
        assert_eq!(log[2]["stats"], log[1]["stats"]);
        let [_, second] = &prompts(&p)[..] else {
            panic!()
        };
        for part in [
            "Previous attempt kept in workspace",
            "Kept edits:\n1 file",
            "Train measurements:\n- train",
        ] {
            assert!(second.contains(part), "{part}: {second}");
        }
        hides(second, &["You start clean", "secretcase"]);

        // What was lost to a crash is not carried over to the resumed run.
        fs::remove_file(p.dir.join("prompts.log")).unwrap();
        let never = "f=$(grep -l '// gain' product/core/*.cc); sed 's|// gain|// half|' $f > T && cat T > $f; rm T";
        let tmp = p.dir.join("edit.tmp").display().to_string();
        p.env = vec![("AGENT_SH", never.replace('T', &tmp))];
        run(&p, &[]);
        let log = p.private().join("log.jsonl");
        let first: String = read(&log)
            .lines()
            .take(2)
            .map(|l| format!("{l}\n"))
            .collect();
        fs::write(&log, first).unwrap();
        set_json(&p.private().join("budget.json"), "stopReason", Value::Null);
        set_json(&p.private().join("budget.json"), "round", json!(1));
        fs::remove_file(p.dir.join("prompts.log")).unwrap();
        success(p.cmd("run", &["--resume"]));
        let all = read(p.dir.join("prompts.log"));
        assert!(
            all.contains("You start clean from the parent snapshot"),
            "{all}"
        );
        hides(&all, &["kept in workspace"]);
        assert_eq!(p.log().len(), 3);
    }

    #[test]
    fn a_retry_after_a_holdout_or_a_timeout_starts_clean() {
        let mut p = with_holdout();
        p.env = vec![("HOLDOUT", "slow".into())];
        run(&p, &[]);
        let slow = p.log();
        // Only a measurement of a changed binary hangs.
        let line = p.config.lines().find(|l| l.starts_with("benchmark = "));
        let line = line.unwrap().to_owned();
        let inner = line.trim_start_matches("benchmark = [").to_owned();
        let hang =
            r#"benchmark = ["sh", "-c", '[ "$(cat "$3")" = 100 ] || sleep 60; exec "$@"', "sh", "#;
        p.config = (p.config.replace(&line, &format!("{hang}{inner}"))).replace(
            "command_timeout_seconds = 60",
            "command_timeout_seconds = 5",
        );
        p.env.clear();
        run(&p, &[]);
        for rows in [slow, p.log()] {
            assert_eq!(rows.len(), 3, "{rows:?}");
            // Had the first change been kept, there would be two.
            let source = |row: &Value| row["identity"]["sourceSha256"].clone();
            assert_eq!(source(&rows[1]), source(&rows[2]), "{rows:?}");
            assert!(source(&rows[1]).is_string());
            assert_eq!(rows[2]["outcome"], "reject");
        }
        let all = read(p.dir.join("prompts.log"));
        assert_eq!(
            all.matches("You start clean from the parent snapshot")
                .count(),
            2,
            "{all}"
        );
        hides(&all, &["kept in workspace", "secretcase", "987654"]);
    }

    /// A hyperfine that times the program by the number in it. HF says what it knows of instructions:
    /// all, none, or none from the second call on, with ("gone") or without ("quiet") an error.
    const HYPERFINE: &str = r##"here="$(dirname "$0")"
echo "$5" >> "$here/hf.log"
calls=$(wc -l < "$here/hf.log")
instructions=,\"instructions\":
case "$HF:$5" in
  none:instructions*) echo "Error: unknown metric 'instructions'" >&2; exit 1;;
  gone:instructions*) [ "$calls" -gt 1 ] && { echo "Error: unknown metric 'instructions'" >&2; exit 1; };;
  quiet:*) [ "$calls" -gt 1 ] && instructions=;;
esac
case "$5" in instructions*) ;; *) instructions=;; esac
out="$7"
eval "$8" || exit 1
eval "set -- $8"
for bin; do :; done
n=$(cat "$bin")
[ -z "$instructions" ] || instructions="$instructions{\"value\":$n}"
echo "{\"results\":[{\"measurements\":[{\"time_wall_clock\":{\"value\":$n}$instructions}]}]}" > "$out""##;

    #[test]
    fn a_host_without_instructions_is_timed_by_the_clock() {
        let mut p = Project::new();
        p.set("gate", "final_verify = true");
        script(&p.dir.join("bin/hyperfine"), HYPERFINE);
        let line = p.config.lines().find(|l| l.starts_with("benchmark = "));
        p.config =
            (p.config.replace(line.unwrap(), "")).replace("\"{out}\"'", "\"{out}\" \"{bin}\"'");
        let log = p.dir.join("bin/hf.log");
        let all = "instructions,time_wall_clock,memory_peak_resident";
        let mut measured = |hf: &str| {
            let _ = fs::remove_file(&log);
            p.env = vec![("HF", hf.into())];
            run(&p, &[]);
            let asked: Vec<String> = read(&log).lines().map(str::to_owned).collect();
            let baseline = value(p.private().join("baseline-summary.json"));
            let page = harness(&p.dir, &["report", "export"]);
            (asked, baseline, p.log()[1].clone(), page)
        };
        let (asked, baseline, row, page) = measured("none");
        // One question, not one for each trial.
        assert_eq!(asked[0], all);
        assert!(
            asked.len() > 2
                && asked[1..]
                    .iter()
                    .all(|m| m == "time_wall_clock,memory_peak_resident"),
            "{asked:?}"
        );
        let trial = &baseline["workloads"][0];
        assert_eq!(
            (&trial["metric"], &trial["requestedMetric"]),
            (&json!("wall"), &json!("instructions")),
            "{baseline}"
        );
        assert_eq!(row["outcome"], "commit", "{row}");
        let w = &row["workloads"][0];
        assert_eq!(
            (&w["timeMetric"], &w["requestedTimeMetric"]),
            (&json!("wall"), &json!("instructions"))
        );

        for part in [
            "(requested instructions — fell back to wall)",
            "| wall (instructions) | +20.00% (+20.00..+20.00%) |",
            "| 1 file +1 -1 |",
            "- memory: enabled true · retryMemory false · loadedEntries 0 · writtenEntries 1",
        ] {
            assert!(page.contains(part), "{part}: {page}");
        }

        let (asked, _, row, _) = measured("all");
        assert!(asked.iter().all(|m| m == all), "{asked:?}");
        assert_eq!(row["workloads"][0]["timeMetric"], "instructions", "{row}");
        for hf in ["gone", "quiet"] {
            let (asked, baseline, row, page) = measured(hf);
            assert_eq!(baseline["workloads"][0]["metric"], "instructions");
            assert!(
                asked.len() > 1 && asked.iter().all(|m| m == all),
                "{asked:?}"
            );
            assert_eq!(row["outcome"], "reject", "{row}");
            assert!(
                row["reason"].as_str().unwrap().contains("instructions"),
                "{row}"
            );
            assert!(page.contains("skipped (no_winner)"), "{page}");
        }
    }

    /// Version 1: the first change wins nothing. The second is faster, but not with the holdout input.
    #[test]
    fn a_git_run_keeps_its_edits_and_its_secrets() {
        let step = |mark: &str| vec![Op::Write("src/lib.rs", format!("{LIB}// {mark}\n"))];
        let c = Case::new("v090-git", &[step("half"), step("fast"), step("fast")]);
        let mut atlas = value(c.side.join("base.json"));
        for f in atlas["base"]["functions"].as_array_mut().unwrap() {
            f["hash"] = json!(atlas_model::hash::body_hash(f["code"].as_str().unwrap()));
        }
        fs::write(c.side.join("base.json"), atlas.to_string()).unwrap();
        for (name, body) in [
            (
                "release",
                r#"mkdir -p "$(dirname "$1")"; n=100; grep -q fast src/lib.rs && n=60; echo $n > "$1""#,
            ),
            ("work", "echo 4"),
            (
                "hyperfine",
                r#"case "$5" in instructions*) echo "Error: unknown metric 'instructions'" >&2; exit 1;; esac
out="$7"; cmd="$8"
eval "set -- $cmd"; for bin; do :; done; n=$(cat "$bin")
case "$cmd" in *private-input*) [ "$n" = 100 ] || n=9876;; esac
echo "{\"results\":[{\"measurements\":[{\"time_wall_clock\":{\"value\":$n}}]}]}" > "$out""#,
            ),
        ] {
            script(&c.side.join(name), body);
        }
        fs::copy(c.side.join("base.json"), c.side.join("head.json")).unwrap();
        let config = r#"version = 1
[target]
objective = "runtime"
max_rounds = 1
candidates_per_round = 1
max_attempts = 2
coverage = "cov.json"
[build]
build_cmd = 'release "{target_dir}/demo"'
release_bin = "{target_dir}/demo"
test_cmd = "true"
[gate]
ab_pairs = 6
final_verify = true
[[workloads]]
name = "train"
cmd = "work {bin}"
oracle = "stdout-equal"
"#;
        let sealed = "[[workloads]]\nname = \"sealed\"\ncmd = \"work private-input {bin}\"\noracle = \"stdout-equal\"\nholdout = true\n";
        fs::write(
            c.side.join("cov.json"),
            r#"{"schema":"repo-atlas-coverage/1","symbols":["demo::double"],"tests":[{"id":"suite","symbolIndices":[0]}]}"#,
        )
        .unwrap();
        let file = c.side.join("rsi.toml");
        let run = |extra: &[&str]| -> Output {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
            cmd.current_dir(&c.side)
                .arg("run")
                .arg(&c.repo)
                .arg("--config")
                .arg(&file);
            cmd.args([
                "--agent-cmd",
                &c.command("agent"),
                "--target",
                "demo::double",
            ]);
            cmd.arg("--atlas").arg(c.side.join("base.json"));
            cmd.arg("--control-bin")
                .arg(super::super::p4_rsi::control());
            cmd.args(["--atlas-cmd", &c.command("build")]);
            cmd.arg("--target-dir")
                .arg(c.side.join("build"))
                .args(extra);
            let path = std::env::var("PATH").unwrap();
            cmd.env("PATH", format!("{}:{path}", c.side.display()));
            cmd.env_remove("CARGO_TARGET_DIR").output().unwrap()
        };
        let secrets = ["sealed", "private-input", "9876", "-9776"];
        fs::write(&file, format!("{config}{sealed}")).unwrap();
        let told = ["--progress-jsonl", "live.jsonl"];
        success(run(&told));
        let rows = c.log();
        let first = &rows[0]["workloads"][0];
        assert_eq!(first["requestedTimeMetric"], "instructions", "{first}");
        assert_eq!(first["timeMetric"], "wall");
        let second = c.prompt(2);
        for part in [
            "Kept edits in worktree:\n",
            "1 file changed",
            "Your edits remain in the worktree",
            "Train measurements:",
            "suite", // of the coverage sidecar
        ] {
            assert!(second.contains(part), "{part}: {second}");
        }
        hides(&second, &secrets);

        let live = c.side.join("live.jsonl");
        hides(&read(&live), &secrets);
        let all = events(&live);
        let kinds: Vec<_> = (names(&all).into_iter())
            .filter(|n| *n != "attempt_stage")
            .collect();
        assert_eq!(
            kinds,
            [
                "run_start",
                "round_start",
                "attempt_start",
                "attempt_done",
                "attempt_start",
                "attempt_done",
                "round_end",
                "run_end"
            ]
        );
        let done = of(&all, "attempt_done");
        let reason = done[0]["reason"].as_str().unwrap();
        assert!(reason.starts_with("no Runtime win"), "{reason}");
        assert_eq!(done[1]["reason"], "holdout_failed");
        let before = read(&live);
        success(run(&["--resume", "--progress-jsonl", "live.jsonl"]));
        let after = read(&live);
        assert!(after.starts_with(&before) && after.len() > before.len());

        // Without the holdout the same change is one. A run is named by its second.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(&file, config).unwrap();
        success(run(&["--progress-jsonl", "won.jsonl"]));
        let all = events(&c.side.join("won.jsonl"));
        let head = c.log().iter().find(|r| r["outcome"] == "commit").unwrap()["commit"].clone();
        assert_eq!(of(&all, "candidate_promote")[0]["snapshotId"], head);
        assert_eq!(of(&all, "round_end")[0]["promoted"], 1);
        assert_eq!(of(&all, "final_verify_start").len(), 1);
        assert_eq!(of(&all, "final_verify_done")[0]["passed"], true);
        failure(
            run(&["--resume", "--progress-jsonl", "live.jsonl"]),
            "the progress of another run",
        );

        let (v, _) = status(&c.side, c.repo.to_str().unwrap());
        assert_eq!(
            (&v["layout"], &v["state"]),
            (&json!("v1"), &json!("completed")),
            "{v}"
        );
        let latest = read(c.state("runs/latest-rsi"));
        assert_eq!(v["runId"], latest.trim(), "{v}");
        let beam = c
            .state("runs")
            .join(latest.trim().trim_start_matches("atlas-harness/"))
            .join("beam");
        fs::create_dir_all(&beam).unwrap();
        let batch = json!({"round": 1, "tournament": true, "assigned": [1, 2], "finalized": [0],
            "passed": [{"beam": 1, "holdout": [{"name": "sealed", "speedupPct": -9776}]}]});
        fs::write(beam.join("batch.json"), batch.to_string()).unwrap();
        for format in ["json", "text"] {
            let page = harness(
                &c.side,
                &["status", c.repo.to_str().unwrap(), "--format", format],
            );
            hides(&page, &secrets);
        }
        let (v, page) = status(&c.side, c.repo.to_str().unwrap());
        assert_eq!(
            (&v["batch"]["assignedCount"], &v["batch"]["passedCount"]),
            (&json!(2), &json!(1))
        );
        assert!(
            page.contains("batch: round 1, 2 assigned, 1 passed, 1 finalized"),
            "{page}"
        );
        fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
    }
}
