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

/// Where a file made at `path` would be, also through links to what is not there yet.
fn resolved(path: &Path) -> PathBuf {
    let mut abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    // as many links as Linux follows
    for _ in 0..40 {
        match resolve_to_link(&abs) {
            Ok(done) => return done,
            Err(target) => abs = target,
        }
    }
    abs
}

/// The deepest folder of `abs` there is, canonical, with the rest after it; `Err` has the path to
/// go on with when a part of the rest is a link.
fn resolve_to_link(abs: &Path) -> Result<PathBuf, PathBuf> {
    let found = (abs.ancestors()).find_map(|a| Some((a, a.canonicalize().ok()?)));
    let Some((ancestor, mut base)) = found else {
        return Ok(abs.to_owned());
    };
    let mut rest = abs.strip_prefix(ancestor).unwrap().components();
    while let Some(part) = rest.next() {
        match part {
            Component::ParentDir => {
                base.pop();
            }
            Component::Normal(name) => {
                let here = base.join(name);
                if let Ok(target) = fs::read_link(&here) {
                    return Err(base.join(target).join(rest.as_path()));
                }
                base = here;
            }
            _ => {}
        }
    }
    Ok(base)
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
    preflight_many(out, &[("--report", report)], in_place, inputs, overwrite)
}

/// [`preflight`] of the data output and any others, each with its option.
pub(super) fn preflight_many(
    out: Option<&Path>,
    others: &[(&str, Option<&Path>)],
    in_place: Option<&Path>,
    inputs: &[PathBuf],
    overwrite: bool,
) -> Result<()> {
    let mut seen: Vec<(&str, &Path)> = out.map(|out| ("--out", out)).into_iter().collect();
    for &(option, dest) in others {
        let Some(dest) = dest else { continue };
        if let Some((other, _)) = seen.iter().find(|(_, d)| same_file(d, dest)) {
            bail!("{other}, {option}가 같음: {}", dest.display());
        }
        if let Some(src) = in_place {
            protect(dest, src)?;
        }
        seen.push((option, dest));
    }
    for (_, dest) in seen {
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
    outputs: &[Option<&Path>],
) -> Result<()> {
    let configured = config
        .cpp
        .as_ref()
        .and_then(|c| c.compile_commands.as_deref());
    let explicit = explicit.or(configured.map(Path::new));
    let cc = match explicit {
        // The explicit path as given was checked separately. History also looks under root.
        Some(path) => Some(root.join(path)),
        None => match atlas_cpp::compdb::find(root, None)? {
            Some(path) => Some(path),
            // the build makes them with CMake
            None => {
                let build = config.cpp.as_ref().and_then(|c| c.build_dir.as_deref());
                atlas_cpp::compdb::cmake_output(root, build.map(Path::new))?
            }
        },
    };
    if let Some(cc) = cc {
        for dest in outputs.iter().flatten() {
            protect(dest, &cc)?;
        }
    }
    if explicit.is_none()
        && let Some(dest) = (outputs.iter().flatten())
            .find(|dest| atlas_cpp::compdb::is_searched(root, dest, same_file))
    {
        bail!(
            "출력 {}은 컴파일 명령 입력을 자동으로 찾는 자리라 쓰지 않음",
            dest.display()
        );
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
    /// The empty file that becomes `dest`, for a writer that takes a path.
    pub fn reserve(&mut self, dest: &Path) -> Result<PathBuf> {
        self.create(dest).map(|(tmp, _)| tmp)
    }

    /// [`Self::reserve`], open for writing: never a file that was there before.
    pub fn create(&mut self, dest: &Path) -> Result<(PathBuf, File)> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let tmp = dest.with_file_name(format!(".atlas-tmp.{}.{seq}", std::process::id()));
            // an output may have this very name: it would be removed or replaced as the temporary
            if same_file(&tmp, dest) || self.0.iter().any(|f| same_file(&tmp, &f.dest)) {
                continue;
            }
            match OpenOptions::new().create_new(true).write(true).open(&tmp) {
                Ok(file) => {
                    self.0.push(StagedFile {
                        tmp: tmp.clone(),
                        dest: dest.to_owned(),
                    });
                    return Ok((tmp, file));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).with_context(|| format!("{} 쓰기 실패", dest.display())),
            }
        }
    }

    pub fn write(
        &mut self,
        dest: &Path,
        write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
    ) -> Result<()> {
        let (_, file) = self.create(dest)?;
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        write(&mut w)
            .and_then(|()| w.flush())
            .with_context(|| format!("{} 쓰기 실패", dest.display()))
    }

    pub fn bytes(&mut self, dest: &Path, bytes: &[u8]) -> Result<()> {
        self.write(dest, |w| w.write_all(bytes))
    }

    pub fn commit(self) -> Result<()> {
        self.commit_with(|tmp, dest| fs::rename(tmp, dest))
    }

    /// [`Self::commit`] with `publish` to move each temporary file to its destination.
    pub fn commit_with(mut self, publish: impl Fn(&Path, &Path) -> io::Result<()>) -> Result<()> {
        // In the order staged: the report after its data. Drop cleans only unpublished files.
        while let Some(f) = self.0.first() {
            publish(&f.tmp, &f.dest).with_context(|| format!("{} 게시 실패", f.dest.display()))?;
            self.0.remove(0);
        }
        Ok(())
    }
}
