//! What v0.8.0 adds to a version 2 run, on the project of `v057_rsi`.
use super::v057_rsi::{Project, failure, read, success, text, value};
#[cfg(unix)]
use super::workspace::{Case, LIB, Op};
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
};

const TEST: &str = r#""test", "{test_report}"]
test_format = "json""#;

fn summary(out: Output) -> Value {
    assert!(out.status.success(), "{}", text(&out));
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&out)))
}
/// A new run. The export folder belongs to the one before it.
fn run(p: &Project, args: &[&str]) {
    let _ = fs::remove_dir_all(p.dir.join("export"));
    success(p.cmd("run", args));
}
fn chain(p: &Project) -> Value {
    value(p.dir.join("export/report.json"))["chain"].clone()
}
/// The only candidate of the last run.
fn candidate(p: &Project) -> String {
    let list = value(p.private().join("round-1.json"));
    list[0]["id"].as_str().unwrap().to_owned()
}
/// The first arm of the last run.
fn arm(p: &Project) -> Value {
    p.log()[1].clone()
}

#[test]
fn s0_runs_stage_by_stage_and_goes_on_to_round_1() {
    let p = Project::new();
    let v = summary(p.cmd("run", &["--index-only"]));
    let stages = json!(["collect_s0", "generate_cdb", "index"]);
    assert_eq!(v["stopReason"], "index_only");
    assert_eq!(v["completedStages"], stages);
    let private = p.private();
    assert!(!private.join("current.json").exists() && !p.dir.join("export").exists());

    let v = summary(p.cmd("run", &["--build-only", "--resume"]));
    assert_eq!(v["completedStages"].as_array().unwrap().len(), 4);
    assert_eq!(p.control("build").len(), 1);
    let progress = private.join("s0-progress.json");
    let mut spent = value(&progress);
    spent["elapsedSeconds"] = json!(1000);
    fs::write(&progress, spent.to_string()).unwrap();

    let v = summary(p.cmd("run", &["--test-only", "--resume"]));
    assert_eq!(
        (&v["testExitCode"], &v["verdict"]),
        (&json!(0), &json!("pass"))
    );
    assert_eq!(v["tests"], json!({"total": 1, "pass": 1, "failing": []}));

    let elapsed = |min| {
        let v = value(private.join("budget.json"))["elapsedSeconds"].as_u64();
        assert!((min..1100).contains(&v.unwrap()), "{v:?}");
        v.unwrap()
    };
    let mut before = 1000;
    for _ in 0..2 {
        success(p.cmd("run", &["--benchmark-only", "--resume"]));
        let budget = value(private.join("budget.json"));
        assert_eq!(budget["stopReason"], "benchmark_only");
        assert_eq!(p.log().len(), 1);
        before = elapsed(before);
    }
    // A finished S0 answers for itself.
    fs::write(&progress, r#"{"testExitCode": 9}"#).unwrap();
    for _ in 0..2 {
        let v = summary(p.cmd("run", &["--test-only", "--resume"]));
        assert_eq!(
            (&v["testExitCode"], &v["verdict"]),
            (&json!(0), &json!("pass"))
        );
        assert_eq!(v["completedStages"].as_array().unwrap().len(), 6);
        assert!(v["durationsMs"]["measure_baseline"].is_number(), "{v}");
        assert_eq!(v["elapsedSeconds"], before);
        let _ = fs::remove_file(&progress);
    }
    success(p.cmd("run", &["--resume"]));
    assert_eq!(chain(&p), json!(["s0", "s1"]));
    assert_eq!(p.control("build").len(), 1);
    let baselines = p
        .log()
        .iter()
        .filter(|r| r["outcome"] == "baseline")
        .count();
    assert_eq!(baselines, 1);
    elapsed(before);
}

#[test]
fn tests_may_write_into_the_build_folder() {
    let mut p = Project::new();
    let config = p.config.clone();
    p.config = config.replace(TEST, &TEST.replace("]", ", \"{build_dir}/test.log\"]"));
    assert_ne!(p.config, config);
    // Before tests run, an arbitrary file added into `s0/build` must fail resume verification.
    success(p.cmd("run", &["--build-only"]));
    let build = p.private().join("snapshots/s0/build");
    fs::write(build.join("stray.txt"), "injected").unwrap();
    failure(
        p.cmd("run", &["--test-only", "--resume"]),
        "build_dir_tree_sha256",
    );
    fs::remove_file(build.join("stray.txt")).unwrap();

    p.env.push(("TEST", "fail".into()));
    failure(p.cmd("run", &["--test-only", "--resume"]), "exit");
    p.env.clear();
    let v = summary(p.cmd("run", &["--test-only", "--resume"]));
    assert_eq!(v["verdict"], "pass");
    fs::write(build.join("test.log"), "changed").unwrap();
    let app = read(build.join("app"));
    fs::write(build.join("app"), "changed").unwrap();
    let go_on = || p.cmd("run", &["--benchmark-only", "--resume"]);
    failure(go_on(), "build_dir/app was");
    fs::write(build.join("app"), app).unwrap();
    fs::write(build.join("stray.txt"), "injected after tests").unwrap();
    failure(go_on(), "build_dir/stray.txt was absent");
    fs::remove_file(build.join("stray.txt")).unwrap();
    success(go_on());
    assert_eq!(p.control("build").len(), 1);
}

#[test]
fn tests_that_change_what_was_built_end_a_partial_s0() {
    let overwrite = TEST.replace("]", ", \"{build_dir}/app\"]");
    let delete = "\"exit\", \"6\"]\ntest_format = \"json\"";
    for (test, fails, change) in [
        (overwrite.as_str(), true, "now "),
        (overwrite.as_str(), false, "now "),
        (delete, true, "now absent"),
    ] {
        let mut p = Project::new();
        let config = p.config.clone();
        p.config = config.replace(TEST, test);
        if test == delete {
            if cfg!(windows) {
                continue;
            }
            let line = p.config.lines().find(|l| l.starts_with("test = ")).unwrap();
            let script = r#"test = ["sh", "-c", 'rm "$1"; exit 6', "sh", "{build_dir}/app"]"#;
            p.config = p.config.replace(line, script);
        }
        assert_ne!(p.config, config);
        if fails {
            p.env.push(("TEST", "fail".into()));
            failure(p.cmd("run", &["--test-only"]), "exit");
            p.env.clear();
        } else {
            success(p.cmd("run", &["--test-only"]));
        }
        let out = p.cmd("run", &["--test-only", "--resume"]);
        assert!(text(&out).contains(change), "{}", text(&out));
        failure(out, "build_dir/app was");
    }
}

#[test]
fn a_partial_s0_survives_a_failed_stage_but_no_changed_file() {
    let mut p = Project::new();
    p.env.push(("BUILD", "fail".into()));
    let source = |p: &Project| p.private().join("snapshots/s0/src/product/core/a.cc");
    for args in [&["--build-only"][..], &["--build-only", "--resume"]] {
        failure(p.cmd("run", args), "exit");
        let source = source(&p);
        assert!(source.metadata().unwrap().permissions().readonly());
        let folder = source.parent().unwrap().metadata().unwrap();
        assert!(cfg!(windows) || folder.permissions().readonly());
    }
    let work = p.private().join("snapshots/s0");
    let failed = value(p.private().join("baseline-summary.json"));
    assert_eq!(failed["failedPhase"], "build");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = work.join("src").metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o222, 0, "{mode:o}");
    }
    p.env.clear();
    let atlas = read(work.join("base.json"));
    fs::write(work.join("base.json"), format!("{atlas} ")).unwrap();
    failure(p.cmd("run", &["--resume"]), "index");
    fs::write(work.join("base.json"), atlas).unwrap();
    success(p.cmd("run", &["--resume"]));
    assert_eq!(chain(&p), json!(["s0", "s1"]));
    assert_eq!(p.control("build").len(), 1);
}

#[test]
fn an_atlas_of_other_sources_is_refused_or_reused_in_part() {
    let mut p = Project::indexed();
    p.set("cpp", "cache_errors = true\ncache_dir = \"cache\"");
    // The key of a cache entry has no path of a run when the units compile inside the analyzed folder.
    let cdb = p.dir.join("compile_commands.json");
    fs::write(&cdb, read(&cdb).replace("/src\"", "/src/product\"")).unwrap();
    success(p.cmd("run", &["--baseline-only"]));
    p.reset();
    let other = p.dir.join("src/product/core/other.cc");
    fs::write(&other, read(&other) + "\n// new").unwrap();
    let out = p.cmd("run", &["--atlas", "atlas.json"]);
    for line in [
        "--atlas compared with S0",
        "snapshot.id    mismatch",
        "compile units  2/2 matched",
        "1/2 matched, 1 mismatched [\"core/other.cc\"]",
        "hint: --atlas-mode partial",
    ] {
        assert!(text(&out).contains(line), "{line}: {}", text(&out));
    }
    assert!(!out.status.success() && p.control("build").is_empty());
    assert_eq!(text(&out).matches("--atlas compared with S0").count(), 1);
    // The mode helps an atlas that fails before it is compared, too.
    let mut old = value(p.dir.join("atlas.json"));
    old["compileConfig"]["units"] = json!([]);
    fs::write(p.dir.join("old.json"), old.to_string()).unwrap();
    let out = p.cmd("run", &["--atlas", "old.json"]);
    assert!(text(&out).contains("compileConfig.units is missing"));
    failure(out, "hint: --atlas-mode partial");

    let partial = ["--atlas", "atlas.json", "--atlas-mode", "partial"];
    success(p.cmd("run", &partial));
    let v = value(p.private().join("baseline-summary.json"));
    assert_eq!(
        (&v["indexSkipped"], &v["indexSource"]),
        (&json!(false), &json!("builtin"))
    );
    assert_eq!(v["atlasAdopt"]["fileHashes"]["mismatched"], 1);
    let builds = p.control("build");
    assert!(
        builds.len() == 1 && !builds[0].contains("--cache-errors"),
        "{builds:?}"
    );
    let cache = &value(p.private().join("work-host/s0/build-report.json"))["cache"];
    assert_eq!((&cache["hits"], &cache["parsed"]), (&json!(1), &json!(1)));
    assert_eq!(chain(&p), json!(["s0", "s1"]));
    // The mode is part of what a resume must repeat.
    assert!(
        !p.cmd("run", &["--resume", "--atlas", "atlas.json"])
            .status
            .success()
    );
    success(p.cmd("run", &[&partial[..], &["--resume"]].concat()));

    // What the cache had makes no difference to the index.
    let s0 = || {
        let work = p.private().join("snapshots/s0");
        ["base.json", "coverage.json"].map(|name| value(work.join(name)))
    };
    let reused = s0();
    p.reset();
    fs::remove_dir_all(p.dir.join("cache")).unwrap();
    success(p.cmd("run", &["--baseline-only"]));
    let cache = &value(p.private().join("work-host/s0/build-report.json"))["cache"];
    assert_eq!((&cache["hits"], &cache["parsed"]), (&json!(0), &json!(2)));
    assert_eq!(reused, s0());
}

#[test]
fn candidates_of_a_moved_atlas_are_found_in_s0() {
    let p = Project::indexed();
    // The same functions, indexed one folder further up.
    let mut moved = value(p.dir.join("atlas.json"));
    for f in moved["base"]["functions"].as_array_mut().unwrap() {
        f["file"] = json!(format!("old/{}", f["file"].as_str().unwrap()));
    }
    for unit in moved["compileConfig"]["units"].as_array_mut().unwrap() {
        *unit = json!(format!("old/{}", unit.as_str().unwrap()));
    }
    let hashes = moved["fileHashes"].as_object_mut().unwrap();
    *hashes = std::mem::take(hashes)
        .into_iter()
        .map(|(file, hash)| (format!("old/{file}"), hash))
        .collect();
    moved["snapshot"]["id"] = json!("elsewhere");
    fs::write(p.dir.join("moved.json"), moved.to_string()).unwrap();

    let args = ["--atlas", "moved.json", "--atlas-mode", "candidates-only"];
    success(p.cmd("run", &args));
    let s0 = p.private().join("snapshots/s0");
    let triage = value(s0.join("triage-atlas.json"));
    assert_eq!(triage["snapshot"]["id"], "elsewhere");
    assert!(value(s0.join("meta.json"))["tuple"]["triageAtlas"].is_string());
    let v = value(p.private().join("baseline-summary.json"));
    assert_eq!(v["atlasAdopt"]["stripPrefix"]["prefix"], "old");
    let picked = value(p.private().join("round-1.json"));
    assert_eq!(picked.as_array().unwrap().len(), 1);
    let base = value(s0.join("base.json"));
    let functions = base["base"]["functions"].as_array().unwrap();
    assert!(
        functions
            .iter()
            .any(|f| f["id"] == picked[0]["id"] && f["file"] == picked[0]["file"])
    );
    assert_eq!(chain(&p), json!(["s0", "s1"]));

    success(p.cmd("run", &[&args[..], &["--resume"]].concat()));
    fs::write(s0.join("triage-atlas.json"), "{}").unwrap();
    assert!(
        !p.cmd("run", &[&args[..], &["--resume"]].concat())
            .status
            .success()
    );
}

#[test]
fn a_profile_ranks_the_functions_of_an_atlas_with_other_ids() {
    let mut p = Project::indexed();
    let other = read(p.dir.join("atlas.json")).replace("\"core::", "\"external::");
    assert!(other.contains("\"external::hot1\""));
    fs::write(p.dir.join("other.json"), other).unwrap();
    // Without the profile, the loops of a.cc come first.
    fs::write(p.dir.join("known"), "main;hot1 90\n").unwrap();
    let cmd = p.tool("profile known {profile_out}");
    p.set("profile", &format!("cpu_cmd = [{cmd}]"));
    let args = ["--atlas", "other.json", "--atlas-mode", "candidates-only"];
    // A seed is the root of the profile and the scope of the candidates, with an id of either atlas.
    for id in ["core::hot1", "external::hot1"] {
        for target in [&[][..], &["--target", "core::hot1"]] {
            run(&p, &[&args[..], &["--seed", id], target].concat());
            let ingest = p.control("ingest-profile").pop().unwrap();
            assert!(ingest.contains("--root-if-stacks core::hot1"), "{ingest}");
            let metrics = value(p.private().join("metrics-1.json"));
            assert!(metrics["profile"]["core::hot1"].is_object(), "{metrics}");
            assert_eq!(candidate(&p), "core::hot1");
        }
    }
    run(&p, &args);
    let private = p.private();
    let metrics = value(private.join("metrics-1.json"));
    assert!(metrics["profile"]["core::hot1"].is_object(), "{metrics}");
    let picked = value(private.join("round-1.json"));
    assert_eq!(
        (&picked[0]["id"], &picked[0]["kind"], &picked[0]["file"]),
        (
            &json!("core::hot1"),
            &json!("profile"),
            &json!("core/other.cc")
        ),
        "{picked}"
    );
    assert_eq!(chain(&p), json!(["s0", "s1"]));

    // The clusters around hot0 and sum0 overlap. One that failed twice gives way to the other.
    fs::write(p.dir.join("known"), "main;hot0 40\nmain;hot0;sum0 40\n").unwrap();
    let cluster = |name: &str| format!("macro:chain:core::{name}");
    let pick = |failed: Option<&str>, extra: &[&str]| {
        let row = |round| {
            json!({"run": "old", "round": round, "candidateId": failed.map(cluster), "attempt": 1,
                "armId": "0", "reapply": false, "success": false, "lesson": "reject"})
        };
        let rows = failed.map_or(String::new(), |_| format!("{}\n{}\n", row(1), row(2)));
        fs::write(p.dir.join("lessons.jsonl"), rows).unwrap();
        let own = ["--scope", "macro", "--memory", "lessons.jsonl"];
        run(&p, &[&args[..], &own, extra].concat());
        candidate(&p)
    };
    assert_eq!(pick(None, &[]), cluster("hot0"));
    assert_eq!(pick(Some("hot0"), &[]), cluster("sum0"));
    assert_eq!(pick(Some("hot0"), &["--retry-memory"]), cluster("hot0"));
}

#[cfg(unix)]
#[test]
fn new_files_reject_a_candidate_or_are_discarded() {
    let mut p = Project::new();
    let created = "echo x > product/core/new.cc";
    p.env.push(("AGENT_SH", created.into()));
    run(&p, &[]);
    let row = arm(&p);
    let reason = row["reason"].as_str().unwrap();
    assert!(reason.contains("created: product/core/new.cc"), "{row}");
    assert!(row["discardedFiles"].is_null());

    p.set("workspace", "new_files = \"discard\"");
    run(&p, &[]);
    assert_eq!(chain(&p), json!(["s0", "s1"]));
    let row = arm(&p);
    assert_eq!(row["outcome"], "commit", "{row}");
    assert_eq!(row["discardedFiles"], json!(["product/core/new.cc"]));
    assert!(
        !p.private()
            .join("snapshots/s1/src/product/core/new.cc")
            .exists()
    );

    for (script, file) in [
        ("ln -s a.cc product/core/link.cc", "product/core/link.cc"),
        ("rm product/core/other.cc", "product/core/other.cc"),
    ] {
        p.env = vec![("AGENT_SH", format!("{created}; {script}"))];
        run(&p, &[]);
        let row = arm(&p);
        assert_eq!(row["outcome"], "reject");
        assert!(row["reason"].as_str().unwrap().contains(file), "{row}");
        assert_eq!(
            row["discardedFiles"],
            json!(["product/core/new.cc"]),
            "{row}"
        );
    }
}

#[test]
fn an_exit_code_is_the_whole_test_report() {
    let mut p = Project::new();
    let config = p.config.clone();
    p.config = config.replace(TEST, "\"exit-test\"]\ntest_format = \"exit-code\"");
    assert_ne!(p.config, config);
    run(&p, &[]);
    let v = value(p.private().join("baseline-summary.json"));
    assert_eq!(
        v["tests"],
        json!({"outcome": "completed", "pass": 1, "fail": 0})
    );
    let row = arm(&p);
    assert_eq!(row["outcome"], "reject", "{row}");
    assert_eq!(chain(&p), json!(["s0"]));

    let line = config.lines().find(|l| l.starts_with("test = ")).unwrap();
    p.config = config
        .replace(line, &format!("test = {}", p.tool("exit 3")))
        .replace("test_format = \"json\"", "test_format = \"exit-code\"");
    fs::remove_dir_all(p.dir.join("export")).unwrap();
    let v = summary(p.cmd("run", &["--test-only"]));
    assert_eq!(
        (&v["testExitCode"], &v["verdict"]),
        (&json!(3), &json!("fail"))
    );
}

/// Adds a holdout, which `HOLDOUT` makes slow or broken after a change.
fn with_holdout() -> Project {
    let mut p = Project::new();
    p.config = (p.config).replace("\"{measure_out}\"]", "\"{measure_out}\", \"{workload}\"]");
    let train = p.config[p.config.find("[[workloads]]").unwrap()..].to_owned();
    p.config += &train.replace("\"train\"", "\"secretcase\"\nholdout = true");
    p.set("rsi", "max_attempts = 2");
    p
}

#[test]
fn later_runs_learn_from_failures_but_never_of_a_holdout() {
    let mut p = with_holdout();
    let memory = p.dir.join("state/rsi-memory.jsonl");
    p.env = vec![("HOLDOUT", "slow".into())];
    run(&p, &[]);
    let first = candidate(&p);
    let mut rows = p.log();
    assert_eq!(rows[1]["reason"], "holdout_regression", "{}", rows[1]);
    p.env = vec![("HOLDOUT", "crash".into())];
    run(&p, &[]);
    assert_eq!(candidate(&p), first);
    rows.extend(p.log());
    let broken = arm(&p);
    assert_eq!(broken["reason"], "holdout_failed", "{broken}");
    assert!(broken["holdouts"][0]["error"].is_string());

    // Two failed rounds put the candidate last, unless they are to be ignored.
    run(&p, &[]);
    let second = candidate(&p);
    assert_ne!(second, first);
    run(&p, &["--retry-memory"]);
    assert_eq!(candidate(&p), first);
    let known = read(&memory);
    run(&p, &["--no-memory"]);
    assert_eq!(candidate(&p), first);
    assert_eq!(read(&memory), known);

    let prompts = read(p.dir.join("prompts.log"));
    assert!(prompts.contains("Failed attempts on this candidate"));
    assert!(prompts.contains("holdout_regression") && prompts.contains("train"));
    for row in &mut rows {
        row.as_object_mut().unwrap().remove("holdouts");
    }
    for learned in [prompts, known, json!(rows).to_string()] {
        assert!(
            !learned.contains("secretcase") && !learned.contains("987654"),
            "{learned}"
        );
    }

    // A resumed run keeps the memory it started with.
    run(&p, &["--baseline-only"]);
    fs::remove_file(&memory).unwrap();
    failure(
        p.cmd("run", &["--resume", "--retry-memory"]),
        "--resume needs the memory options",
    );
    success(p.cmd("run", &["--resume"]));
    assert_eq!(candidate(&p), second);
    assert!(memory.is_file());

    failure(
        p.cmd("run", &["--memory", "src/notes.jsonl"]),
        "overlaps the source",
    );
    assert!(!p.dir.join("src/notes.jsonl").exists());
}

#[test]
fn a_plan_keeps_out_of_the_original_and_its_own_inputs() {
    let mut p = Project::indexed();
    // The original on the command line is not the copy that is analyzed.
    let copy = p.dir.join("copy/product/core");
    fs::create_dir_all(&copy).unwrap();
    for name in ["a.cc", "other.cc"] {
        fs::copy(p.dir.join("src/product/core").join(name), copy.join(name)).unwrap();
    }
    let config = p.config.clone();
    let line = config.lines().find(|l| l.starts_with("prepared_dir"));
    p.config = config.replace(line.unwrap(), "prepared_dir = \"copy\"");
    p.plan(&[]);
    for dir in ["src", "copy"] {
        let args = ["--memory", &format!("{dir}/mem.jsonl")];
        let v = p.plan(&args);
        assert_eq!(v["diagnostics"][0]["field"], "--memory", "{dir}: {v}");
        failure(p.cmd("run", &args), "overlaps the source");
    }

    let unit = json!({"parseMs": 1, "heuristicCost": 1});
    let costs = json!({"schema": "repo-atlas-cost/1", "units": {"a": unit}});
    fs::write(p.dir.join("cost.json"), costs.to_string()).unwrap();
    fs::write(p.dir.join("lessons.jsonl"), "").unwrap();
    for (flag, file) in [
        ("--atlas", "atlas.json"),
        ("--cost-profile", "cost.json"),
        ("--memory", "lessons.jsonl"),
    ] {
        let before = read(p.dir.join(file));
        let mut outs = vec![file.to_owned(), format!("copy/../{file}")];
        let link = format!("{file}.link");
        if fs::hard_link(p.dir.join(file), p.dir.join(&link)).is_ok() && cfg!(unix) {
            outs.push(link);
        }
        for out in outs {
            let v = p.plan(&[flag, file, "--external-links-out", &out]);
            let last = v["diagnostics"].as_array().unwrap().last().cloned();
            assert_eq!(last.unwrap()["field"], "--external-links-out", "{out}: {v}");
            assert_eq!(read(p.dir.join(&out)), before, "{out}");
        }
    }
    success(p.cmd("plan", &["--external-links-out", "links.jsonl"]));
    assert_eq!(read(p.dir.join("links.jsonl")), "");
}

#[test]
fn one_workload_is_planned_and_measured() {
    let mut p = with_holdout();
    let all = p.config[p.config.find("[[workloads]]").unwrap()..].to_owned();
    let train = &all[..all.rfind("[[workloads]]").unwrap()];
    p.config += &train.replace("\"train\"", "\"extra\"");
    let unit = |ms: Value| json!({"parseMs": ms, "heuristicCost": 10});
    let costs = json!({"schema": "repo-atlas-cost/1",
        "units": {"a": unit(json!(30)), "b": unit(Value::Null)}});
    fs::write(p.dir.join("cost.json"), costs.to_string()).unwrap();
    let only = ["--workload", "train"];
    let v = p.plan(&[&only[..], &["--cost-profile", "cost.json"]].concat());
    let cost = &v["costEstimate"];
    assert_eq!(cost["measure"]["trainWorkloads"], 1, "{v}");
    assert_eq!(cost["measure"]["holdoutWorkloads"], 1);
    assert_eq!(cost["index"]["estimatedTotalIndexMs"], 60);
    let v = p.plan(&["--redact", "--memory", "own/lessons.jsonl"]);
    assert_eq!(v["costEstimate"]["measure"]["trainWorkloads"], 2);
    assert!(!v.to_string().contains("lessons"), "{v}");

    run(&p, &only);
    let row = arm(&p);
    let names = |v: &Value| -> Vec<Value> {
        (v.as_array().unwrap().iter())
            .map(|w| w["name"].clone())
            .collect()
    };
    assert_eq!(names(&row["workloads"]), ["train"]);
    assert_eq!(names(&row["holdouts"]), ["secretcase"]);
    failure(p.cmd("run", &["--workload", "secretcase"]), "secretcase");
}

#[test]
fn a_brief_is_added_to_triage_on_request() {
    let p = Project::indexed();
    let triage = |extra: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
        c.current_dir(&p.dir)
            .args(["triage", "atlas.json", "--mode", "perf"]);
        let out = c.args(extra).output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    let plain: Value = serde_json::from_str(&triage(&[])).unwrap();
    let mut briefed: Value = serde_json::from_str(&triage(&["--brief"])).unwrap();
    for c in briefed.as_array_mut().unwrap() {
        assert!(
            c.as_object_mut()
                .unwrap()
                .remove("brief")
                .unwrap()
                .is_object()
        );
    }
    assert_eq!(briefed, plain);
    let page = triage(&["--brief", "--format", "markdown"]);
    let id = plain[0]["id"].as_str().unwrap();
    assert!(page.starts_with('#') && page.contains(id), "{page}");
}

#[test]
fn a_profile_is_cut_at_its_roots_or_at_the_seeds() {
    let mut p = Project::new();
    let known = p.dir.join("known");
    fs::write(&known, "main;hot0 90\n").unwrap();
    let cmd = p.tool("profile known {profile_out}");
    p.set("profile", &format!("cpu_cmd = [{cmd}]"));
    let config = p.config.clone();
    let mut ingest = |table: &str, line: &str, control: &str| {
        let _ = fs::remove_file(p.dir.join("control.log"));
        p.config = config.clone();
        p.set(table, line);
        p.env = vec![("CONTROL", control.into())];
        let _ = fs::remove_dir_all(p.dir.join("export"));
        let out = p.cmd("run", &[]);
        (out, p.control("ingest-profile").pop().unwrap_or_default())
    };
    let roots = r#"roots = ["main", "hot0"]"#;
    failure(
        ingest("profile", roots, "one-root").0,
        "0.8.0+ for several profile.roots",
    );
    let seed = r#"seed = ["core::hot0"]"#;
    for (table, line, control, args) in [
        ("profile", roots, "", "--root main --root hot0"),
        ("profile", r#"root = "hot0""#, "one-root", "--root hot0"),
        ("rsi", seed, "", "--root-if-stacks core::hot0"),
    ] {
        let (out, last) = ingest(table, line, control);
        success(out);
        assert!(last.contains(args), "{args}: {last}");
    }
    // An older control binary refuses a root for a profile without stacks, so a seed is no root.
    fs::write(&known, r#"[{"id": "core::hot0", "selfPct": 90.0}]"#).unwrap();
    for control in ["one-root", ""] {
        let (out, last) = ingest("rsi", seed, control);
        success(out);
        assert!(!last.is_empty() && !last.contains("--root "), "{last}");
        assert_eq!(last.contains("--root-if-stacks"), control.is_empty());
    }
}

/// Version 1: a change that wins nothing, in Git worktrees.
#[cfg(unix)]
#[test]
fn a_git_run_has_the_memory_workloads_and_roots_too() {
    use std::os::unix::fs::PermissionsExt;
    let change = || vec![Op::Write("src/lib.rs", format!("{LIB}// changed\n"))];
    let c = Case::new("v080-git", &[change(), change(), change()]);
    let mut atlas = value(c.side.join("base.json"));
    for f in atlas["base"]["functions"].as_array_mut().unwrap() {
        f["hash"] = json!(atlas_model::hash::body_hash(f["code"].as_str().unwrap()));
    }
    fs::write(c.side.join("base.json"), atlas.to_string()).unwrap();
    let profiled = c.side.join("profiled");
    let stacks = c.side.join("stacks");
    fs::write(&stacks, "demo::double 70\ndemo::double;demo::helper 15\n").unwrap();
    for (name, script) in [
        (
            "release",
            r#"mkdir -p "$(dirname "$1")" && echo 100 > "$1""#,
        ),
        (
            "hyperfine",
            r#"echo '{"results":[{"measurements":[{"time_wall_clock":{"value":100}}]}]}' > "$7""#,
        ),
        (
            "profile",
            r#"here="$(dirname "$0")"; echo >> "$here/profiled"; cp "$here/stacks" "$1""#,
        ),
    ] {
        let file = c.side.join(name);
        fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let workload = |name: &str| {
        format!("[[workloads]]\nname = \"{name}\"\ncmd = \"echo 4\"\noracle = \"stdout-equal\"\n")
    };
    let config = format!(
        r#"version = 1
[target]
objective = "runtime"
max_rounds = 1
candidates_per_round = 1
max_attempts = 1
[build]
build_cmd = 'release "{{target_dir}}/demo"'
release_bin = "{{target_dir}}/demo"
test_cmd = "true"
[profile]
cpu_cmd = 'profile "{{out}}"'
roots = ["demo::double"]
[gate]
ab_pairs = 6
final_verify = false
{}{}{}holdout = true
"#,
        workload("train"),
        workload("extra"),
        workload("sealed")
    );
    let file = c.side.join("rsi.toml");
    fs::write(&file, &config).unwrap();
    let run = |extra: &[&str]| {
        let path = std::env::var("PATH").unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
        cmd.arg("run").arg(&c.repo).arg("--config").arg(&file);
        cmd.args(["--agent-cmd", &c.command("agent")]);
        cmd.arg("--atlas").arg(c.side.join("base.json"));
        cmd.arg("--control-bin").arg(super::p4_rsi::control());
        cmd.arg("--target-dir")
            .arg(c.side.join("build"))
            .args(extra);
        cmd.env("PATH", format!("{}:{path}", c.side.display()));
        cmd.env_remove("CARGO_TARGET_DIR").output().unwrap()
    };
    let only = ["--workload", "train"];
    success(run(&only));
    let row = c.log().pop().unwrap();
    assert_eq!(row["candidate"], "demo::double", "{row}");
    assert_eq!(row["workloads"].as_array().unwrap().len(), 1, "{row}");
    let latest = read(c.state("runs/latest-rsi"));
    let state = c
        .state("runs")
        .join(latest.trim_start_matches("atlas-harness/"));
    assert_eq!(
        value(state.join("workload-selection.json")),
        json!(["train"])
    );
    let roles = json!({"extra": false, "sealed": true, "train": false});
    assert_eq!(value(state.join("workloads.json")), roles);
    assert!(state.join("memory-snapshot.json").is_file());

    failure(
        run(&["--resume"]),
        "--workload options the run started with",
    );
    let profiles = || read(&profiled).lines().count();
    success(run(&["--resume", "--workload", "train"]));
    assert_eq!(profiles(), 1);
    let roots = config.replace("[\"demo::double\"]", "[\"demo::double\", \"demo::helper\"]");
    fs::write(&file, roots).unwrap();
    success(run(&["--resume", "--workload", "train"]));
    assert_eq!(profiles(), 2);

    // Two runs failed on it, so the third leaves it for last. A run is named by its second.
    for want in ["demo::double", "demo::helper"] {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        success(run(&only));
        assert_eq!(c.log().pop().unwrap()["candidate"], want);
    }
    let known = read(c.state("rsi-memory.jsonl"));
    assert!(
        known.lines().count() == 3 && !known.contains("sealed"),
        "{known}"
    );
    let prompt = c.prompt(3);
    assert!(!prompt.contains("sealed"), "{prompt}");
    failure(run(&["--index-only"]), "requires version = 2");
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}
