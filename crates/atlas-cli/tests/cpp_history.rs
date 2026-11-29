//! C3-1 through the binary: `build --last` and `--append` of the C/C++ history fixture
//! (fixtures/cpp-history/make-repo.sh), then `diff` with the ctest command. Without libclang,
//! cmake or git the test says so and passes.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cpp-history");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    let _ = std::fs::remove_dir_all(&p);
    let _ = std::fs::remove_file(&p);
    p
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .args(args)
        .output()
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn tools() -> bool {
    for tool in ["cmake", "git", "bash"] {
        if Command::new(tool).arg("--version").output().is_err() {
            eprintln!("SKIP: {tool}이 없어 C/C++ 히스토리 사례를 건너뜀");
            return false;
        }
    }
    true
}

fn build(repo: &Path, extra: &[&str], out: &Path, cache: &Path) -> Output {
    let mut args: Vec<&std::ffi::OsStr> = vec!["build".as_ref(), repo.as_os_str()];
    args.extend(extra.iter().map(|s| std::ffi::OsStr::new(*s)));
    args.extend([
        "--out".as_ref(),
        out.as_os_str(),
        "--cache-dir".as_ref(),
        cache.as_os_str(),
        "--jobs".as_ref(),
        "2".as_ref(),
    ]);
    run(&args)
}

#[test]
fn cpp_history_and_diff_with_ctest() {
    if !tools() {
        return;
    }
    let repo = tmp("repo");
    // Use Git's shell so native paths reach Git Bash on Windows.
    let made = Command::new("git")
        .args(["-c", "alias.atlas-fixture=!bash", "atlas-fixture"])
        .arg(fixture("cpp-history/make-repo.sh"))
        .arg(&repo)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", text(&made.stderr));
    let cache = tmp("cache");
    let data = tmp("data.json");
    let out = build(&repo, &["--last", "4"], &data, &cache);
    let stdout = text(&out.stdout);
    if text(&out.stderr).contains("libclang") && !out.status.success() {
        eprintln!("SKIP: libclang이 없음: {}", text(&out.stderr));
        return;
    }
    assert!(out.status.success(), "{stdout}\n{}", text(&out.stderr));
    assert!(stdout.contains("스냅샷 5 (기준 커밋 + 커밋 4)"), "{stdout}");
    assert!(
        stdout.contains("컴파일 명령: CMake configure 2, configure 그대로 3"),
        "{stdout}"
    );
    assert!(stdout.contains("PASS"), "{stdout}");

    // the commit that rewrote mul: one test, by name
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&data).unwrap()).unwrap();
    let second = v["commits"][0]["sha"].as_str().unwrap().to_string();
    let out = run(&[
        "diff".as_ref(),
        data.as_os_str(),
        "--head".as_ref(),
        second.as_ref(),
    ]);
    let s = text(&out.stdout);
    assert!(out.status.success(), "{s}\n{}", text(&out.stderr));
    assert!(
        s.contains("BIN calc  직접 3촌  main(int, char **) → eval → mul"),
        "{s}"
    );
    assert!(
        s.ends_with("ctest --output-on-failure \\\n  -R '^(Calc\\.Mul)$'\n"),
        "{s}"
    );
    assert!(!s.contains("nextest"), "{s}");
    // the last commit changed CMakeLists.txt: every test
    let out = run(&[
        "diff".as_ref(),
        data.as_os_str(),
        "--format".as_ref(),
        "json".as_ref(),
    ]);
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["verdict"], "full");
    assert_eq!(j["ctest"], "ctest --output-on-failure");
    assert!(j.get("nextest").is_none());

    // --append from the third commit gives the same data
    let part = tmp("part.json");
    let out = build(&repo, &["--commits", "HEAD~4..HEAD~2"], &part, &cache);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = build(&repo, &["--append", part.to_str().unwrap()], &part, &cache);
    let s = text(&out.stdout);
    assert!(out.status.success(), "{s}\n{}", text(&out.stderr));
    assert!(s.contains("이어 붙인 커밋 2 (데이터의 커밋 4)"), "{s}");
    assert!(s.contains("새로 파싱 0"), "the cache has every unit: {s}");
    assert_eq!(
        std::fs::read_to_string(&part).unwrap(),
        std::fs::read_to_string(&data).unwrap()
    );
    let out = build(&repo, &["--append", part.to_str().unwrap()], &part, &cache);
    assert!(
        text(&out.stdout).contains("새 커밋 없음"),
        "{}",
        text(&out.stdout)
    );

    // Rust-only options are still refused
    let out = build(&repo, &["--features", "x"], &tmp("x.json"), &cache);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("C/C++ 빌드는 --features를 받지 않음"));

    for p in [&repo, &cache] {
        let _ = std::fs::remove_dir_all(p);
    }
}
