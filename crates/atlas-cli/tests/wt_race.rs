//! 17-14: two history builds of one repository at the same time, sharing one temporary folder.
//! Each takes worktree paths of its own (a path another run holds is skipped, not shared), so
//! neither removes the other's worktree while it still reads it; both give the same data and
//! leave no worktree behind. Without rust-analyzer the test says so and passes.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wt-race");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    let _ = std::fs::remove_dir_all(&p);
    let _ = std::fs::remove_file(&p);
    p
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "atlas test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "atlas test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z")
        .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", text(&o.stderr));
    text(&o.stdout)
}

/// Writes `files` (path, content), refreshes Cargo.lock and commits.
fn commit(dir: &Path, title: &str, files: &[(&str, &str)]) {
    for (path, content) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let o = Command::new(cargo)
        .args(["generate-lockfile", "--offline", "--quiet"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o.stderr));
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "--quiet", "-m", title]);
}

const CARGO_TOML: &str =
    "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
/// Commands rooted at a function of every commit and at one the second commit adds.
const ATLAS_TOML: &str = "[[commands]]\nid = \"one\"\ngroup = \"CLI\"\nverb = \"CLI\"\nlabel = \"tiny one\"\nroot = \"tiny::one\"\n\n[[commands]]\nid = \"three\"\ngroup = \"CLI\"\nverb = \"CLI\"\nlabel = \"tiny three\"\nroot = \"tiny::three\"\n";
const LIB_A: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Two.\npub fn two() -> u64 {\n    one() + one()\n}\n";
const LIB_B: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Two.\npub fn two() -> u64 {\n    one() * 2\n}\n\n/// Three.\npub fn three() -> u64 {\n    two() + one()\n}\n";
const LIB_C: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Three.\npub fn three() -> u64 {\n    one() + one() + one()\n}\n";

#[test]
fn two_history_builds_at_once_keep_their_own_worktrees() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let repo = tmp("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "--quiet"]);
    commit(
        &repo,
        "A one and two",
        &[
            ("Cargo.toml", CARGO_TOML),
            (".gitignore", "/target\n"),
            ("atlas.toml", ATLAS_TOML),
            ("src/lib.rs", LIB_A),
        ],
    );
    commit(&repo, "B three", &[("src/lib.rs", LIB_B)]);
    commit(&repo, "C no two", &[("src/lib.rs", LIB_C)]);
    // one temporary folder for both, as two builds a user starts see it: the worktree paths
    // are made there
    let shared = tmp("tmpdir");
    std::fs::create_dir_all(&shared).unwrap();
    let outs = [tmp("one.json"), tmp("two.json")];
    // with a target folder given the builds skip `cargo metadata`, so both reach their
    // worktrees at about the same moment
    let target = tmp("target");
    // three commits in three jobs: three worktrees each, at the same paths for both runs
    let runs: Vec<std::process::Child> = outs
        .iter()
        .map(|out| {
            Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
                .arg("build")
                .arg(&repo)
                .args(["--commits", "HEAD~2..HEAD", "--jobs", "3", "--out"])
                .arg(out)
                .env("TMPDIR", &shared)
                .env("TMP", &shared)
                .env("TEMP", &shared)
                .env("CARGO_TARGET_DIR", &target)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let done: Vec<Output> = runs
        .into_iter()
        .map(|c| c.wait_with_output().unwrap())
        .collect();
    for o in &done {
        assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
    }
    let one = std::fs::read(&outs[0]).unwrap();
    let two = std::fs::read(&outs[1]).unwrap();
    assert!(one == two, "두 build의 데이터가 다름");
    let left: Vec<String> = std::fs::read_dir(&shared)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("repo-atlas-wt-"))
        .collect();
    assert!(left.is_empty(), "임시 worktree가 남음: {left:?}");
    let list = git_in(&repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(list.matches("worktree ").count(), 1, "{list}");

    for p in [&repo, &shared, &target, &outs[0], &outs[1]] {
        let _ = std::fs::remove_dir_all(p);
        let _ = std::fs::remove_file(p);
    }
}
