#[path = "support/workspace.rs"]
mod workspace;
use serde_json::json;
use std::fs;
use std::process::Command;
use workspace::Workspace;

const CHART: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/statechart-strata/statechart"
);
const DATA: &str = include_str!("../../../fixtures/statechart-strata/atlas-data.json");

#[test] // T-A03-1
fn baseline_report_is_protected_before_parsing() {
    let w = Workspace::new("guard-report");
    w.write("report", "baseline");
    for args in [
        &["build", ".", "--lang", "cpp", "--report-out", "report"][..],
        &[
            "update", "missing", ".", "--out", "delta", "--report", "report",
        ],
    ] {
        assert!(w.cli(args, 2).contains("--overwrite"));
    }
    assert_eq!(fs::read(w.0.join("report")).unwrap(), b"baseline");
    for (cmd, direction, alias) in [
        ("build", "WRITE:", "report-out"),
        ("update", "WRITE:", "report-out"),
        ("mcp", "READ:", "report-in"),
        ("gate", "READ:", "report-in"),
    ] {
        let help = w.cli(&[cmd, "--help"], 0);
        assert!(help.contains(direction) && help.contains(alias), "{help}");
    }
}

#[test] // T-A03-2
fn overwrite_is_explicit_and_only_real_outputs_count() {
    let w = Workspace::new("guard-overwrite");
    w.write("data", DATA);
    w.write("out", "old");
    w.write("report", "old");
    let mut args = vec![
        "build",
        "--data",
        "data",
        "--statechart",
        CHART,
        "--out",
        "out",
        "--report",
        "report",
    ];
    assert!(w.cli(&args, 2).contains("--overwrite"));
    args.push("--overwrite");
    w.cli(&args, 0);
    assert!(w.json("report")["statechart"].is_object());
    assert_eq!(w.json("out")["schema"], "repo-atlas/1");
    assert!(
        w.cli(&["pack", "data", "--out", "out"], 2)
            .contains("--overwrite")
    );
    w.cli(&["pack", "data", "--out", "out", "--overwrite"], 0);
    assert!(
        fs::read(w.0.join("out"))
            .unwrap()
            .starts_with(b"<!doctype html>")
    );
    w.write(
        "ui/a.tcl",
        "proc go {} { return 1 }\nbutton .go -command go\n",
    );
    w.cli(
        &[
            "build", "ui", "--lang", "tcl", "--out", "ui.json", "--report", "report",
        ],
        0,
    );
    assert!(w.json("report")["statechart"].is_object());
}

#[test] // T-A03-3
fn explicit_discovered_and_companion_inputs_are_protected() {
    let w = Workspace::new("guard-inputs");
    let collision = |args: &[&str], dest: &str| {
        let mut a = args.to_vec();
        a.extend(["--out", dest, "--overwrite"]);
        let err = w.cli(&a, 2);
        assert!(err.contains("입력"), "{a:?}: {err}");
    };
    for flag in [
        "--changed-files",
        "--changed-files-json",
        "--config",
        "--base-report",
        "--compile-commands",
    ] {
        collision(
            &["update", "base", ".", flag, "missing/list"],
            "missing/sub/../list",
        );
    }
    collision(&["update", "base", "."], "base");
    collision(&["build", ".", "--scip", "missing"], "missing");
    collision(&["pack", "data"], "data");
    for path in [
        "viewer.html",
        "dist/engine.js",
        "dist/app.js",
        "dist/atlas.wasm",
    ] {
        collision(&["pack", "data", "--template", "viewer.html"], path);
    }
    w.write("chart/SPEC.cfg", "optional");
    w.write("chart/report.md", "optional");
    for path in [
        "SPEC.tla",
        "graph.dot",
        "trace.json",
        "SPEC.cfg",
        "report.md",
    ] {
        collision(
            &["build", "--data", "data", "--statechart", "chart"],
            &format!("chart/{path}"),
        );
    }
    w.write("repo/build/compile_commands.json", "bad json");
    let build = ["build", "repo", "--lang", "cpp"];
    collision(&build, "repo/build/compile_commands.json");
    w.write("repo/compile_commands.json", "bad json");
    collision(&build, "repo/compile_commands.json");
    w.write(
        "repo/atlas.toml",
        "[cpp]\ncompile_commands = 'custom.json'\n",
    );
    w.write("repo/custom.json", "bad json");
    collision(&build, "repo/atlas.toml");
    collision(&build, "repo/custom.json");
    collision(
        &[
            "build",
            "repo",
            "--lang",
            "cpp",
            "--compile-commands",
            "custom.json",
        ],
        "repo/custom.json",
    );
    w.write("base", DATA);
    for flag in ["--append", "--data"] {
        let mut args = vec![
            "build",
            flag,
            "base",
            "--out",
            "other",
            "--report",
            "base",
            "--overwrite",
        ];
        if flag == "--append" {
            args.push(".");
        } else {
            args.extend(["--statechart", CHART]);
        }
        assert!(w.cli(&args, 2).contains("입력"));
    }
}

#[test] // T-A03-4
fn outputs_cannot_alias() {
    let w = Workspace::new("guard-alias");
    let check = |a: &str, b: &str| {
        let err = w.cli(
            &[
                "build",
                ".",
                "--lang",
                "rust",
                "--out",
                a,
                "--report",
                b,
                "--overwrite",
            ],
            2,
        );
        assert!(err.contains("--out") && err.contains("--report"), "{err}");
    };
    check("absent/path", "absent/../absent/path");
    w.write("here", "old");
    check("here", "./here");
    #[cfg(windows)]
    check("NEW/Missing", "new/missing");
    #[cfg(unix)]
    {
        fs::hard_link(w.0.join("here"), w.0.join("hard")).unwrap();
        check("here", "hard");
        std::os::unix::fs::symlink(".", w.0.join("alias")).unwrap();
        check("alias/missing/new", "missing/new");
        std::os::unix::fs::symlink("missing", w.0.join("link")).unwrap();
        assert!(
            w.cli(&["pack", "no-data", "--out", "link"], 2)
                .contains("--overwrite")
        );
        assert!(w.0.join("link").is_symlink());
    }
}

#[test] // T-A03-5
fn in_place_chart_and_up_to_date_append() {
    let w = Workspace::new("guard-append");
    w.write("data", DATA);
    w.cli(&["build", "--data", "data", "--statechart", CHART], 0);
    assert!(w.json("data")["statechart"].is_object());
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--no-gpg-sign",
            "--allow-empty",
            "-m",
            "initial",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&w.0)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    w.write(
        "history",
        include_str!("../../../fixtures/strata/atlas-data.json"),
    );
    let history = w.json("history");
    let last = history["commits"].as_array().unwrap().last().unwrap()["sha"]
        .as_str()
        .unwrap();
    let text = history.to_string().replace(last, "HEAD");
    w.write("history", &text);
    let mut args = vec!["build", ".", "--lang", "rust", "--append", "history"];
    assert!(w.cli(&args, 0).contains("새 커밋 없음"));
    #[cfg(unix)]
    fs::hard_link(w.0.join("history"), w.0.join("alias")).unwrap();
    let alias = if cfg!(windows) { "HISTORY" } else { "alias" };
    args.extend(["--out", alias]);
    assert!(!w.cli(&args, 0).contains("복사함"));
    assert_eq!(fs::read_to_string(w.0.join("history")).unwrap(), text);
    *args.last_mut().unwrap() = "copy";
    assert!(w.cli(&args, 0).contains("복사함"));
    assert_eq!(fs::read_to_string(w.0.join("copy")).unwrap(), text);
    let mut invalid = w.json("history");
    invalid["base"]["functions"][0]["hash"] = json!("0000000000000000");
    w.write("history", invalid.to_string());
    args.push("--overwrite");
    assert!(w.cli(&args, 1).contains("fn_hash_mismatch"));
    assert_eq!(fs::read_to_string(w.0.join("copy")).unwrap(), text);
}

#[test] // T-A03-6
fn data_and_staging_errors_preserve_both_outputs() {
    let w = Workspace::new("guard-validation");
    w.write("out", "previous");
    w.write("report", "baseline");
    w.write("lib.cpp", "int leaf() { return 1; }\n");
    w.write(
        "compile_commands.json",
        json!([{"directory": w.0,"file":"lib.cpp","arguments":["clang++","-c","lib.cpp"]}])
            .to_string(),
    );
    let out = w.cli(
        &[
            "build",
            ".",
            "--lang",
            "cpp",
            "--no-ir",
            "--no-git",
            "--no-cmake",
            "--no-cache",
            "--out",
            "out",
            "--report",
            "report",
            "--overwrite",
        ],
        1,
    );
    assert!(out.contains("cmd_none"), "{out}");
    w.write("data", DATA);
    w.cli(
        &[
            "build",
            "--data",
            "data",
            "--statechart",
            CHART,
            "--out",
            "out",
            "--report",
            "missing/report",
            "--overwrite",
        ],
        2,
    );
    assert_eq!(fs::read(w.0.join("out")).unwrap(), b"previous");
    assert_eq!(fs::read(w.0.join("report")).unwrap(), b"baseline");
}

#[test] // T-A03-6
fn second_rename_failure_preserves_its_destination() {
    let w = Workspace::new("guard-rename");
    w.write("data", DATA);
    w.write("out", "previous");
    w.write("report/keep", "baseline");
    let args = [
        "build",
        "--data",
        "data",
        "--statechart",
        CHART,
        "--out",
        "out",
        "--report",
        "report",
        "--overwrite",
    ];
    assert!(w.cli(&args, 2).contains("게시 실패"));
    assert!(w.json("out")["statechart"].is_object());
    assert_eq!(fs::read(w.0.join("report/keep")).unwrap(), b"baseline");
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        w.write("locked", "baseline");
        w.write("out", "previous");
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(w.0.join("locked"))
            .unwrap();
        let mut args = args;
        args[8] = "locked";
        assert!(w.cli(&args, 2).contains("게시 실패"));
        assert!(w.json("out")["statechart"].is_object());
        assert_eq!(fs::read(w.0.join("locked")).unwrap(), b"baseline");
    }
}
