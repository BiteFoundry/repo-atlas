//! Git metadata (`git log`) and temporary detached worktrees for history builds.
use atlas_model::schema::BaseCommit;
use std::path::{Path, PathBuf};

/// `(#123)` at the end of a squash-merge title, or `Merge pull request #123`.
pub fn pr_number(title: &str) -> Option<u64> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"(?:\(#(\d+)\)\s*$|^Merge pull request #(\d+))").expect("pattern")
    });
    let c = re.captures(title)?;
    c.get(1).or_else(|| c.get(2))?.as_str().parse().ok()
}

/// The commit at `rev` in the repository at `dir`: full object ID, title, PR number, commit date.
pub fn commit(dir: &Path, rev: &str) -> std::io::Result<BaseCommit> {
    let out = std::process::Command::new("git")
        .args(["log", "-1", "--format=%H%x00%s%x00%cs", rev, "--"])
        .current_dir(dir)
        .output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.trim_end().splitn(3, '\0');
    let (sha, title, date) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    Ok(BaseCommit {
        sha: sha.to_string(),
        title: (!title.is_empty()).then(|| title.to_string()),
        pr: pr_number(title),
        merged_at: (!date.is_empty()).then(|| date.to_string()),
    })
}

/// Runs git in `dir` without the repository's hooks: a build script there may have installed some
/// (e.g. a `post-checkout` hook that fails on `git worktree add`), and temporary history worktrees
/// are not the user's checkouts.
pub fn run(dir: &Path, args: &[&str]) -> std::io::Result<String> {
    let out = std::process::Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| std::io::Error::new(e.kind(), format!("git 실행 실패: {e}")))?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!(
            "git {} 실패: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Resolves `rev` to its full commit SHA in `dir`.
pub fn rev_parse(dir: &Path, rev: &str) -> std::io::Result<String> {
    Ok(run(
        dir,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?
    .trim()
    .to_string())
}

/// Whether `a` is an ancestor of `b` (or the same commit).
pub fn is_ancestor(dir: &Path, a: &str, b: &str) -> std::io::Result<bool> {
    let st = std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", a, b])
        .current_dir(dir)
        .status()
        .map_err(|e| std::io::Error::new(e.kind(), format!("git 실행 실패: {e}")))?;
    match st.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(std::io::Error::other(format!(
            "git merge-base --is-ancestor {a} {b} 실패 ({st})"
        ))),
    }
}

/// First-parent commits in `from..to`, oldest first.
pub fn first_parent(dir: &Path, from: &str, to: &str) -> std::io::Result<Vec<String>> {
    Ok(run(
        dir,
        &[
            "rev-list",
            "--first-parent",
            "--reverse",
            &format!("{from}..{to}"),
        ],
    )?
    .lines()
    .map(str::to_string)
    .collect())
}

/// A detached temporary worktree of a Git repository; removed with `--force` on drop, also on
/// errors.
#[derive(Debug)]
pub struct Worktree {
    repo: PathBuf,
    path: PathBuf,
}

impl Worktree {
    /// Acquires a detached worktree of `repo` at `rev` in [`std::env::temp_dir`]: tries `stable`,
    /// then `fallback`, then `{fallback}-2`..`{fallback}-99`.
    pub fn add(repo: &Path, stable: &str, fallback: &str, rev: &str) -> std::io::Result<Self> {
        Self::add_in(repo, &std::env::temp_dir(), stable, fallback, rev)
    }

    /// Acquires a detached worktree of `repo` at `rev` in `tmp`: at `stable`, else at `fallback`,
    /// else at `fallback` with a number (`2..100`).
    ///
    /// A path is taken atomically by creating its folder (`create_dir`, which fails with
    /// `AlreadyExists` when the folder is there), not by checking whether it exists: of two runs
    /// that want the same path at the same moment only one gets it, and the other goes on to the
    /// next, so neither checks out into or removes the other's worktree. A second failing
    /// `git worktree add` gives up, removing only the empty folder it created.
    fn add_in(
        repo: &Path,
        tmp: &Path,
        stable: &str,
        fallback: &str,
        rev: &str,
    ) -> std::io::Result<Self> {
        let _ = run(repo, &["worktree", "prune"]);
        let names = std::iter::once(stable.to_string())
            .chain(std::iter::once(fallback.to_string()))
            .chain((2..100).map(|n| format!("{fallback}-{n}")));
        let mut last: Option<std::io::Error> = None;
        let mut failed = 0;
        for name in names {
            let path = tmp.join(name);
            match std::fs::create_dir(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    last = Some(e);
                    break;
                }
            }
            // git takes an empty folder that is already there
            let p = path.to_string_lossy().into_owned();
            match run(repo, &["worktree", "add", "--detach", "--quiet", &p, rev]) {
                Ok(_) => {
                    return Ok(Self {
                        repo: repo.to_path_buf(),
                        path,
                    });
                }
                Err(e) => {
                    let _ = std::fs::remove_dir(&path);
                    last = Some(e);
                    failed += 1;
                    if failed == 2 {
                        break;
                    }
                }
            }
        }
        Err(match last {
            Some(e) => std::io::Error::new(
                e.kind(),
                format!("임시 worktree를 만들지 못함 ({}): {e}", tmp.display()),
            ),
            None => {
                std::io::Error::other(format!("임시 worktree를 만들지 못함 ({})", tmp.display()))
            }
        })
    }

    /// The path of this worktree checkout.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        let p = self.path.to_string_lossy().into_owned();
        let _ = run(&self.repo, &["worktree", "remove", "--force", &p]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("atlas-extract-git-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    fn git_cmd(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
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
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn init_repo(dir: &Path) {
        git_cmd(dir, &["init", "--quiet"]);
        std::fs::write(dir.join("hello.txt"), "v1\n").expect("write");
        git_cmd(dir, &["add", "-A"]);
        git_cmd(dir, &["commit", "--quiet", "-m", "initial"]);
    }

    fn worktree_list(repo: &Path) -> String {
        git_cmd(repo, &["worktree", "list", "--porcelain"])
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn pr_numbers() {
        assert_eq!(super::pr_number("Fix the thing (#2871)"), Some(2871));
        assert_eq!(
            super::pr_number("Merge pull request #12 from a/b"),
            Some(12)
        );
        assert_eq!(super::pr_number("Bump to 0.5 (see #3)"), None);
    }

    #[test]
    fn worktree_skips_occupied_paths_disables_hooks_and_cleans_up_on_drop() {
        let root = test_dir("skip-occupied");
        let repo = root.join("repo");
        let tmp = root.join("tmp");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        init_repo(&repo);
        let before = worktree_list(&repo);

        let marker = root.join("hook-ran");
        let hook = repo.join(".git/hooks/post-checkout");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\necho ran > \"{}\"\nexit 1\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let stable = tmp.join("stable-wt");
        let mine = tmp.join("mine-wt");
        std::fs::create_dir(&stable).unwrap();
        std::fs::write(stable.join("keep"), "other-run").unwrap();
        std::fs::create_dir(&mine).unwrap();
        std::fs::write(mine.join("keep"), "other-thread").unwrap();

        {
            let wt = Worktree::add_in(&repo, &tmp, "stable-wt", "mine-wt", "HEAD").unwrap();
            assert_eq!(wt.path(), tmp.join("mine-wt-2"));
            assert_eq!(
                std::fs::read_to_string(wt.path().join("hello.txt"))
                    .unwrap()
                    .trim(),
                "v1"
            );
            assert_eq!(worktree_list(&repo).matches("worktree ").count(), 2);
        }

        assert!(!marker.exists(), "post-checkout hook must not run");
        assert_eq!(
            std::fs::read_to_string(stable.join("keep")).unwrap(),
            "other-run"
        );
        assert_eq!(
            std::fs::read_to_string(mine.join("keep")).unwrap(),
            "other-thread"
        );
        assert!(!tmp.join("mine-wt-2").exists());
        assert_eq!(worktree_list(&repo), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_failure_cleans_up_and_preserves_worktree_list() {
        let root = test_dir("failure-cleanup");
        let repo = root.join("repo");
        let tmp = root.join("tmp");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        init_repo(&repo);
        let before = worktree_list(&repo);

        let err = Worktree::add_in(&repo, &tmp, "stable-wt", "mine-wt", "nonexistent-rev")
            .expect_err("invalid rev must fail");
        let msg = err.to_string();
        assert!(msg.contains("임시 worktree를 만들지 못함"), "{msg}");
        assert!(
            entries(&tmp).is_empty(),
            "leftover dirs: {:?}",
            entries(&tmp)
        );
        assert_eq!(worktree_list(&repo), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_retries_next_candidate_after_first_git_add_failure() {
        let root = test_dir("retry-after-fail");
        let repo = root.join("repo");
        let tmp = root.join("tmp");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        init_repo(&repo);

        // Register a locked worktree at `stable-wt`, then delete its directory so `worktree prune`
        // keeps the locked metadata while `create_dir(tmp/stable-wt)` succeeds. `git worktree add`
        // then fails on `stable-wt` because Git still considers that path a registered worktree,
        // exercising the retry path onto `mine-wt` and cleanup of the empty `tmp/stable-wt`.
        let locked_path = tmp.join("stable-wt");
        let locked_str = locked_path.to_string_lossy().into_owned();
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                "--quiet",
                &locked_str,
                "HEAD",
            ],
        );
        git_cmd(&repo, &["worktree", "lock", &locked_str]);
        std::fs::remove_dir_all(&locked_path).unwrap();
        let before = worktree_list(&repo);

        {
            let wt = Worktree::add_in(&repo, &tmp, "stable-wt", "mine-wt", "HEAD").unwrap();
            assert_eq!(wt.path(), tmp.join("mine-wt"));
            assert!(
                !locked_path.exists(),
                "failed candidate dir must be removed"
            );
            assert!(wt.path().join("hello.txt").is_file());
        }

        assert!(
            entries(&tmp).is_empty(),
            "leftover dirs: {:?}",
            entries(&tmp)
        );
        assert_eq!(worktree_list(&repo), before);
        let _ = std::fs::remove_dir_all(&root);
    }
}
