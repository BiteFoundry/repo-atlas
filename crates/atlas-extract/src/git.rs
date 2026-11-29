//! The commit a checkout is at, from `git log`.
use atlas_model::schema::BaseCommit;
use std::path::Path;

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

#[cfg(test)]
mod tests {
    #[test]
    fn pr_numbers() {
        assert_eq!(super::pr_number("Fix the thing (#2871)"), Some(2871));
        assert_eq!(
            super::pr_number("Merge pull request #12 from a/b"),
            Some(12)
        );
        assert_eq!(super::pr_number("Bump to 0.5 (see #3)"), None);
    }
}
