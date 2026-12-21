use super::workspace::{Case, LIB, Op, atlas, git};
use serde_json::{Value, json};
use std::env::{self, consts::EXE_SUFFIX};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

// One native tool under both names exercises PATH lookup, including the frozen copy on resume.
const MOCK: &str = r##"
use std::{env, fs, io::Write, path::PathBuf};

fn main() {
    let args: Vec<_> = env::args().collect();
    let side = PathBuf::from(env::var_os("FIXTURES").unwrap());
    let out = args.last().unwrap();
    if args[1] == "--runs" {
        let before = args[8].contains("before-bin");
        let slow = before && fs::read_to_string("bench.txt").unwrap().trim() == "100";
        let data = r#"{"results":[{"measurements":[{"time_wall_clock":{"value":2}}]}]}"#;
        fs::write(&args[7], if slow { data.into() } else { data.replace('2', "1") }).unwrap();
        return;
    }
    assert!(env::current_exe().unwrap().parent().unwrap().ends_with("control-bin"));
    let optimized = fs::read_to_string("src/lib.rs").unwrap().contains("x * 2");
    match args[1].as_str() {
        "build" => {
            let file = if optimized { "head.json" } else { "base.json" };
            fs::copy(side.join(file), out).unwrap();
        }
        "ingest-profile" => {
            let head = fs::read_to_string(&args[4]).unwrap();
            let mut trace = fs::OpenOptions::new().create(true).append(true)
                .open(side.join("profiles")).unwrap();
            writeln!(trace, "{}", head.trim()).unwrap();
            let data = r#"{"schema":"repo-atlas-metrics/1","profile":{"demo::double":{"selfPct":90}}}"#;
            fs::write(out, if optimized { data.replace("double", "helper") } else { data.into() }).unwrap();
        }
        _ => panic!("{args:?}"),
    }
}
"##;

fn setup(name: &str) -> Case {
    let mut case = Case::new(
        name,
        &[
            vec![Op::Write(
                "src/lib.rs",
                LIB.replace("helper(x) + helper(x)", "x * 2"),
            )],
            vec![Op::Write("bench.txt", "99\n".into())],
            vec![],
        ],
    );
    fs::write(
        case.repo.join("src/main.rs"),
        r#"fn main() { println!("{}", demo::double(2)); }"#,
    )
    .unwrap();
    git(&case.repo, &["add", "src/main.rs"]);
    git(&case.repo, &["commit", "-qm", "demo binary"]);
    let mut head: Value = serde_json::from_str(&atlas(0, false)).unwrap();
    head["base"]["functions"][0]["hash"] = json!("optimized");
    fs::write(case.side.join("head.json"), head.to_string()).unwrap();

    let tool = case.side.join(format!("repo-atlas{EXE_SUFFIX}"));
    fs::write(case.side.join("mock.rs"), MOCK).unwrap();
    success(
        Command::new("rustc")
            .current_dir(&case.side)
            .args(["--edition=2024", "mock.rs", "-o"])
            .arg(&tool)
            .output()
            .unwrap(),
    );
    fs::copy(tool, case.side.join(format!("hyperfine{EXE_SUFFIX}"))).unwrap();
    let path = env::var_os("PATH").unwrap();
    let dirs = std::iter::once(case.side.clone()).chain(env::split_paths(&path));
    case.env.push(("PATH", env::join_paths(dirs).unwrap()));
    case.env.push(("FIXTURES", case.side.clone().into()));
    case
}

fn run(case: &Case, rounds: u32, resume: bool) -> Output {
    let config = case.side.join("rsi.toml");
    fs::write(
        &config,
        format!(
            r#"
version = 1
[target]
objective = "runtime"
max_rounds = {rounds}
candidates_per_round = 1
max_attempts = 2
[build]
release_bin = "demo"
[gate]
ab_pairs = 6
[profile]
cpu_cmd = 'git rev-parse HEAD > "{{out}}"'
[[workloads]]
name = "double"
cmd = '"{{bin}}"'
oracle = "stdout-equal"
"#
        ),
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    cmd.arg("run")
        .arg(&case.repo)
        .arg("--config")
        .arg(config)
        .arg("--agent-cmd")
        .arg(case.command("agent"))
        .envs(case.env.iter().cloned())
        .env_remove("CARGO_TARGET_DIR");
    if resume {
        cmd.arg("--resume");
    }
    cmd.output().unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn state(case: &Case) -> PathBuf {
    let branch = git(&case.worktree(), &["branch", "--show-current"]);
    case.state("runs")
        .join(branch.strip_prefix("atlas-harness/").unwrap())
}

#[cfg(windows)]
#[test]
fn rss_objectives_fail_before_creating_a_worktree() {
    let case = Case::new("rsi-rss", &[]);
    let config = case.side.join("rsi.toml");
    for objective in ["memory", "pareto"] {
        fs::write(
            &config,
            format!(
                "version = 1\n[target]\nobjective = '{objective}'\n[build]\nrelease_bin = 'demo'\n\
             [[workloads]]\nname = 'double'\ncmd = '{{bin}}'\noracle = 'stdout-equal'\n"
            ),
        )
        .unwrap();
        let out = case.run(&["--config", config.to_str().unwrap()]);
        assert!(!out.status.success() && !case.state("").exists());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("peak RSS requires Linux/macOS or WSL2")
        );
    }
    fs::remove_dir_all(case.repo.parent().unwrap()).unwrap();
}

#[test]
fn reprofile_changes_the_hotspot_and_an_empty_round_stops_the_loop() {
    let case = setup("rsi-loop");
    let start = git(&case.repo, &["rev-parse", "HEAD"]);
    let summary = success(run(&case, 3, false));
    let log = case.log();
    assert_eq!(log.len(), 3, "{log:#?}");
    let wt = case.worktree();
    let state = state(&case);
    let head = git(&wt, &["rev-parse", "HEAD"]);
    assert_ne!(head, start);
    assert!(summary.starts_with("1 committed on branch atlas-harness/"));
    assert_eq!(
        fs::read_to_string(state.join("baseline/double.out"))
            .unwrap()
            .trim(),
        "4"
    );
    assert_eq!(
        fs::read_to_string(case.side.join("profiles")).unwrap(),
        format!("{start}\n{head}\n")
    );
    assert_eq!(
        fs::read_to_string(state.join("metrics.head")).unwrap(),
        head
    );
    assert_eq!(
        fs::read(state.join("base.json")).unwrap(),
        fs::read(case.side.join("head.json")).unwrap()
    );

    let win = &log[0];
    assert_eq!(win["round"], 1);
    assert_eq!(win["candidate"], "demo::double");
    assert_eq!(win["objective"], "runtime");
    assert_eq!(win["fnHash"], "double0");
    assert_eq!(win["file"], "src/lib.rs");
    assert_eq!(win["commit"], head);
    assert_eq!(
        win["diffStat"],
        git(&wt, &["diff", "--shortstat", "HEAD^", "HEAD"])
    );
    assert_eq!(win["workloads"][0]["speedupPct"], 50.0);
    assert_eq!(win["violations"][0]["from"], "demo::double");
    for (i, row) in log[1..].iter().enumerate() {
        assert_eq!(row["round"], 2);
        assert_eq!(row["candidate"], "demo::helper");
        assert_eq!(row["attempt"], i + 1);
        assert_eq!(row["stage"], 2, "{row}");
        assert_eq!(row["workloads"][0]["speedupPct"], 0.0);
    }
    let prompt = case.prompt(2);
    assert!(prompt.contains("Round-0") && prompt.contains("## Previous experiments in this run"));
    assert!(
        prompt.contains("round 1 demo::double: committed") && prompt.contains("speedup +50.00%")
    );
    assert!(case.prompt(3).contains("no Runtime win"));
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    let report = success(
        Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .arg("report")
            .arg(&case.repo)
            .output()
            .unwrap(),
    );
    assert!(report.contains("- rounds: 2"));
    assert!(report.contains("| 1 | demo::double | profile | 1 | commit |"));
    assert!(report.contains("| 2 | demo::helper | profile | 2 | fail | stage 2:"));
    fs::remove_dir_all(case.repo.parent().unwrap()).unwrap();
}

#[test]
fn resume_preserves_goldens_refreshes_stale_metrics_and_restores_both_budgets() {
    let case = setup("rsi-resume");
    // Stopping at the first commit leaves metrics.head at Round 0.
    success(run(&case, 1, false));
    let wt = case.worktree();
    let state = state(&case);
    let head = git(&wt, &["rev-parse", "HEAD"]);
    assert_ne!(
        fs::read_to_string(state.join("metrics.head")).unwrap(),
        head
    );
    let junk = wt.join("unfinished");
    fs::write(&junk, "draft").unwrap();
    // Even if legacy state exists, legacy --resume must not roll this worktree back.
    fs::copy(state.join("base.json"), case.state("base.json")).unwrap();
    let legacy = case.run(&["--mode", "struct", "--resume"]);
    assert!(!legacy.status.success());
    assert!(String::from_utf8_lossy(&legacy.stderr).contains("재개할 이전 실행이 없습니다"));
    assert!(junk.exists());

    let branch = git(&wt, &["branch", "--show-current"]);
    git(&wt, &["checkout", "-q", "--detach"]);
    assert!(!run(&case, 3, true).status.success() && junk.exists());
    git(&wt, &["checkout", "-q", &branch]);

    let golden = state.join("baseline/double.out");
    let bytes = fs::read(&golden).unwrap();
    let original = fs::metadata(&golden).unwrap().modified().unwrap();
    let saved = case.side.join("saved.out");
    fs::rename(&golden, &saved).unwrap();
    let missing = run(&case, 3, true);
    assert!(!missing.status.success() && !golden.exists() && junk.exists());
    fs::rename(saved, &golden).unwrap();
    fs::remove_file(case.side.join(format!("repo-atlas{EXE_SUFFIX}"))).unwrap();
    let before = state.join(format!("before-bin{EXE_SUFFIX}"));
    fs::write(&before, "stale").unwrap();
    let summary = success(run(&case, 3, true));
    assert!(summary.starts_with("1 committed"));
    assert!(!junk.exists());
    assert_eq!(fs::read(&golden).unwrap(), bytes);
    assert_eq!(fs::metadata(&golden).unwrap().modified().unwrap(), original);
    assert_eq!(
        fs::read(&before).unwrap(),
        fs::read(wt.join(format!("target/release/demo{EXE_SUFFIX}"))).unwrap()
    );
    assert_eq!(
        fs::read_to_string(state.join("metrics.head")).unwrap(),
        head
    );
    // Refresh before triage and again after the restored winning round.
    let profiles = fs::read_to_string(case.side.join("profiles")).unwrap();
    assert_eq!(
        profiles.lines().skip(1).collect::<Vec<_>>(),
        [head.as_str(), head.as_str()]
    );
    let log = case.log();
    assert_eq!(log.len(), 3, "{log:#?}");
    assert_eq!(log[1]["round"], 2);
    assert_eq!(log[1]["candidate"], "demo::helper");

    // Replay an interruption after the first failed attempt in Round 2.
    fs::write(case.state("log.jsonl"), format!("{}\n{}\n", log[0], log[1])).unwrap();
    fs::write(case.side.join("n.txt"), "2\n").unwrap();
    success(run(&case, 3, true));
    let resumed = case.log();
    assert_eq!(resumed.len(), 3, "{resumed:#?}");
    assert_eq!(resumed[2]["round"], 2);
    assert_eq!(resumed[2]["attempt"], 2);
    assert_eq!(resumed[2]["candidate"], "demo::helper");
    assert_eq!(
        fs::read_to_string(case.side.join("profiles")).unwrap(),
        profiles
    );
    fs::remove_dir_all(case.repo.parent().unwrap()).unwrap();
}
