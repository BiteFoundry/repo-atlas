//! Candidate source trees, sealing, hashing, and freeze operations.

use super::{Current, FrozenSource, FsWorkspace, Slot, load, retry::CarryOverMap, stage_run};
use crate::{
    baseline::{self, Manifest},
    config::{NewFilesPolicy, Sandbox},
    patch::{self, Tree},
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use stage_run::Shape;
use std::{collections::BTreeMap, fs, io::Read, path::Path};

/// A file is read, compared and hashed this much at a time.
const CHUNK: usize = 64 * 1024;

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn sha(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}
/// The next chunk of the file into `buf`: empty at its end.
fn chunk(file: &mut fs::File, buf: &mut Vec<u8>) -> std::io::Result<usize> {
    buf.clear();
    file.take(CHUNK as u64).read_to_end(buf)
}
/// The SHA-256 of a file, which is never all in memory.
fn sha_file(path: &Path, buf: &mut Vec<u8>) -> Result<[u8; 32]> {
    let name = || path.display().to_string();
    let mut file = fs::File::open(path).with_context(name)?;
    let mut h = Sha256::new();
    while chunk(&mut file, buf).with_context(name)? != 0 {
        h.update(&*buf);
    }
    Ok(h.finalize().into())
}
pub(super) fn digest(path: &Path) -> Result<String> {
    Ok(hex(&sha_file(path, &mut Vec::with_capacity(CHUNK))?))
}

/// The kind and the executable bits of each path under a folder.
pub(super) struct TreeShape {
    pub(super) entries: Shape,
}
/// Reads no byte of any file.
pub(super) fn scan_shape(root: &Path) -> Result<TreeShape> {
    let mut entries = Shape::new();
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
                "file".into()
            };
            entries.insert(name, (kind, bits));
        }
    }
    Ok(TreeShape { entries })
}

#[derive(Default)]
pub(super) struct TreeData {
    pub(super) shape: Shape,
    pub(super) files: Tree,
}
impl TreeData {
    pub(super) fn read(root: &Path) -> Result<Self> {
        let shape = scan_shape(root)?.entries;
        let mut files = Tree::new();
        for name in regular_files(&shape) {
            files.insert(name.clone(), fs::read(root.join(name))?);
        }
        Ok(Self { shape, files })
    }
    #[cfg(test)]
    pub(super) fn seal_dirs(&self, root: &Path) -> Result<()> {
        seal_dirs(root, &self.shape)
    }
    #[cfg(test)]
    pub(super) fn hash(&self) -> Result<String> {
        let mut h = Sha256::new();
        h.update(serde_json::to_vec(&self.shape)?);
        for bytes in self.files.values() {
            h.update(Sha256::digest(bytes));
        }
        Ok(hex(&h.finalize()))
    }
    pub(super) fn write(&self, root: &Path, editable: impl Fn(&str) -> bool) -> Result<()> {
        build_tree(root, &self.shape, |name, p, exec| {
            fs::write(p, &self.files[name])?;
            permissions(p, if editable(name) { 0o644 } else { 0o444 } | exec)
        })
    }
}
pub(super) fn regular_files(shape: &Shape) -> impl Iterator<Item = &String> {
    let files = shape.iter().filter(|(_, (kind, _))| kind == "file");
    files.map(|(name, _)| name)
}
fn seal(root: &Path, shape: &Shape) -> Result<()> {
    for file in regular_files(shape) {
        let path = root.join(file);
        let mut perm = path.metadata()?.permissions();
        perm.set_readonly(true);
        fs::set_permissions(path, perm)?;
    }
    seal_dirs(root, shape)
}
#[cfg_attr(not(unix), allow(unused_variables))]
pub(super) fn seal_dirs(root: &Path, shape: &Shape) -> Result<()> {
    #[cfg(unix)]
    for (name, (kind, _)) in shape.iter().rev() {
        if kind == "dir" {
            permissions(&root.join(name), 0o555)?;
        }
    }
    permissions(root, 0o555)
}
/// Makes the files read-only too, having read none of them. Their executable bits stay.
pub(super) fn seal_tree(root: &Path) -> Result<()> {
    seal(root, &scan_shape(root)?.entries)
}
/// Seals what the generator left, without its executable bits, and names its files. A symlink is
/// refused.
pub(super) fn seal_generated_tree(root: &Path) -> Result<Vec<String>> {
    let shape = scan_shape(root)?.entries;
    ensure!(
        shape.values().all(|(k, _)| !k.starts_with("link:")),
        "generated symlink"
    );
    let files: Vec<String> = regular_files(&shape).cloned().collect();
    for file in &files {
        permissions(&root.join(file), 0o444)?;
    }
    seal_dirs(root, &shape)?;
    Ok(files)
}

/// Makes `root` in this shape. `file` makes each regular file, in the order of the names.
fn build_tree(
    root: &Path,
    shape: &Shape,
    mut file: impl FnMut(&str, &Path, u32) -> Result<()>,
) -> Result<()> {
    fs::create_dir(root)?;
    for (name, (kind, exec)) in shape {
        let p = root.join(name);
        if kind == "dir" {
            fs::create_dir(p)?;
        } else if let Some(target) = kind.strip_prefix("link:") {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, p)?;
            #[cfg(windows)]
            if shape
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
            file(name, &p, *exec)?;
        }
    }
    Ok(())
}
/// Copies a regular file in the kernel and gives the copy `mode`. With `link`, on Unix, a source
/// that has exactly `mode` already is hard-linked instead, so that no chmod reaches a shared inode.
#[cfg_attr(not(unix), allow(unused_variables))]
fn copy_file(from: &Path, to: &Path, mode: u32, link: bool) -> Result<()> {
    #[cfg(unix)]
    if link {
        use std::os::unix::fs::MetadataExt;
        if from.symlink_metadata()?.mode() & 0o777 == mode && fs::hard_link(from, to).is_ok() {
            return Ok(());
        }
    }
    fs::copy(from, to)?;
    permissions(to, mode)
}
/// A copy of the tree `src` whose `editable` files are writable. `allow_bwrap_hardlink` is for a
/// copy that only the bwrap sandbox shows, read-only: its sealed files may share their inodes.
pub(super) fn copy_tree_streaming(
    src: &Path,
    dst: &Path,
    editable: impl Fn(&str) -> bool,
    allow_bwrap_hardlink: bool,
) -> Result<()> {
    build_tree(dst, &scan_shape(src)?.entries, |name, to, exec| {
        let (mode, link) = if editable(name) {
            (0o644, false)
        } else {
            (0o444, allow_bwrap_hardlink)
        };
        copy_file(&src.join(name), to, mode | exec, link)
    })
}
/// The bytes of `base` are those of `edited`: then the SHA-256 of `base`. Both are read to their
/// ends, whatever their sizes and times say.
fn same_bytes(base: &Path, edited: &Path, bufs: &mut [Vec<u8>; 2]) -> Result<Option<[u8; 32]>> {
    if base.metadata()?.len() != edited.metadata()?.len() {
        return Ok(None);
    }
    let [a, b] = bufs;
    let (mut old, mut new) = (fs::File::open(base)?, fs::File::open(edited)?);
    let mut h = Sha256::new();
    loop {
        let n = chunk(&mut old, a)?;
        chunk(&mut new, b)?;
        if a != b {
            return Ok(None);
        }
        if n == 0 {
            return Ok(Some(h.finalize().into()));
        }
        h.update(&*a);
    }
}
/// The bytes of a changed file. A binary one is refused at its first chunk with a NUL, before the
/// rest of it is read.
fn read_text(path: &Path, name: &str, buf: &mut Vec<u8>) -> Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    while chunk(&mut file, buf)? != 0 {
        ensure!(!buf.contains(&0), "binary edit {name}");
        bytes.extend_from_slice(buf);
    }
    Ok(bytes)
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
        // Never a hard link: the agent may write to any of these files.
        let editable = |p: &str| allowed.contains_key(p);
        copy_tree_streaming(source, &slot.edit_src(), editable, false)?;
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
        let parent_src = self.snapshot(parent).join("src");
        let work_src = slot.edit_src();
        let base = scan_shape(&parent_src)?.entries;
        let mut edited = scan_shape(&work_src)?.entries;
        if self.config.workspace.new_files == NewFilesPolicy::Discard
            && stage_run::discard_new_files(&work_src, &base, &edited, discarded)?
        {
            edited = scan_shape(&work_src)?.entries;
        }
        let diff = stage_run::diff_shape(&base, &edited);
        ensure!(diff.is_empty(), stage_run::format_shape_rejection(&diff));
        let allowed = baseline::editable_baseline_files(&self.config, m)?;
        let mut bufs = [Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK)];
        // The hash of each file that is as in the parent, and both sides of each that is not.
        let mut unchanged = BTreeMap::new();
        let (mut changed_old, mut changed_new) = (Tree::new(), Tree::new());
        let mut changed_files = Vec::new();
        for name in regular_files(&base) {
            let (old, new) = (parent_src.join(name), work_src.join(name));
            if let Some(sha) = same_bytes(&old, &new, &mut bufs)? {
                unchanged.insert(name.as_str(), sha);
                continue;
            }
            let buf = &mut bufs[0];
            changed_new.insert(name.clone(), read_text(&new, name, buf)?);
            changed_old.insert(name.clone(), read_text(&old, name, buf)?);
            changed_files.push(
                allowed
                    .get(name.as_str())
                    .with_context(|| format!("read-only edit {name}"))?
                    .to_string(),
            );
        }
        ensure!(!changed_files.is_empty(), "no changes");
        let (unified_diff, stats) = patch::diff_trees(&changed_old, &changed_new)?;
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
        // Only bwrap shows the frozen source read-only, whoever runs: a sealed file of the parent
        // may then be the same inode. An edited file is written from the bytes that were checked.
        let link = self.config.execution.sandbox == Sandbox::Bwrap;
        let mut h = Sha256::new();
        h.update(serde_json::to_vec(&base)?);
        build_tree(&slot.src(), &base, |name, to, exec| {
            if let Some(bytes) = changed_new.get(name) {
                fs::write(to, bytes)?;
                permissions(to, 0o444 | exec)?;
                h.update(Sha256::digest(bytes));
            } else {
                copy_file(&parent_src.join(name), to, 0o444 | exec, link)?;
                h.update(unchanged[name]);
            }
            Ok(())
        })?;
        seal_dirs(&slot.src(), &base)?;
        Ok(FrozenSource {
            source_sha256: hex(&h.finalize()),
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
    /// Removes the candidate slots under `work`, sealed as they are, but those whose frozen source
    /// `keep` carries over. The baseline, the profiles and what a slot left under `private` stay.
    pub(super) fn sweep_slots(&self, keep: &CarryOverMap) {
        let kept = keep.kept_works();
        let slots = fs::read_dir(self.run_dir.join("work"));
        for path in slots.into_iter().flatten().flatten().map(|e| e.path()) {
            let candidate =
                (path.file_name()).is_some_and(|n| n.to_string_lossy().starts_with("slot-"));
            if candidate && !kept.contains(path.as_path()) {
                // What stays is tried again by the next sweep, and takes no part in a run.
                let _ = remove_tree(&path);
            }
        }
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

/// The hash of a tree as `tree_hash` makes it, and what each of its files is: its SHA-256 and
/// executable bits, or the kind of a symlink. Each file is read once.
pub(super) fn hash_shape_and_files(
    root: &Path,
    shape: &TreeShape,
) -> Result<(String, BTreeMap<String, String>)> {
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(&shape.entries)?);
    let mut buf = Vec::with_capacity(CHUNK);
    let mut files = BTreeMap::new();
    for (name, (kind, bits)) in &shape.entries {
        if kind == "file" {
            let sha = sha_file(&root.join(name), &mut buf)?;
            h.update(sha);
            files.insert(name.clone(), format!("{}:{bits:o}", hex(&sha)));
        } else if kind != "dir" {
            files.insert(name.clone(), kind.clone());
        }
    }
    Ok((hex(&h.finalize()), files))
}
pub(super) fn tree_hash(dir: &Path) -> Result<String> {
    Ok(hash_shape_and_files(dir, &scan_shape(dir)?)?.0)
}

/// Streaming diff between two sealed trees: reads unchanged files in chunks and loads only changed
/// files for diffing and export verification.
pub(super) struct ExportDiff {
    pub(super) patch: Vec<u8>,
    pub(super) stats: patch::PatchStats,
    pub(super) changed_new: Tree,
    pub(super) changes: Vec<(String, String, String)>,
}
pub(super) fn diff_dirs(base_dir: &Path, head_dir: &Path) -> Result<ExportDiff> {
    let base_shape = scan_shape(base_dir)?.entries;
    let head_shape = scan_shape(head_dir)?.entries;
    ensure!(base_shape == head_shape, "export patch mismatch");
    let mut bufs = [Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK)];
    let (mut changed_old, mut changed_new) = (Tree::new(), Tree::new());
    let mut changes = Vec::new();
    for name in regular_files(&base_shape) {
        let (old_path, new_path) = (base_dir.join(name), head_dir.join(name));
        if same_bytes(&old_path, &new_path, &mut bufs)?.is_some() {
            continue;
        }
        let old_bytes = fs::read(&old_path)?;
        let new_bytes = fs::read(&new_path)?;
        changes.push((name.clone(), sha(&old_bytes), sha(&new_bytes)));
        changed_old.insert(name.clone(), old_bytes);
        changed_new.insert(name.clone(), new_bytes);
    }
    let (patch, stats) = patch::diff_trees(&changed_old, &changed_new)?;
    Ok(ExportDiff {
        patch,
        stats,
        changed_new,
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        retry::{CarryOver, CarryOverKind},
        save,
    };
    use super::*;
    use crate::{
        config::{self, ConfigV2},
        fixture::temp,
    };

    const FILES: [&str; 3] = ["product/core/f.cpp", "product/other.cpp", "shared/data"];

    /// A run whose sealed s0 has these files, each `old\r\n`. Those under `product/core` are editable.
    fn setup(name: &str, files: &[&str]) -> Result<(FsWorkspace, Manifest, Current)> {
        let run_dir = config::normalized(&temp(name))?;
        let mut config = ConfigV2::default();
        config.workspace.source_subdir = "product".into();
        config.workspace.editable = vec!["core/".into()];
        let ws = FsWorkspace {
            cli_root: run_dir.join("original"),
            original_root: run_dir.join("original"),
            run_dir,
            config,
            memory_file: None,
            coverage: None,
        };
        let src = ws.s0().src();
        for dir in [ws.run_dir.join("work"), ws.private().join("work-host")] {
            fs::create_dir_all(dir)?;
        }
        let mut m = Manifest {
            snapshot_id: "S0".into(),
            ..Default::default()
        };
        for path in files {
            fs::create_dir_all(src.join(path).parent().unwrap())?;
            fs::write(src.join(path), b"old\r\n")?;
            m.files.push(baseline::ManifestEntry {
                workspace_rel: (*path).into(),
                analysis_rel: path.strip_prefix("product/").map(str::to_owned),
                ..Default::default()
            });
        }
        seal_tree(&src)?;
        save(&ws.private().join("baseline.json"), &m)?;
        let parent = Current {
            chain: vec!["s0".into()],
            snapshot_id: "S0".into(),
            parent_id: None,
            meta_sha256: String::new(),
        };
        Ok((ws, m, parent))
    }

    #[test]
    fn a_tree_is_hashed_in_chunks_as_it_was_whole() -> Result<()> {
        let dir = temp("tree-hash");
        fs::create_dir_all(dir.join("sub/empty"))?;
        let files = [
            ("a", vec![]),
            ("sub/chunk", vec![7; CHUNK]),
            ("sub/more", vec![0; 2 * CHUNK + 1]),
            ("z.sh", b"#!/bin/sh\n".to_vec()),
        ];
        for (name, bytes) in &files {
            fs::write(dir.join(name), bytes)?;
        }
        #[cfg(unix)]
        {
            permissions(&dir.join("z.sh"), 0o755)?;
            std::os::unix::fs::symlink("sub/chunk", dir.join("link"))?;
        }
        let whole = TreeData::read(&dir)?;
        let shape = scan_shape(&dir)?;
        assert_eq!(shape.entries, whole.shape);
        let (hash, each) = hash_shape_and_files(&dir, &shape)?;
        assert_eq!(hash, whole.hash()?);
        assert_eq!(tree_hash(&dir)?, hash);
        for (name, bytes) in &files {
            let bits = shape.entries[*name].1;
            assert_eq!(each[*name], format!("{}:{bits:o}", sha(bytes)));
            assert_eq!(digest(&dir.join(name))?, sha(bytes));
        }
        // The two folders have no entry.
        assert_eq!(each.len(), shape.entries.len() - 2);
        #[cfg(unix)]
        {
            assert_eq!(each["link"], "link:sub/chunk");
            assert!(each["z.sh"].ends_with(":111"));
        }
        remove_tree(&dir)
    }

    #[test]
    fn an_edit_that_keeps_the_size_and_the_time_is_found() -> Result<()> {
        let (ws, m, parent) = setup("freeze-same-time", &FILES)?;
        let s = ws.prepare_candidate(&parent, "slot-0", 1)?;
        let edit = |path: &str, text: &[u8]| -> Result<()> {
            let (file, old) = (s.edit_src().join(path), ws.s0().src().join(path));
            permissions(&file, 0o644)?;
            fs::write(&file, text)?;
            let then = old.metadata()?.modified()?;
            fs::File::options()
                .write(true)
                .open(&file)?
                .set_modified(then)?;
            let now = file.metadata()?;
            assert_eq!((now.len(), now.modified()?), (old.metadata()?.len(), then));
            Ok(())
        };
        let refused = || {
            let e = ws.collect_and_freeze(&parent, &s, &m).unwrap_err();
            e.to_string()
        };
        edit("product/other.cpp", b"new\r\n")?;
        assert_eq!(refused(), "read-only edit product/other.cpp");
        edit("product/other.cpp", b"old\r\n")?;
        assert_eq!(refused(), "no changes");
        edit("product/core/f.cpp", b"\0ld\r\n")?;
        assert_eq!(refused(), "binary edit product/core/f.cpp");
        edit("product/core/f.cpp", b"new\r\n")?;
        let frozen = ws.collect_and_freeze(&parent, &s, &m)?;
        assert_eq!(frozen.changed_files, ["core/f.cpp"]);
        assert_eq!(fs::read(s.src().join("product/core/f.cpp"))?, b"new\r\n");
        // The hash that was made while the tree was written is the hash of the tree.
        assert_eq!(frozen.source_sha256, TreeData::read(&s.src())?.hash()?);
        remove_tree(&ws.run_dir)
    }

    #[test]
    fn the_parent_stays_sealed_whatever_the_sandbox() -> Result<()> {
        for (name, sandbox) in [
            ("freeze-bwrap", Sandbox::Bwrap),
            ("freeze-custom", Sandbox::Custom),
        ] {
            let (mut ws, m, parent) = setup(name, &FILES)?;
            ws.config.execution.sandbox = sandbox;
            let s = ws.prepare_candidate(&parent, "slot-0", 1)?;
            let parent_src = ws.s0().src();
            let sealed = |file: &str| -> Result<()> {
                let path = parent_src.join(file);
                assert_eq!(fs::read(&path)?, b"old\r\n", "{name} {file}");
                assert!(path.metadata()?.permissions().readonly(), "{name} {file}");
                Ok(())
            };
            // The slot has its own copy: a chmod and a write there are refused and reach no parent.
            let locked = s.edit_src().join("product/other.cpp");
            permissions(&locked, 0o644)?;
            fs::write(&locked, "changed")?;
            let e = ws.collect_and_freeze(&parent, &s, &m).unwrap_err();
            assert_eq!(e.to_string(), "read-only edit product/other.cpp");
            sealed("product/other.cpp")?;
            fs::write(&locked, b"old\r\n")?;
            fs::write(s.edit_src().join("product/core/f.cpp"), "new")?;
            ws.collect_and_freeze(&parent, &s, &m)?;

            let frozen = s.src().join("product/other.cpp");
            // Only bwrap, on Unix, lets the frozen source share the sealed files it did not change.
            #[cfg(unix)]
            let linked = {
                use std::os::unix::fs::MetadataExt;
                let ino = |p: &Path| p.metadata().unwrap().ino();
                let [edited, kept] = ["product/core/f.cpp", "product/other.cpp"];
                assert_ne!(ino(&locked), ino(&parent_src.join(kept)));
                assert_ne!(ino(&s.src().join(edited)), ino(&parent_src.join(edited)));
                ino(&frozen) == ino(&parent_src.join(kept))
            };
            #[cfg(not(unix))]
            let linked = false;
            assert_eq!(linked, cfg!(unix) && sandbox == Sandbox::Bwrap, "{name}");
            if !linked {
                permissions(&frozen, 0o644)?;
                fs::write(&frozen, "tampered")?;
            }
            ws.discard(&s)?;
            assert!(!s.work.exists());
            for file in FILES {
                sealed(file)?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let meta = parent_src.join("product/other.cpp").metadata()?;
                assert_eq!((meta.mode() & 0o777, meta.nlink()), (0o444, 1), "{name}");
            }
            remove_tree(&ws.run_dir)?;
        }
        Ok(())
    }

    #[test]
    fn a_tree_of_two_thousand_files_is_copied_and_frozen() -> Result<()> {
        let names: Vec<String> = (0..2000)
            .map(|i| format!("product/core/d{:02}/f{i:04}.cpp", i % 20))
            .collect();
        let files: Vec<&str> = names.iter().map(String::as_str).collect();
        let (ws, m, parent) = setup("freeze-2000", &files)?;
        let s = ws.prepare_candidate_from(&ws.s0().src(), "slot-0", 1)?;
        fs::write(s.edit_src().join(files[1234]), "new\n")?;
        let frozen = ws.collect_and_freeze(&parent, &s, &m)?;
        assert_eq!(frozen.changed_files, ["core/d14/f1234.cpp"]);
        assert_eq!(frozen.stats.files, 1);
        assert_eq!(frozen.source_sha256, tree_hash(&s.src())?);
        assert_ne!(frozen.source_sha256, tree_hash(&ws.s0().src())?);
        let shape = scan_shape(&s.src())?.entries;
        assert_eq!(regular_files(&shape).count(), 2000);
        for (file, text) in [(files[1234], &b"new\n"[..]), (files[1235], b"old\r\n")] {
            let file = s.src().join(file);
            assert_eq!(fs::read(&file)?, text);
            assert!(file.metadata()?.permissions().readonly());
        }
        ws.discard(&s)?;
        remove_tree(&ws.run_dir)
    }

    #[test]
    fn a_sweep_removes_the_candidate_slots_that_carry_nothing_over() -> Result<()> {
        let (ws, m, parent) = setup("sweep-slots", &FILES)?;
        let frozen = |id: &str| -> Result<Slot> {
            let s = ws.prepare_candidate(&parent, id, 1)?;
            fs::write(s.edit_src().join("product/core/f.cpp"), "new")?;
            ws.collect_and_freeze(&parent, &s, &m)?;
            assert!(s.src().metadata()?.permissions().readonly());
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(s.src().metadata()?.mode() & 0o777, 0o555);
            }
            Ok(s)
        };
        let (dead, carried) = (frozen("slot-0-1")?, frozen("slot-1-1")?);
        let profile = ws.run_dir.join("work/profile-1");
        fs::create_dir(&profile)?;
        let mut keep = CarryOverMap::default();
        keep.insert(CarryOver {
            parent_id: "S0".into(),
            round: 1,
            candidate_id: "c".into(),
            arm_index: 1,
            attempt: 1,
            frozen_src: carried.src(),
            diff_stat: String::new(),
            kind: CarryOverKind::Bench(vec![]),
        });
        ws.sweep_slots(&keep);
        assert!(!dead.work.exists());
        let s0 = ws.s0().src().join(FILES[0]);
        let stays = [&carried.host, &dead.host, &profile, &s0];
        for path in stays.into_iter().chain([&carried.src().join(FILES[0])]) {
            assert!(path.exists(), "{}", path.display());
        }
        // The next attempt has taken it: nothing carries the slot over any more.
        ws.sweep_slots(&CarryOverMap::default());
        assert!(!carried.work.exists());
        for path in stays {
            assert!(path.exists(), "{}", path.display());
        }
        remove_tree(&ws.run_dir)
    }

    #[test]
    fn generated_files_are_sealed_unread_and_a_sealed_copy_may_share_them() -> Result<()> {
        let dir = temp("seal-generated");
        let generated = dir.join("gen");
        fs::create_dir_all(generated.join("sub"))?;
        for name in ["a.h", "sub/b.h"] {
            fs::write(generated.join(name), "int g;")?;
        }
        #[cfg(unix)]
        {
            permissions(&generated.join("a.h"), 0o755)?;
            std::os::unix::fs::symlink("a.h", generated.join("link"))?;
            let e = seal_generated_tree(&generated).unwrap_err();
            assert_eq!(e.to_string(), "generated symlink");
            fs::remove_file(generated.join("link"))?;
        }
        assert_eq!(seal_generated_tree(&generated)?, ["a.h", "sub/b.h"]);
        let shape = scan_shape(&generated)?.entries;
        assert!(shape.values().all(|(_, bits)| *bits == 0));
        for name in ["a.h", "sub/b.h"] {
            assert!(generated.join(name).metadata()?.permissions().readonly());
        }

        let copy = dir.join("copy");
        copy_tree_streaming(&generated, &copy, |name| name == "a.h", true)?;
        assert!(!copy.join("a.h").metadata()?.permissions().readonly());
        assert!(copy.join("sub/b.h").metadata()?.permissions().readonly());
        fs::write(copy.join("a.h"), "int edited;")?;
        assert_eq!(fs::read(generated.join("a.h"))?, b"int g;");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let ino = |p: std::path::PathBuf| p.metadata().unwrap().ino();
            assert_eq!(ino(copy.join("sub/b.h")), ino(generated.join("sub/b.h")));
            assert_ne!(ino(copy.join("a.h")), ino(generated.join("a.h")));
            // A source that is not sealed is copied, and stays as it is.
            permissions(&generated.join("sub/b.h"), 0o644)?;
            let copy = dir.join("copy-2");
            copy_tree_streaming(&generated, &copy, |_| false, true)?;
            assert_ne!(ino(copy.join("sub/b.h")), ino(generated.join("sub/b.h")));
            assert_eq!(ino(copy.join("a.h")), ino(generated.join("a.h")));
            let mode = |p: std::path::PathBuf| p.metadata().unwrap().mode() & 0o777;
            assert_eq!(mode(generated.join("sub/b.h")), 0o644);
            assert_eq!(mode(copy.join("sub/b.h")), 0o444);
        }
        remove_tree(&dir)
    }
}
