//! Identity of the source text consumed when constructing a graph. Separate from compiler caches.
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceInput {
    pub head: Option<String>,
    pub git_state: GitState,
    pub files_read: usize,
    pub source_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GitState {
    Clean,
    Dirty,
    Unknown,
}

impl std::fmt::Display for SourceInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match self.git_state {
            GitState::Clean => "깨끗함",
            GitState::Dirty => "변경 있음",
            GitState::Unknown => "판별 불가",
        };
        if self.head.is_none()
            && let Some(id) = self.snapshot_id.as_deref()
        {
            return match self.snapshot_label.as_deref() {
                Some(label) => write!(
                    f,
                    "색인 소스 {}개, SHA-256 {}, 스냅샷 {} ({label})",
                    self.files_read,
                    self.source_sha256.as_deref().unwrap_or("판별 불가"),
                    id
                ),
                None => write!(
                    f,
                    "색인 소스 {}개, SHA-256 {}, 스냅샷 {}",
                    self.files_read,
                    self.source_sha256.as_deref().unwrap_or("판별 불가"),
                    id
                ),
            };
        }
        write!(
            f,
            "색인 소스 {}개, SHA-256 {}, Git {} ({state})",
            self.files_read,
            self.source_sha256.as_deref().unwrap_or("판별 불가"),
            self.head.as_deref().unwrap_or("HEAD 없음")
        )
    }
}

/// Reads files on any thread; each read's digest is recorded under one lock.
pub struct SourceReader<'a> {
    root: &'a Path,
    files: Mutex<BTreeMap<String, [u8; 32]>>,
    changed_during_read: AtomicBool,
}

impl<'a> SourceReader<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            files: Mutex::default(),
            changed_during_read: AtomicBool::new(false),
        }
    }

    /// Hash the very bytes handed to the extractor, including text read for test dependencies.
    pub fn read(&self, rel: &str) -> Option<String> {
        let disk = self.root.join(Path::new(rel));
        self.read_from(rel, &disk)
    }

    /// Hash bytes read from an explicit `disk_path` (e.g. an overlay or external include root)
    /// while recording the digest under the stable repository-relative key `rel`.
    pub fn read_from(&self, rel: &str, disk_path: &Path) -> Option<String> {
        let path = Path::new(rel);
        let text = std::fs::read_to_string(disk_path).ok()?;
        let key = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        if files.insert(key, digest).is_some_and(|old| old != digest) {
            self.changed_during_read.store(true, Ordering::Relaxed);
        }
        Some(text)
    }

    pub fn finish(self) -> SourceInput {
        self.finish_with_digests().0
    }

    /// Like [`Self::finish`], also returning per-file 32-hex SHA-256 prefixes for the exact bytes
    /// read, or `None` if any file changed between two reads in the same build.
    pub fn finish_with_digests(self) -> (SourceInput, Option<BTreeMap<String, String>>) {
        let git = git_state(self.root);
        self.finish_with_digests_and_git(git)
    }

    /// Like [`Self::finish_with_digests`], taking a [`git_state`] gathered concurrently.
    pub fn finish_with_digests_and_git(
        self,
        git: (Option<String>, GitState),
    ) -> (SourceInput, Option<BTreeMap<String, String>>) {
        let files = self.files.into_inner().unwrap_or_else(|e| e.into_inner());
        let files_read = files.len();
        let stable = !self.changed_during_read.into_inner();
        let source_sha256 = stable.then(|| {
            let mut h = Sha256::new();
            h.update(b"repo-atlas/read-source/v1\0");
            for (path, digest) in &files {
                h.update((path.len() as u64).to_le_bytes());
                h.update(path.as_bytes());
                h.update(digest);
            }
            h.finalize().iter().map(|b| format!("{b:02x}")).collect()
        });
        let digests = stable.then(|| {
            files
                .into_iter()
                .map(|(path, digest)| (path, atlas_model::hash::file_hash_digest(&digest)))
                .collect()
        });
        let (head, git_state) = git;
        (
            SourceInput {
                head,
                git_state,
                files_read,
                source_sha256,
                snapshot_id: None,
                snapshot_label: None,
            },
            digests,
        )
    }
}

/// Queries `git status --porcelain=v2` for `dir` without taking optional locks.
pub fn git_state(dir: &Path) -> (Option<String>, GitState) {
    let result = Command::new("git")
        .current_dir(dir)
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
            "-z",
        ])
        .output();
    let Ok(out) = result else {
        return (None, GitState::Unknown);
    };
    if !out.status.success() {
        return (None, GitState::Unknown);
    }
    let mut head = None;
    let mut state = GitState::Clean;
    for field in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        if let Some(oid) = field.strip_prefix(b"# branch.oid ") {
            if oid.iter().all(u8::is_ascii_hexdigit) && !oid.is_empty() {
                head = std::str::from_utf8(oid).ok().map(str::to_owned);
            }
        } else if !field.starts_with(b"# ") {
            state = GitState::Dirty;
            // All branch headers precede the first path (which may contain arbitrary bytes).
            break;
        }
    }
    (head, state)
}
