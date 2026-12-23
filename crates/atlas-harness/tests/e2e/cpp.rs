use super::workspace::{Case, LIB, Op, atlas, git};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;

/// A cmake project without a compiler: its one ctest test, Demo.doubles, compares two files.
const CMAKE: &str = "cmake_minimum_required(VERSION 3.20)\nproject(demo NONE)\nenable_testing()\n\
    add_test(NAME Demo.doubles COMMAND ${CMAKE_COMMAND} -E compare_files \
    ${CMAKE_SOURCE_DIR}/got.txt ${CMAKE_SOURCE_DIR}/want.txt)\n";

fn runs(tool: &str) -> bool {
    let out = Command::new(tool).arg("--version").output();
    out.is_ok_and(|o| o.status.success())
}

/// [`Case::new`] made a C++ case: the repository is the cmake project of [`CMAKE`] with `files`, the
/// atlas says `repo.lang` cpp and has `test` as the one test of demo::double, and `repo-atlas` on the
/// PATH is a script that keeps its arguments (update-args.txt) and answers `update` with `delta`.
/// None where cmake (on Windows also ninja, for a build folder of one configuration) is missing.
pub(super) fn cpp_case(
    name: &str,
    steps: &[Vec<Op>],
    files: &[(&str, &str)],
    test: &str,
    delta: Value,
) -> Option<Case> {
    if !runs("cmake") || (cfg!(windows) && !runs("ninja")) {
        eprintln!("SKIP: cmake(Windows는 ninja도)가 없어 C++ 하네스 사례 {name}을 건너뜀");
        return None;
    }
    let mut case = Case::new(name, steps);
    let common = [
        ("CMakeLists.txt", CMAKE),
        ("want.txt", "ok\n"),
        ("got.txt", "ok\n"),
    ];
    for (file, content) in common.iter().chain(files) {
        fs::write(case.repo.join(file), content).unwrap();
    }
    fs::write(case.repo.join(".gitignore"), "/build\n").unwrap();
    git(&case.repo, &["add", "-A"]);
    git(&case.repo, &["commit", "-q", "-m", "cmake"]);

    let mut base: Value = serde_json::from_str(&atlas(0, true)).unwrap();
    base["repo"]["lang"] = json!("cpp");
    base["tests"] = json!([{"name": test, "crate": "demo", "entry": ["demo::double"]}]);
    fs::write(case.side.join("base.json"), base.to_string()).unwrap();
    fs::write(case.side.join("delta.json"), delta.to_string()).unwrap();
    let at = |file: &str| case.side.join(file).display().to_string();
    let (file, script) = if cfg!(windows) {
        let script = format!(
            "@echo off\r\nif \"%~2\"==\"--help\" exit /b 0\r\n>\"%~7\" echo {{}}\r\nset \"dest=%~9\"\r\n:args\r\nif \"%~1\"==\"\" goto done\r\n\
             >>\"{}\" echo(%~1\r\nshift\r\ngoto args\r\n:done\r\ncopy /y \"{}\" \"%dest%\" >nul\r\n",
            at("update-args.txt"),
            at("delta.json")
        );
        ("repo-atlas.cmd", script)
    } else {
        let script = format!(
            "#!/bin/sh\nif [ \"$2\" = --help ]; then exit 0; fi\necho '{{}}' > \"$7\"\nprintf '%s\\n' \"$@\" >> \"{}\"\ncp \"{}\" \"$9\"\n",
            at("update-args.txt"),
            at("delta.json")
        );
        ("repo-atlas", script)
    };
    fs::write(case.side.join(file), script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(case.side.join(file), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut path = vec![case.side.clone()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    case.env.push(("PATH", std::env::join_paths(path).unwrap()));
    if cfg!(windows) {
        case.env.push(("CMAKE_GENERATOR", "Ninja".into()));
    }
    Some(case)
}

#[test]
fn cpp_struct_mode_builds_with_cmake_falls_back_to_every_ctest_test_and_applies_the_update_delta() {
    let good = format!("// tidy\n// tidy\n{LIB}");
    // the atlas after the change: both functions two lines further down, the call kept
    let moved: Value = serde_json::from_str(&atlas(2, true)).unwrap();
    let delta = json!({"schema": "repo-atlas-delta/1", "base": {"functions": 2, "edges": 1},
        "functions": moved["base"]["functions"]});
    let steps = [
        // candidate 1: a change that breaks the test, then the test's file put right
        vec![
            Op::Write("src/lib.rs", good.clone()),
            Op::Write("got.txt", "bad\n".into()),
        ],
        vec![Op::Write("got.txt", "ok\n".into())],
        // candidate 2
        vec![Op::Write("notes.txt", "x\n".into())],
    ];
    // the atlas names a test ctest does not have, as when a test binary is registered whole
    // CTest reads the include on every invocation. Only a full run executes FullMarker.
    let cmake = format!(
        "{CMAKE}set_property(DIRECTORY PROPERTY TEST_INCLUDE_FILES \
        \"${{CMAKE_SOURCE_DIR}}/invoked.cmake\")\n\
        add_test(NAME FullMarker COMMAND ${{CMAKE_COMMAND}} -P ${{CMAKE_SOURCE_DIR}}/full.cmake)\n"
    );
    let files = [
        ("CMakeLists.txt", cmake.as_str()),
        (
            "invoked.cmake",
            r#"file(APPEND "${CMAKE_CURRENT_LIST_DIR}/build/ctest.log" "ctest\n")"#,
        ),
        (
            "full.cmake",
            r#"file(APPEND "${CMAKE_CURRENT_LIST_DIR}/build/ctest.log" "full\n")"#,
        ),
    ];
    let Some(case) = cpp_case("cpp struct", &steps, &files, "Gone.test", delta) else {
        return;
    };
    let out = case.run(&["--mode", "struct", "--limit", "2", "--max-attempts", "2"]);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.starts_with("2 of 2 candidates committed"),
        "{stdout}"
    );

    let log = case.log();
    let seen: Vec<_> = (log.iter())
        .map(|e| (e["outcome"].as_str(), e["stage"].as_u64()))
        .collect();
    assert_eq!(
        seen,
        [
            (Some("fail"), Some(1)),
            (Some("commit"), None),
            (Some("commit"), None)
        ],
        "{log:#?}"
    );
    assert!(log.iter().all(|e| e["selectedTests"] == 1), "{log:#?}");
    // -R found no Gone.test, so every test ran, and Demo.doubles is the one that failed
    let reason = log[0]["reason"].as_str().unwrap();
    assert!(
        reason.contains("Demo.doubles") && !reason.contains("No tests were found"),
        "{reason}"
    );
    assert_eq!(log[1]["violations"], json!([]));

    // repo-atlas update ran once for each commit, against the harness's base.json
    let args = fs::read_to_string(case.side.join("update-args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    let base_path = case.state("base.json");
    let delta_path = case.state("delta.json");
    let cdb = Path::new("build").join("compile_commands.json");
    let want = [
        "update",
        base_path.to_str().unwrap(),
        ".",
        "--compile-commands",
        cdb.to_str().unwrap(),
        "--report",
    ];
    assert_eq!(args.len(), 18);
    for call in args.as_chunks::<9>().0 {
        assert_eq!(&call[..6], want);
        assert!(call[6].starts_with(&format!(
            "{}.pending.",
            case.state("candidate-report.json").display()
        )));
        assert_eq!(call[7], "--out");
        assert!(call[8].starts_with(&format!("{}.pending.", delta_path.display())));
        assert!(!Path::new(call[6]).exists() && !Path::new(call[8]).exists());
    }
    assert_ne!(args[8], args[17]);
    assert!(delta_path.is_file() && case.state("candidate-report.json").is_file());
    let calls = fs::read_to_string(case.worktree().join("build/ctest.log")).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        ["ctest", "ctest", "full"].repeat(3)
    );
    // the applied delta is the base of the second candidate: its lines are the moved ones
    let base: Value =
        serde_json::from_str(&fs::read_to_string(case.state("base.json")).unwrap()).unwrap();
    assert_eq!(base["repo"]["lang"], "cpp");
    assert!(base["compileConfig"].get("units").is_none());
    assert_eq!(base["base"]["functions"], moved["base"]["functions"]);
    let third = case.prompt(3);
    let (name, line) = if log[2]["candidate"] == "demo::double" {
        ("double", 3)
    } else {
        ("helper", 7)
    };
    let heading = format!("### demo::{name} (src/lib.rs:{line}-{})", line + 2);
    assert!(
        third.contains(&heading),
        "{heading:?} is missing from\n{third}"
    );

    let wt = case.worktree();
    assert_eq!(git(&wt, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(wt.join("src/lib.rs")).unwrap(), good);
    assert!(wt.join("build/CMakeCache.txt").exists());
    assert_eq!(git(&case.repo, &["status", "--porcelain"]), "");
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
}

#[test]
fn cpp_excludes_submodule_candidates_and_restores_dirty_files_after_rejection() {
    let steps = [
        vec![Op::Write("note.txt", "build the first candidate".into())],
        vec![
            Op::Write("vendor lib/src/lib.rs", "changed".into()),
            Op::Write("vendor lib/stray.txt", "new".into()),
            Op::Write("product.txt", "uses changed dependency".into()),
        ],
    ];
    let delta = json!({"schema": "repo-atlas-delta/1", "base": {"functions": 3, "edges": 1}});
    let Some(mut case) = cpp_case("cpp-submodule", &steps, &[], "Demo.doubles", delta) else {
        return;
    };
    let dependency = Case::new("dependency", &[]);
    git(
        &dependency.repo,
        &["commit", "--allow-empty", "-qm", "pinned revision"],
    );
    // The final retry also moves the submodule HEAD. Rollback must restore the parent's gitlink.
    let moved_head = case.side.join("moved-head.txt");
    fs::write(
        case.script("step3"),
        format!("git -C \"vendor lib\" checkout -q HEAD~1\ngit -C \"vendor lib\" rev-parse HEAD > \"{}\"\n", moved_head.display()),
    )
    .unwrap();
    git(
        &case.repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            dependency.repo.to_str().unwrap(),
            "vendor lib",
        ],
    );
    let cmake = format!(
        "{CMAKE}if(NOT EXISTS \"${{CMAKE_SOURCE_DIR}}/vendor lib/src/lib.rs\")\n\
        message(FATAL_ERROR \"missing submodule\")\nendif()\n"
    );
    fs::write(case.repo.join("CMakeLists.txt"), cmake).unwrap();
    git(&case.repo, &["add", "-A"]);
    git(&case.repo, &["commit", "-qm", "add dependency"]);
    case.env.push(("GIT_ALLOW_PROTOCOL", "file".into()));
    let path = case.side.join("base.json");
    let mut base: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let mut vendor = base["base"]["functions"][0].clone();
    vendor["id"] = json!("vendor::big");
    vendor["file"] = json!("vendor lib/src/lib.rs");
    vendor["endLine"] = json!(500);
    base["base"]["functions"]
        .as_array_mut()
        .unwrap()
        .push(vendor);
    fs::write(path, base.to_string()).unwrap();

    let out = case.run(&["--mode", "struct", "--max-attempts", "2"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = case.log();
    assert_eq!(log.len(), 3, "{log:#?}");
    assert!(log.iter().all(|e| e["candidate"] != "vendor::big"));
    assert_eq!(log[0]["outcome"], "commit", "{log:#?}");
    for entry in &log[1..] {
        assert_eq!(entry["stage"], 0, "{entry}");
        assert!(
            entry["reason"]
                .as_str()
                .unwrap()
                .contains("submodule vendor lib has uncommitted changes")
        );
    }
    let wt = case.worktree();
    assert_eq!(
        git(&wt, &["status", "--porcelain", "--ignore-submodules=none"]),
        ""
    );
    assert_eq!(
        fs::read_to_string(wt.join("vendor lib/src/lib.rs")).unwrap(),
        fs::read_to_string(case.repo.join("vendor lib/src/lib.rs")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(moved_head).unwrap().trim(),
        git(&dependency.repo, &["rev-parse", "HEAD~1"])
    );
    assert!(!wt.join("vendor lib/stray.txt").exists());
    assert!(!wt.join("product.txt").exists());
    let _ = fs::remove_dir_all(case.repo.parent().unwrap());
    let _ = fs::remove_dir_all(dependency.repo.parent().unwrap());
}

#[test]
fn e01_cli_scopes_and_timeout() {
    use std::io::Write;
    use std::process::Stdio;
    let c = Case::new("triage-scope", &[]);
    let path = c.side.join("base.json");
    let mut a: Value = serde_json::from_str(&atlas(0, true)).unwrap();
    a["base"]["functions"][1]["file"] = json!("include/help.rs");
    fs::write(&path, a.to_string()).unwrap();
    let run = |args: &[&str], code| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
            .arg("triage")
            .arg(&path)
            .args(["--mode", "struct"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if args.contains(&"-") {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"\n  # src/lib.rs\n include/help.rs \r\n")
                .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let all = run(&[], 0);
    assert_eq!(all.as_array().unwrap().len(), 2);
    let src = run(&["--include-prefix", "src"], 0);
    assert_eq!(src, json!([all[1]]));
    let header = run(&["--files-from", "-"], 0);
    assert_eq!(header, json!([all[0]]));
    assert_eq!(
        run(
            &[
                "--include-prefix",
                "src",
                "--files-from",
                "-",
                "--seed",
                "helper",
                "--depth",
                "1",
                "--direction",
                "callers"
            ],
            0
        ),
        all
    );
    assert_eq!(
        run(&["--seed", "helper", "--direction", "callees"], 0),
        header
    );
    assert_eq!(run(&["--seed", "demo::double", "--depth", "0"], 0), src);
    let timeout = run(&["--time-budget", "0"], 1);
    assert_eq!(timeout["incomplete"], true);
    assert_eq!(timeout["reason"], "time_budget_exceeded");
    let out = c.run(&["--mode", "struct", "--baseline-only"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("version = 2"));
}

#[test]
fn a04_v1_promotion_remembers_new_translation_units() {
    let entry = |file: &str| json!({"directory":".","file":file,"arguments":["clang++","-c",file]});
    let initial = json!([entry("main.cpp")]).to_string();
    let expanded = json!([entry("main.cpp"), entry("extra.cpp")]).to_string();
    let mut c = Case::new(
        "cpp-new-tu",
        &[
            vec![Op::Write("compile_commands.json", expanded)],
            vec![Op::Write("compile_commands.json", initial.clone())],
        ],
    );
    fs::write(
        c.repo.join("main.cpp"),
        "int foo(int n){return n+1;}\nint main(){return foo(2);}\n",
    )
    .unwrap();
    fs::write(c.repo.join("extra.cpp"), "// no functions\n").unwrap();
    fs::write(c.repo.join("compile_commands.json"), initial).unwrap();
    git(&c.repo, &["add", "-A"]);
    git(&c.repo, &["commit", "-qm", "cpp sources"]);
    let control = super::p4_rsi::control();
    let path = std::env::var_os("PATH").unwrap();
    c.env.push((
        "PATH",
        std::env::join_paths(
            std::iter::once(control.parent().unwrap().to_owned())
                .chain(std::env::split_paths(&path)),
        )
        .unwrap(),
    ));
    let out = Command::new(control)
        .current_dir(&c.repo)
        .args([
            "build",
            ".",
            "--lang",
            "cpp",
            "--no-ir",
            "--no-cmake",
            "--out",
        ])
        .arg(c.side.join("base.json"))
        .arg("--overwrite")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let flags = [
        "--mode",
        "struct",
        "--build-cmd",
        "echo ok",
        "--test-cmd",
        "echo ok",
        "--limit",
        "2",
        "--max-attempts",
        "1",
        "--compile-commands",
        "compile_commands.json",
    ];
    let out = c.run(&flags);
    assert!(out.status.success(), "{out:?}");
    let log = c.log();
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0]["outcome"], "commit", "{log:?}");
    assert_eq!(log[1]["stage"], 3, "{log:?}");
    assert!(
        log[1]["reason"].as_str().unwrap().contains("extra.cpp"),
        "{log:?}"
    );
    let base = c.state("base.json");
    let data = fs::read(&base).unwrap();
    let v: Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(
        v["compileConfig"]["units"],
        json!(["extra.cpp", "main.cpp"])
    );
    assert!(fs::read_dir(c.state("")).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".pending.")
    }));
    let mut legacy = v;
    legacy.as_object_mut().unwrap().remove("compileConfig");
    fs::write(&base, legacy.to_string()).unwrap();
    let out = c.run(&["--mode", "struct", "--resume"]);
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("rebuild base atlas"),
        "{out:?}"
    );
    assert_eq!(fs::read_to_string(base).unwrap(), legacy.to_string());
}

#[test]
fn a04_v1_checks_the_import_before_replacing_base() {
    let Some(c) = cpp_case("reject-modern", &[], &[], "Demo.doubles", Value::Null) else {
        return;
    };
    let path = c.side.join("base.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    data["compileConfig"] = json!({"units":["main.cpp"]});
    fs::write(path, data.to_string()).unwrap();
    fs::create_dir_all(c.state("")).unwrap();
    fs::write(c.state("base.json"), "previous").unwrap();
    let out = c.run(&["--mode", "struct"]);
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("upgrade --control-bin"),
        "{out:?}"
    );
    assert_eq!(
        fs::read_to_string(c.state("base.json")).unwrap(),
        "previous"
    );
}
