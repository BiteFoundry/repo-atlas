//! 17-14: two history builds of one repository at the same time (two threads of one process, so
//! they also share the process id). Each takes worktree paths of its own (a path another run
//! holds is skipped, not shared), so neither removes the other's worktree or configures CMake in
//! the other's build folder; both give the same data and leave no worktree behind. Without
//! libclang, cmake or git the test says so and passes.
use atlas_common::config::Config;
use atlas_cpp::history::{
    HistoryBuilt, HistoryOptions, Outcome, Range, build_history, build_history_owned,
};
use atlas_model::schema::{BaseCommit, Repo};
use std::path::{Path, PathBuf};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn skip() -> bool {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 C/C++ 히스토리 사례를 건너뜀: {e}");
        return true;
    }
    for tool in ["cmake", "git", "bash"] {
        if std::process::Command::new(tool)
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("SKIP: {tool}이 없어 C/C++ 히스토리 사례를 건너뜀");
            return true;
        }
    }
    false
}

fn history(repo: &Path, config: &Config, owned: bool) -> HistoryBuilt {
    let h = HistoryOptions {
        options: atlas_cpp::Options {
            dir: repo.to_path_buf(),
            compile_commands: None,
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "cpp-history".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: String::new(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config,
        },
        range: Range::Last(2),
        cache: None,
    };
    let outcome = if owned {
        build_history_owned(h)
    } else {
        build_history(&h)
    };
    match outcome.expect("history") {
        Outcome::Built(h) => *h,
        Outcome::UpToDate { last } => panic!("새 커밋 없음: {last}"),
    }
}

#[test]
fn two_history_builds_at_once_keep_their_own_worktrees() {
    if skip() {
        return;
    }
    let repo = std::env::temp_dir().join(format!("atlas-cpp-wt-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    // Use Git's shell so native paths reach Git Bash on Windows.
    let out = std::process::Command::new("git")
        .args(["-c", "alias.atlas-fixture=!bash", "atlas-fixture"])
        .arg(fixture("cpp-history/make-repo.sh"))
        .arg(&repo)
        .output()
        .expect("make-repo.sh");
    assert!(
        out.status.success(),
        "make-repo.sh: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(repo.join("atlas.toml")).unwrap_or_default();
    let config = Config::from_toml(&text).expect("config");

    let (one, two) = std::thread::scope(|s| {
        let a = s.spawn(|| history(&repo, &config, false));
        let b = s.spawn(|| history(&repo, &config, true));
        (a.join().expect("first"), b.join().expect("second"))
    });
    assert_eq!(one.snapshots, 3);
    assert_eq!(two.snapshots, 3);
    let data = |h: &HistoryBuilt| serde_json::to_string(&h.built.atlas).expect("data");
    assert!(data(&one) == data(&two), "두 build의 데이터가 다름");

    let list = std::process::Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&repo)
        .output()
        .expect("git worktree list");
    let list = String::from_utf8_lossy(&list.stdout).into_owned();
    assert_eq!(list.matches("worktree ").count(), 1, "{list}");
    // this process's worktree paths (the second run's) are gone too
    let mine = format!("repo-atlas-wt-{}-cpp", std::process::id());
    let left: Vec<String> = std::fs::read_dir(std::env::temp_dir())
        .expect("temp dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&mine))
        .collect();
    assert!(left.is_empty(), "임시 worktree가 남음: {left:?}");

    let _ = std::fs::remove_dir_all(&repo);
}
