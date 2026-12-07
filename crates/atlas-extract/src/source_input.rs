//! Identity of the source text consumed when constructing a graph. Separate from compiler caches.
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::process::Command;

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

/// Stage each indexed file under the workspace root before target ownership is known.
/// A target can load a module via #[path] from outside its package directory.
pub(crate) fn read_workspace(input: &crate::Input) -> Vec<Option<String>> {
    input
        .index
        .documents
        .iter()
        .map(|doc| {
            let local = Path::new(&doc.path)
                .components()
                .all(|c| matches!(c, Component::CurDir | Component::Normal(_)));
            (local && !input.config.excluded(&doc.path))
                .then(|| (input.read)(&doc.path))
                .flatten()
        })
        .collect()
}

pub struct SourceReader<'a> {
    root: &'a Path,
    files: RefCell<BTreeMap<String, [u8; 32]>>,
    changed_during_read: Cell<bool>,
}

impl<'a> SourceReader<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            files: RefCell::default(),
            changed_during_read: Cell::new(false),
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
        if self
            .files
            .borrow_mut()
            .insert(key, digest)
            .is_some_and(|old| old != digest)
        {
            self.changed_during_read.set(true);
        }
        Some(text)
    }

    pub fn finish(self) -> SourceInput {
        let files = self.files.into_inner();
        let files_read = files.len();
        let source_sha256 = (!self.changed_during_read.get()).then(|| {
            let mut h = Sha256::new();
            h.update(b"repo-atlas/read-source/v1\0");
            for (path, digest) in files {
                h.update((path.len() as u64).to_le_bytes());
                h.update(path.as_bytes());
                h.update(digest);
            }
            h.finalize().iter().map(|b| format!("{b:02x}")).collect()
        });
        let (head, git_state) = git_state(self.root);
        SourceInput {
            head,
            git_state,
            files_read,
            source_sha256,
            snapshot_id: None,
            snapshot_label: None,
        }
    }
}

fn git_state(dir: &Path) -> (Option<String>, GitState) {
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
