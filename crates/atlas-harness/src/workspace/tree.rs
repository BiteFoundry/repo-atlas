//! Candidate source trees, sealing, hashing, and freeze operations.

use super::{Current, FrozenSource, FsWorkspace, Slot, load, stage_run};
use crate::{
    baseline::{self, Manifest},
    config::NewFilesPolicy,
    patch::{self, Tree},
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn sha(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}
pub(super) fn digest(path: &Path) -> Result<String> {
    Ok(sha(
        &fs::read(path).with_context(|| path.display().to_string())?
    ))
}

#[derive(Default)]
pub(super) struct TreeData {
    pub(super) shape: BTreeMap<String, (String, u32)>,
    pub(super) files: Tree,
}
impl TreeData {
    pub(super) fn read(root: &Path) -> Result<Self> {
        let mut t = Self::default();
        let mut dirs = vec![root.to_owned()];
        ensure!(
            root.symlink_metadata()?.is_dir(),
            "invalid tree {}",
            root.display()
        );
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(d)? {
                let p = e?.path();
                let name = p
                    .strip_prefix(root)?
                    .to_str()
                    .context("invalid filename")?
                    .replace(std::path::MAIN_SEPARATOR, "/");
                let meta = p.symlink_metadata()?;
                let bits = 0;
                #[cfg(unix)]
                let mut bits = bits;
                let kind = if meta.is_dir() {
                    dirs.push(p.clone());
                    "dir".into()
                } else if meta.is_symlink() {
                    format!(
                        "link:{}",
                        fs::read_link(&p)?.to_str().context("invalid link")?
                    )
                } else {
                    ensure!(meta.is_file(), "unexpected type {name}");
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        bits = meta.mode() & 0o111;
                    }
                    t.files.insert(name.clone(), fs::read(&p)?);
                    "file".into()
                };
                t.shape.insert(name, (kind, bits));
            }
        }
        Ok(t)
    }
    /// Makes the files read-only too. Their executable bits stay.
    pub(super) fn seal(&self, root: &Path) -> Result<()> {
        for file in self.files.keys() {
            let path = root.join(file);
            let mut perm = path.metadata()?.permissions();
            perm.set_readonly(true);
            fs::set_permissions(path, perm)?;
        }
        self.seal_dirs(root)
    }
    pub(super) fn seal_dirs(&self, root: &Path) -> Result<()> {
        #[cfg(unix)]
        for (name, (kind, _)) in self.shape.iter().rev() {
            if kind == "dir" {
                permissions(&root.join(name), 0o555)?;
            }
        }
        permissions(root, 0o555)
    }
    pub(super) fn hash(&self) -> Result<String> {
        let mut h = Sha256::new();
        h.update(serde_json::to_vec(&self.shape)?);
        for bytes in self.files.values() {
            h.update(Sha256::digest(bytes));
        }
        Ok(hex(&h.finalize()))
    }
    pub(super) fn write(&self, root: &Path, editable: impl Fn(&str) -> bool) -> Result<()> {
        fs::create_dir(root)?;
        for (name, (kind, exec)) in &self.shape {
            let p = root.join(name);
            if kind == "dir" {
                fs::create_dir(p)?;
            } else if let Some(target) = kind.strip_prefix("link:") {
                #[cfg(unix)]
                std::os::unix::fs::symlink(target, p)?;
                #[cfg(windows)]
                if self
                    .shape
                    .get(&crate::p4::slash(
                        &crate::beam::lex_norm(&p.parent().unwrap().join(target))
                            .strip_prefix(root)?
                            .to_string_lossy(),
                    ))
                    .is_some_and(|(kind, _)| kind == "dir")
                {
                    std::os::windows::fs::symlink_dir(target, p)?;
                } else {
                    std::os::windows::fs::symlink_file(target, p)?;
                }
            } else {
                fs::write(&p, &self.files[name])?;
                permissions(&p, if editable(name) { 0o644 } else { 0o444 } | exec)?;
            }
        }
        Ok(())
    }
}
pub(super) fn permissions(path: &Path, mode: u32) -> Result<()> {
    let mut p = path.metadata()?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.set_mode(mode);
    }
    #[cfg(windows)]
    p.set_readonly(mode & 0o200 == 0);
    Ok(fs::set_permissions(path, p)?)
}

impl FsWorkspace {
    pub fn prepare_candidate(&self, parent: &Current, slot_id: &str, attempt: u32) -> Result<Slot> {
        self.prepare_candidate_from(&self.snapshot(parent).join("src"), slot_id, attempt)
    }
    /// A slot whose writable source is a copy of `source`: a parent's, or an earlier attempt's.
    pub(super) fn prepare_candidate_from(
        &self,
        source: &Path,
        slot_id: &str,
        attempt: u32,
    ) -> Result<Slot> {
        let slot = self.slot(slot_id, attempt)?;
        let m = load(&self.private().join("baseline.json"))?;
        let allowed = baseline::editable_baseline_files(&self.config, &m)?;
        TreeData::read(source)?.write(&slot.work.join("src"), |p| allowed.contains_key(p))?;
        Ok(slot)
    }
    pub fn collect_and_freeze(
        &self,
        parent: &Current,
        slot: &Slot,
        baseline: &Manifest,
    ) -> Result<FrozenSource> {
        self.freeze(parent, slot, baseline, false, &mut vec![])
    }
    /// `discarded` gets the new files that workspace.new_files = "discard" removed, on an error too.
    pub(super) fn freeze(
        &self,
        parent: &Current,
        slot: &Slot,
        m: &Manifest,
        is_macro: bool,
        discarded: &mut Vec<String>,
    ) -> Result<FrozenSource> {
        let mut base = TreeData::read(&self.snapshot(parent).join("src"))?;
        let src = slot.work.join("src");
        let mut edited = TreeData::read(&src)?;
        if self.config.workspace.new_files == NewFilesPolicy::Discard {
            let removed =
                stage_run::discard_new_files(&src, &base.shape, &edited.shape, discarded)?;
            if removed {
                edited = TreeData::read(&src)?;
            }
        }
        let diff = stage_run::diff_shape(&base.shape, &edited.shape);
        ensure!(diff.is_empty(), stage_run::format_shape_rejection(&diff));
        let allowed = baseline::editable_baseline_files(&self.config, m)?;
        let mut changed_files = Vec::new();
        for (name, bytes) in &edited.files {
            let old = &base.files[name];
            if old != bytes {
                ensure!(
                    !bytes.contains(&0) && !old.contains(&0),
                    "binary edit {name}"
                );
                changed_files.push(
                    allowed
                        .get(name.as_str())
                        .with_context(|| format!("read-only edit {name}"))?
                        .to_string(),
                );
            }
        }
        ensure!(!changed_files.is_empty(), "no changes");
        let (unified_diff, stats) = patch::diff_trees(&base.files, &edited.files)?;
        if let Some(limit) = self
            .config
            .gate
            .complexity
            .as_ref()
            .and_then(|c| c.loc_limit(is_macro))
        {
            ensure!(
                stats.added + stats.deleted <= limit,
                "max_changed_loc exceeded"
            );
        }
        base.files = edited.files;
        base.write(&slot.src(), |_| false)?;
        base.seal_dirs(&slot.src())?;
        Ok(FrozenSource {
            source_sha256: base.hash()?,
            changed_files,
            unified_diff,
            stats,
        })
    }
    pub fn discard(&self, slot: &Slot) -> Result<()> {
        for (path, dir) in [(&slot.host, "private/work-host"), (&slot.work, "work")] {
            ensure!(
                path.parent() == Some(self.run_dir.join(dir).as_path()),
                "foreign slot"
            );
            remove_tree(path)?;
        }
        Ok(())
    }
}

/// Let the owner delete a sealed tree. Links are not followed.
pub(super) fn unseal_tree(root: &Path) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let meta = path.symlink_metadata()?;
        #[cfg(windows)]
        if !meta.is_symlink() && meta.permissions().readonly() {
            permissions(&path, 0o644)?;
        }
        if meta.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                permissions(&path, meta.permissions().mode() | 0o700)?;
            }
            for entry in fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        }
    }
    Ok(())
}
pub(super) fn remove_tree(root: &Path) -> Result<()> {
    unseal_tree(root)?;
    Ok(fs::remove_dir_all(root)?)
}

pub(super) fn tree_hash(dir: &Path) -> Result<String> {
    TreeData::read(dir)?.hash()
}
