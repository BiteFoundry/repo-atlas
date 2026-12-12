use super::workspace::{Case, LIB, Op, atlas, git};
use serde_json::{Value, json};
use std::fs;
use std::process::Command;

#[test]
fn struct_mode_retries_with_feedback_commits_hands_on_the_atlas_and_rolls_back() {
    let good = format!("// tidy\n// tidy\n{LIB}");
    let case = Case::new(
        "struct",
        &[
            // candidate 1: a new file where none may be made; then without it
            vec![
                Op::Write("bench/new.rs", "// new\n".into()),
                Op::Write("src/lib.rs", good.clone()),
            ],
            vec![Op::Remove("bench/new.rs")],
            // candidate 2: code that does not compile and a stray file, twice
            vec![
                Op::Write("src/lib.rs", "pub fn broken( {\n".into()),
                Op::Write("junk.txt", "x".into()),
            ],
            vec![Op::Write("more/junk.txt", "x".into())],
        ],
    );
    // the atlas of the committed change: both functions two lines further down
    fs::write(case.side.join("head.json"), atlas(2, true)).unwrap();
    let start = git(&case.repo, &["rev-parse", "HEAD"]);
    let out = case.run(&[
        "--mode",
        "struct",
        "--limit",
        "2",
        "--max-attempts",
        "2",
        "--readonly-prefix",
        "bench/",
    ]);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("1 of 2 candidates committed on branch atlas-harness/"),
        "{stdout}"
    );

    let log = case.log();
    let seen: Vec<_> = (log.iter().map(|e| {
        (
            e["attempt"].as_u64(),
            e["outcome"].as_str(),
            e["stage"].as_u64(),
        )
    }))
    .collect();
    assert_eq!(
        seen,
        [
            (Some(1), Some("fail"), Some(0)),
            (Some(2), Some("commit"), None),
            (Some(1), Some("fail"), Some(0)),
            (Some(2), Some("fail"), Some(0)),
        ],
        "{log:#?}"
    );
    assert_eq!(log[0]["candidate"], log[1]["candidate"]);
    assert_ne!(log[1]["candidate"], log[2]["candidate"]);
    assert!(
        log.iter()
            .all(|e| e["mode"] == "struct" && e["selectedTests"] == 1 && e["seconds"].is_f64())
    );
    let refused = log[0]["reason"].as_str().unwrap();
    assert!(
        refused.starts_with("bench/new.rs was changed or added"),
        "{refused}"
    );
    assert!(
        log[2]["reason"].as_str().unwrap().contains("cargo"),
        "{}",
        log[2]["reason"]
    );
    assert_eq!(log[1]["violations"], json!([]));

    // the worktree: the one commit, and nothing left of the attempts that failed
    let wt = case.worktree();
    assert_eq!(
        git(&wt, &["rev-parse", "HEAD"]),
        log[1]["commit"].as_str().unwrap()
    );
    assert_eq!(git(&wt, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(wt.join("src/lib.rs")).unwrap(), good);
    for gone in ["junk.txt", "more", "bench"] {
        assert!(!wt.join(gone).exists(), "{gone} is still there");
    }
    // the repository itself: the same commit, the same files, a clean status
    assert_eq!(git(&case.repo, &["rev-parse", "HEAD"]), start);
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    assert_eq!(
        fs::read_to_string(case.repo.join("src/lib.rs")).unwrap(),
        LIB
    );

    // the agent was sent its task and the pack on standard input, then the reason of the failure
    let first = case.prompt(1);
    let id = log[0]["candidate"].as_str().unwrap();
    assert!(
        first.starts_with(&format!("Refactor the function `{id}` in src/lib.rs.")),
        "{first}"
    );
    assert!(
        first.contains(&format!("# {id}\n")) && first.contains("- tests::doubles (demo)"),
        "{first}"
    );
    assert!(!first.contains("The previous attempt failed"));
    let second = case.prompt(2);
    assert!(
        second.contains("## The previous attempt failed") && second.contains(refused),
        "{second}"
    );
    // the second candidate is read at the lines of the atlas made for the commit
    assert_eq!(
        fs::read_to_string(case.state("base.json")).unwrap(),
        atlas(2, true)
    );
    let third = case.prompt(3);
    let (name, line) = if log[2]["candidate"] == "demo::double" {
        ("double", 3)
    } else {
        ("helper", 7)
    };
    let heading = format!(
        "### demo::{name} (src/lib.rs:{line}-{})\n\n```\npub fn {name}(x: i32) -> i32 {{",
        line + 2
    );
    assert!(
        third.contains(&heading),
        "{heading:?} is missing from\n{third}"
    );
    assert!(!third.contains("The previous attempt failed"));
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn resume_continues_the_last_run_past_its_commit_and_report_prints_the_table() {
    let once = format!("// tidy\n// tidy\n{LIB}");
    let twice = format!("// tidy\n// tidy\n{once}");
    let steps = [
        vec![Op::Write("src/lib.rs", once)],
        vec![Op::Write("src/lib.rs", twice.clone())],
    ];
    let case = Case::new("resume", &steps);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let out = case.run(&["--mode", "struct", "--resume"]);
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success() && stderr.contains("재개할 이전 실행이 없습니다"),
        "{stderr}"
    );

    // the run stops after its first candidate, and an attempt at the second left a file behind
    fs::write(case.side.join("head.json"), atlas(2, true)).unwrap();
    let out = case.run(&["--mode", "struct", "--limit", "1"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let wt = case.worktree();
    fs::write(wt.join("junk.txt"), "x").unwrap();

    fs::write(case.side.join("head.json"), atlas(4, true)).unwrap();
    let out = case.run(&["--mode", "struct", "--limit", "2", "--resume"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}\n{}", text(&out.stderr));
    let log = case.log();
    let run = log[0]["run"].as_str().unwrap();
    assert!(
        stdout.starts_with(&format!("1 of 1 candidates committed on branch {run} ")),
        "{stdout}"
    );
    assert_eq!(log.len(), 2, "{log:#?}");
    assert!(
        (log.iter()).all(|e| e["run"] == run && e["outcome"] == "commit" && e["attempt"] == 1),
        "{log:#?}"
    );
    assert_ne!(log[0]["candidate"], log[1]["candidate"]);
    // the same worktree, with both commits and without the file
    let worktrees = fs::read_dir(case.state("")).unwrap().filter(|e| {
        let name = e.as_ref().unwrap().file_name();
        name.to_string_lossy().starts_with("wt-")
    });
    assert_eq!(worktrees.count(), 1);
    assert_eq!(git(&wt, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(wt.join("src/lib.rs")).unwrap(), twice);
    assert_eq!(
        fs::read_to_string(case.state("base.json")).unwrap(),
        atlas(4, true)
    );

    let mut report = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    let out = report.arg("report").arg(&case.repo).output().unwrap();
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let head = format!(
        "# atlas-harness run {run}\n\n- mode: struct\n- candidates: 2 (2 committed, 0 failed)\n\
         - failed at stage 0: 0, stage 1: 0, stage 2: 0, stage 3: 0\n"
    );
    assert!(stdout.starts_with(&head), "{stdout}");
    for e in &log {
        let row = format!(
            "\n| {} | {} | 1 | commit | {} | - | - | 0 | ",
            e["candidate"].as_str().unwrap(),
            e["kind"].as_str().unwrap(),
            &e["commit"].as_str().unwrap()[..7]
        );
        assert!(stdout.contains(&row), "{row:?} is missing from\n{stdout}");
    }
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn bin_only_target_runs_custom_tests_then_extra_check_on_each_attempt() {
    let case = Case::new(
        "bin",
        &[
            vec![Op::Write("bench.txt", "99".into())],
            vec![Op::Write("ready.txt", "ready".into())],
        ],
    );
    fs::remove_file(case.repo.join("src/lib.rs")).unwrap();
    fs::write(
        case.repo.join("src/main.rs"),
        format!("{LIB}\nfn main() {{}}\n#[test] fn uses_custom_suite() {{ panic!() }}"),
    )
    .unwrap();
    fs::create_dir(case.repo.join("benches")).unwrap();
    fs::write(
        case.repo.join("benches/nightly.rs"),
        "compile_error!(\"bench-only\");",
    )
    .unwrap();
    git(&case.repo, &["add", "-A"]);
    git(&case.repo, &["commit", "-qm", "bin only"]);
    let mut base: Value = serde_json::from_str(&atlas(0, true)).unwrap();
    base["tests"] = json!([]);
    for f in base["base"]["functions"].as_array_mut().unwrap() {
        f["file"] = json!("src/main.rs");
    }
    for file in ["base.json", "head.json"] {
        fs::write(case.side.join(file), base.to_string()).unwrap();
    }
    let checks = case.side.join("checks.txt");
    let target_dir = case.side.join("target");
    let (custom, extra) = if cfg!(windows) {
        (
            format!(
                "@>>\"{}\" echo %CD%\r\n@>>\"{}\" echo %CARGO_TARGET_DIR%\r\n",
                checks.display(),
                checks.display()
            ),
            format!(
                "@>>\"{}\" echo extra\r\n@if not exist ready.txt exit /b 1\r\n",
                checks.display()
            ),
        )
    } else {
        (
            format!(
                "printf '%s\\n' \"$PWD\" \"$CARGO_TARGET_DIR\" >> \"{}\"\n",
                checks.display()
            ),
            format!(
                "echo extra >> \"{}\"\ntest -f ready.txt\n",
                checks.display()
            ),
        )
    };
    fs::write(case.script("custom"), custom).unwrap();
    fs::write(case.script("extra"), extra).unwrap();
    let out = case.run(&[
        "--mode",
        "struct",
        "--target",
        "demo::helper",
        "--limit",
        "0",
        "--target-dir",
        target_dir.to_str().unwrap(),
        "--test-cmd",
        &case.command("custom"),
        "--extra-check",
        &case.command("extra"),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = case.log();
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(log[0]["stage"], 1, "{log:#?}");
    assert_eq!(log[1]["outcome"], "commit", "{log:#?}");
    assert!(log.iter().all(|e| e["candidate"] == "demo::helper"
        && e["kind"] == "target"
        && e["selectedTests"] == 0));
    let wt = case.worktree();
    let checks = fs::read_to_string(checks).unwrap();
    assert_eq!(
        checks.lines().collect::<Vec<_>>(),
        [wt.to_str().unwrap(), target_dir.to_str().unwrap(), "extra"].repeat(2)
    );
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn missing_or_excluded_target_fails_before_the_agent_runs() {
    for (name, id, flags, error) in [
        (
            "missing",
            "demo::typo",
            None,
            "target not found in atlas: demo::typo",
        ),
        (
            "excluded",
            "demo::double",
            Some(("--exclude-prefix", r"src\")),
            "target demo::double is in excluded/read-only path src/lib.rs",
        ),
        (
            "readonly",
            "demo::double",
            Some(("--readonly-prefix", r"src\li")),
            "target demo::double is in excluded/read-only path src/lib.rs",
        ),
    ] {
        let case = Case::new(name, &[]);
        let mut args = vec!["--mode", "struct", "--target", id];
        if let Some((flag, prefix)) = flags {
            args.extend([flag, prefix]);
        }
        let out = case.run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains(error), "{stderr}");
        assert_eq!(
            fs::read_to_string(case.side.join("n.txt")).unwrap().trim(),
            "0"
        );
        let _ = fs::remove_dir_all(case.repo.parent().unwrap());
    }
}

#[test]
fn triage_prints_the_queue_as_json() {
    let data = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/extract-mini/atlas-data.json"
    );
    let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
    let out = c
        .args(["triage", data, "--mode", "struct", "--limit", "3"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let queue: Value = serde_json::from_slice(&out.stdout).unwrap();
    let queue = queue.as_array().unwrap();
    assert_eq!(queue.len(), 3);
    for c in queue {
        assert_eq!(c["kind"], "hotspot");
        assert!(
            c["id"].is_string() && c["file"].is_string() && c["line"].is_u64(),
            "{c}"
        );
        assert!(
            c["commands"].as_u64().unwrap() > 0,
            "functions a command reaches come first: {c}"
        );
    }
}
