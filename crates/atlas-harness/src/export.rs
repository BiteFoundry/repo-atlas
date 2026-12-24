//! Immutable export bundles. Unix current and the Windows marker select the committed bundle.
use crate::baseline::Manifest;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportMarker {
    pub run_id: String,
    pub committed_bundle: Option<u64>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    pub baseline: Manifest,
    pub accepted_patch: Vec<u8>,
    pub changes: serde_json::Value,
    pub report_md: String,
    pub report_json: serde_json::Value,
}

const FILES: [&str; 5] = [
    "baseline.json",
    "accepted.patch",
    "changes.json",
    "report.md",
    "report.json",
];
pub(crate) const MARK: &str = ".atlas-harness-export.json";

fn synced(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = File::create_new(path)?;
    f.write_all(data)?;
    Ok(f.sync_all()?)
}
fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(crate) fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing parent")?;
    let tmp = dir.join(format!(
        ".tmp-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos(),
        path.file_name().unwrap().to_string_lossy()
    ));
    synced(&tmp, data)?;
    fs::rename(tmp, path)?;
    sync_dir(dir)
}

pub(crate) struct StagedTemp {
    tmp: Option<PathBuf>,
}

impl Drop for StagedTemp {
    fn drop(&mut self) {
        if let Some(tmp) = self.tmp.take() {
            let _ = fs::remove_file(tmp);
        }
    }
}

impl StagedTemp {
    fn create(dst: &Path) -> Result<(PathBuf, File)> {
        let dir = dst.parent().context("missing parent")?;
        let name = dst
            .file_name()
            .context("missing file name")?
            .to_string_lossy();
        let mut seq = 0u64;
        loop {
            let tmp = dir.join(format!(
                ".tmp-{}-{}-{seq}-{name}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos(),
            ));
            match File::create_new(&tmp) {
                Ok(file) => return Ok((tmp, file)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => seq += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub(crate) fn from_copy(src: &Path, dst: &Path) -> Result<Self> {
        let (tmp, mut writer) = Self::create(dst)?;
        let staged = Self { tmp: Some(tmp) };
        let mut reader = File::open(src)?;
        io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        Ok(staged)
    }

    pub(crate) fn from_writer(
        dst: &Path,
        write: impl FnOnce(&mut io::BufWriter<File>) -> io::Result<()>,
    ) -> Result<Self> {
        let (tmp, file) = Self::create(dst)?;
        let staged = Self { tmp: Some(tmp) };
        let mut w = io::BufWriter::with_capacity(256 * 1024, file);
        write(&mut w)?;
        w.flush()?;
        w.into_inner()?.sync_all()?;
        Ok(staged)
    }

    pub(crate) fn path(&self) -> &Path {
        self.tmp.as_deref().expect("staged temp exists")
    }

    pub(crate) fn commit(mut self, dst: &Path) -> Result<()> {
        let dir = dst.parent().context("missing parent")?;
        let tmp = self.tmp.as_deref().context("already committed")?;
        fs::rename(tmp, dst)?;
        self.tmp = None;
        sync_dir(dir)
    }
}

fn inspect(dir: &Path, run: &str) -> Result<Option<ExportMarker>> {
    let mut occupied = false;
    let mut marker = None;
    for name in FILES.into_iter().chain([MARK, "current", ".bundles"]) {
        let path = dir.join(name);
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
            Ok(m) => {
                occupied = true;
                ensure!(
                    match name {
                        ".bundles" => m.is_dir(),
                        "current" => cfg!(unix) && m.is_symlink(),
                        _ => m.is_file(),
                    },
                    "unexpected export path {}",
                    path.display()
                );
                if name == MARK {
                    marker = Some(serde_json::from_slice::<ExportMarker>(&fs::read(path)?)?);
                }
            }
        }
    }
    ensure!(
        !occupied || marker.as_ref().is_some_and(|m| m.run_id == run),
        "export paths are not owned by run {run}"
    );
    Ok(marker)
}

fn bundle_path(seq: u64) -> PathBuf {
    Path::new(".bundles").join(seq.to_string())
}
fn mirror(dir: &Path, marker: &ExportMarker, seq: u64) -> Result<()> {
    let src = dir.join(bundle_path(seq));
    ensure!(src.symlink_metadata()?.is_dir(), "invalid export bundle");
    atomic(&dir.join(MARK), &serde_json::to_vec(marker)?)?;
    for name in FILES {
        let file = src.join(name);
        ensure!(
            file.symlink_metadata()?.is_file(),
            "invalid bundle file {name}"
        );
        atomic(&dir.join(name), &fs::read(file)?)?;
    }
    Ok(())
}

/// The bundle that `current` points to. None without that link, which only Unix has.
fn current_bundle(dir: &Path) -> Result<Option<u64>> {
    if cfg!(not(unix)) {
        return Ok(None);
    }
    let link = match fs::read_link(dir.join("current")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        link => link?,
    };
    let seq = link
        .file_name()
        .and_then(|n| n.to_str()?.parse().ok())
        .context("invalid export pointer")?;
    ensure!(link == bundle_path(seq), "invalid export pointer");
    Ok(Some(seq))
}

/// The report of the committed bundle, None before the first one. Nothing is written: the files
/// next to the marker may still be those of the bundle before it.
pub(crate) fn committed_report(dir: &Path) -> Result<Option<serde_json::Value>> {
    let marker = match fs::read(dir.join(MARK)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        data => serde_json::from_slice::<ExportMarker>(&data?).context("invalid export marker")?,
    };
    let Some(seq) = current_bundle(dir)?.or(marker.committed_bundle) else {
        return Ok(None);
    };
    let file = dir.join(bundle_path(seq)).join("report.json");
    ensure!(
        file.symlink_metadata().is_ok_and(|m| m.is_file()),
        "invalid export bundle {seq}"
    );
    let report: serde_json::Value = serde_json::from_slice(&fs::read(file)?)?;
    ensure!(
        report["runId"] == marker.run_id.as_str(),
        "export bundle {seq} is not of run {}",
        marker.run_id
    );
    Ok(Some(report))
}

pub fn recover(dir: &Path, run: &str) -> Result<()> {
    let Some(mut marker) = inspect(dir, run)? else {
        return Ok(());
    };
    match current_bundle(dir)? {
        None => ensure!(
            cfg!(not(unix)) || marker.committed_bundle.is_none(),
            "missing export pointer"
        ),
        seq => marker.committed_bundle = seq,
    }
    if let Some(seq) = marker.committed_bundle {
        mirror(dir, &marker, seq)?;
    }
    Ok(())
}

pub fn publish(dir: &Path, run: &str, b: &Bundle) -> Result<()> {
    let mut marker = match inspect(dir, run)? {
        Some(m) => m,
        None => {
            fs::create_dir_all(dir)?;
            let m = ExportMarker {
                run_id: run.into(),
                committed_bundle: None,
            };
            atomic(&dir.join(MARK), &serde_json::to_vec(&m)?)?;
            m
        }
    };
    let bundles = dir.join(".bundles");
    fs::create_dir_all(&bundles)?;
    let mut seq = marker.committed_bundle.unwrap_or(0) + 1;
    loop {
        match fs::create_dir(dir.join(bundle_path(seq))) {
            Ok(()) => break,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => seq += 1,
            Err(e) => return Err(e.into()),
        }
    }
    let dest = dir.join(bundle_path(seq));
    for (name, data) in FILES.into_iter().zip([
        serde_json::to_vec_pretty(&b.baseline)?.as_slice(),
        &b.accepted_patch,
        &serde_json::to_vec_pretty(&b.changes)?,
        b.report_md.as_bytes(),
        &serde_json::to_vec_pretty(&b.report_json)?,
    ]) {
        synced(&dest.join(name), data)?;
    }
    sync_dir(&dest)?;
    sync_dir(&bundles)?;
    #[cfg(unix)]
    {
        let tmp = dir.join(format!(".current.tmp.{}", std::process::id()));
        std::os::unix::fs::symlink(bundle_path(seq), &tmp)?;
        fs::rename(tmp, dir.join("current"))?;
        sync_dir(dir)?;
    }
    marker.committed_bundle = Some(seq);
    mirror(dir, &marker, seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::temp;

    fn bundle() -> Bundle {
        Bundle {
            baseline: Manifest::default(),
            accepted_patch: vec![255, 10],
            changes: serde_json::json!([]),
            report_md: "report".into(),
            report_json: serde_json::json!({"runId":"one"}),
        }
    }

    #[test]
    fn refuses_every_unowned_path_before_writing() -> Result<()> {
        for name in FILES.into_iter().chain([MARK, "current", ".bundles"]) {
            let dir = temp(&format!("export-{name}"));
            let user = dir.join(name);
            if name == ".bundles" {
                fs::create_dir(&user)?;
            } else {
                fs::write(&user, "mine")?;
            }
            assert!(publish(&dir, "one", &bundle()).is_err());
            assert_eq!(fs::read_dir(&dir)?.count(), 1);
            if user.is_file() {
                assert_eq!(fs::read(&user)?, b"mine");
            }
            fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    #[test]
    fn recovery_uses_committed_bundle_and_preserves_user_data() -> Result<()> {
        let dir = temp("export-recover");
        let user = dir.join("notes");
        fs::write(&user, "mine")?;
        publish(&dir, "one", &bundle())?;
        let marker = fs::read(dir.join(MARK))?;
        assert!(publish(&dir, "two", &bundle()).is_err());
        assert_eq!(fs::read(dir.join(MARK))?, marker);
        let mut next = bundle();
        next.accepted_patch = b"next".to_vec();
        publish(&dir, "one", &next)?;
        #[cfg(unix)]
        fs::write(dir.join(MARK), marker)?;
        fs::remove_file(dir.join("accepted.patch"))?;
        recover(&dir, "one")?;
        assert_eq!(fs::read(dir.join("accepted.patch"))?, b"next");
        assert_eq!(fs::read(user)?, b"mine");
        assert_eq!(fs::read(dir.join(".bundles/1/accepted.patch"))?, [255, 10]);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
