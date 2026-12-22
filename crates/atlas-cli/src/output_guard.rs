//! Resolve inputs before indexing. Publish each finished output with one sibling rename.
use anyhow::{Context, Result, bail};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    if let (Ok(x), Ok(y)) = (a.metadata(), b.metadata()) {
        use std::os::unix::fs::MetadataExt;
        return (x.dev(), x.ino()) == (y.dev(), y.ino());
    }
    let (x, y) = (resolved(a), resolved(b));
    if cfg!(windows) {
        x.to_string_lossy().to_lowercase() == y.to_string_lossy().to_lowercase()
    } else {
        x == y
    }
}

fn resolved(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    for ancestor in abs.ancestors() {
        if let Ok(mut base) = ancestor.canonicalize() {
            for part in abs.strip_prefix(ancestor).unwrap().components() {
                match part {
                    Component::ParentDir => {
                        base.pop();
                    }
                    Component::Normal(name) => base.push(name),
                    _ => {}
                }
            }
            return base;
        }
    }
    abs
}

fn protect(dest: &Path, input: &Path) -> Result<()> {
    if same_file(dest, input) {
        bail!("출력 {}이 입력 {}과 같음", dest.display(), input.display());
    }
    Ok(())
}

/// Only the data output can replace the explicitly supplied append/chart input.
pub(super) fn preflight(
    out: Option<&Path>,
    report: Option<&Path>,
    in_place: Option<&Path>,
    inputs: &[PathBuf],
    overwrite: bool,
) -> Result<()> {
    if let (Some(out), Some(report)) = (out, report)
        && same_file(out, report)
    {
        bail!("--out과 --report가 같음: {}", out.display());
    }
    if let (Some(report), Some(src)) = (report, in_place) {
        protect(report, src)?;
    }
    for dest in out.into_iter().chain(report) {
        for input in inputs {
            protect(dest, input)?;
        }
        if !overwrite
            && dest.symlink_metadata().is_ok()
            && !in_place.is_some_and(|src| same_file(dest, src))
        {
            bail!(
                "{} 파일이 이미 있음. 덮어쓰려면 --overwrite 사용",
                dest.display()
            );
        }
    }
    Ok(())
}

/// Apply the same CDB search as atlas-cpp, including relative paths and VS presets.
pub(super) fn check_cdb(
    root: &Path,
    explicit: Option<&Path>,
    config: &atlas_common::config::Config,
    out: Option<&Path>,
    report: Option<&Path>,
) -> Result<()> {
    let configured = config
        .cpp
        .as_ref()
        .and_then(|c| c.compile_commands.as_deref());
    let cc = match explicit.or(configured.map(Path::new)) {
        // The explicit path as given was checked separately. History also looks under root.
        Some(path) => Some(root.join(path)),
        None => atlas_cpp::compdb::find(root, None)?,
    };
    if let Some(cc) = cc {
        for dest in out.into_iter().chain(report) {
            protect(dest, &cc)?;
        }
    }
    Ok(())
}

struct StagedFile {
    tmp: PathBuf,
    dest: PathBuf,
}

#[derive(Default)]
pub(super) struct StagedSet(Vec<StagedFile>);

impl Drop for StagedSet {
    fn drop(&mut self) {
        for f in &self.0 {
            let _ = fs::remove_file(&f.tmp);
        }
    }
}

impl StagedSet {
    pub fn write(
        &mut self,
        dest: &Path,
        write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
    ) -> Result<()> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let file = loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let tmp = dest.with_file_name(format!(".atlas-tmp.{}.{seq}", std::process::id()));
            match OpenOptions::new().create_new(true).write(true).open(&tmp) {
                Ok(file) => {
                    self.0.push(StagedFile {
                        tmp,
                        dest: dest.to_owned(),
                    });
                    break file;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).with_context(|| format!("{} 쓰기 실패", dest.display())),
            }
        };
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        write(&mut w)
            .and_then(|()| w.flush())
            .with_context(|| format!("{} 쓰기 실패", dest.display()))
    }

    pub fn bytes(&mut self, dest: &Path, bytes: &[u8]) -> Result<()> {
        self.write(dest, |w| w.write_all(bytes))
    }

    pub fn commit(mut self) -> Result<()> {
        // Publish data first, then its report. Drop cleans only unpublished files.
        while let Some(f) = self.0.first() {
            fs::rename(&f.tmp, &f.dest)
                .with_context(|| format!("{} 게시 실패", f.dest.display()))?;
            self.0.remove(0);
        }
        Ok(())
    }
}
