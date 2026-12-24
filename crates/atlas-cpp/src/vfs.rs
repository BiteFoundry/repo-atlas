//! Path prefix mapping (`--path-map`), external include-root labels (`--include-root`),
//! and Clang `-ivfsoverlay` support (`--overlay`) — owned by Track S2.
use anyhow::{Context, bail};
use serde_json::json;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use atlas_common::cdb_path::PathMap;

/// Parses `"dir"` or `"label=dir"` into `(Option<label>, PathBuf)` normalized under `symlinks_keep`.
pub fn parse_include_roots(
    specs: &[String],
    symlinks_keep: bool,
) -> anyhow::Result<Vec<(Option<String>, PathBuf)>> {
    let mut out = Vec::with_capacity(specs.len());
    for raw in specs {
        let (label, dir_str) = match raw.split_once('=') {
            Some((l, d)) if !l.contains(['/', '\\', ':']) && !l.is_empty() => {
                (Some(l.to_string()), d)
            }
            _ => (None, raw.as_str()),
        };
        let p = crate::paths::normalize_path(Path::new(dir_str), symlinks_keep);
        out.push((label, p));
    }
    Ok(out)
}

/// Stable virtual prefix for an external include root (never exposes host absolute paths).
pub fn include_root_prefix(label: Option<&str>, dir: &Path) -> String {
    match label {
        Some(l) if !l.is_empty() => format!("@{l}"),
        _ => {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "ext".into());
            format!("@{name}")
        }
    }
}

/// Active Clang `-ivfsoverlay` YAML file with RAII cleanup on drop (populated by Track S2).
pub struct OverlayVfs {
    yaml_path: Option<PathBuf>,
}

impl OverlayVfs {
    /// The VFS file that shows every file of `overlay` at the same relative path under `root`
    /// (written as JSON, which is YAML). None for no overlay or one without files.
    pub fn prepare(root: &Path, overlay: Option<&Path>) -> anyhow::Result<Self> {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let Some(overlay) = overlay else {
            return Ok(Self { yaml_path: None });
        };
        if !overlay.is_dir() {
            bail!("--overlay 폴더가 없음: {}", overlay.display());
        }
        let mut dirs = BTreeMap::new();
        collect(overlay, clang_path(root).trim_end_matches('/'), &mut dirs)?;
        if dirs.is_empty() {
            return Ok(Self { yaml_path: None });
        }
        let roots: Vec<_> = dirs
            .into_iter()
            .map(
                |(name, contents)| json!({"name": name, "type": "directory", "contents": contents}),
            )
            .collect();
        let yaml = json!({
            "version": 0,
            "case-sensitive": cfg!(not(windows)),
            "use-external-names": false,
            "roots": roots,
        });
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("repo-atlas-overlay-{}-{n}.yaml", std::process::id());
        let path = crate::paths::simplify(std::env::temp_dir().join(name));
        std::fs::write(&path, yaml.to_string())
            .with_context(|| format!("{} 쓰기 실패", path.display()))?;
        Ok(Self {
            yaml_path: Some(path),
        })
    }

    pub fn yaml_path(&self) -> Option<&Path> {
        self.yaml_path.as_deref()
    }
}

/// A path as the VFS file names it: `/` between parts and no `\\?\` prefix, which Clang's
/// overlay silently fails to match.
fn clang_path(p: &Path) -> String {
    crate::paths::normalize(&p.to_string_lossy())
}

/// The files of `dir` and the folders in it, by name: each folder's files under its place in
/// the repository (`virt`).
fn collect(
    dir: &Path,
    virt: &str,
    out: &mut BTreeMap<String, Vec<serde_json::Value>>,
) -> anyhow::Result<()> {
    let read = || -> std::io::Result<Vec<_>> { std::fs::read_dir(dir)?.collect() };
    let mut entries = read().with_context(|| format!("{} 읽기 실패", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let (name, path) = (e.file_name().to_string_lossy().into_owned(), e.path());
        if path.is_dir() {
            collect(&path, &format!("{virt}/{name}"), out)?;
        } else if path.is_file() {
            out.entry(virt.to_string()).or_default().push(
                json!({"name": name, "type": "file", "external-contents": clang_path(&path)}),
            );
        }
    }
    Ok(())
}

impl Drop for OverlayVfs {
    fn drop(&mut self) {
        if let Some(p) = &self.yaml_path {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Ephemeral `-ivfsoverlay` YAML file that hides specific process-CWD files shadowing relative
/// forced includes (`-include`/`-imacros`) when relative include env vars prevent passing
/// `-working-directory`, while exposing `env_cwd` through a virtual alias directory so legitimate
/// search-dir / `CPATH=.` references preserve Clang's native search precedence (A14, A31).
pub(crate) struct CwdGuardVfs {
    yaml_path: PathBuf,
    alias_dir: PathBuf,
    alias_resource_dir: PathBuf,
}

impl CwdGuardVfs {
    pub(crate) fn create(shadowed: &[PathBuf], env_cwd: &Path) -> std::io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self::create_in(&std::env::temp_dir(), &NEXT, shadowed, env_cwd)
    }

    fn create_in(
        tmp_dir: &Path,
        next: &std::sync::atomic::AtomicU64,
        shadowed: &[PathBuf],
        env_cwd: &Path,
    ) -> std::io::Result<Self> {
        use std::io::Write;
        let pid = std::process::id();
        let (yaml_path, mut file, n) = loop {
            let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let cand = crate::paths::simplify(
                tmp_dir.join(format!("repo-atlas-cwd-guard-{pid}-{n}.yaml")),
            );
            let absent_cand =
                crate::paths::simplify(tmp_dir.join(format!("repo-atlas-absent-{pid}-{n}")));
            let alias_cand =
                crate::paths::simplify(tmp_dir.join(format!("repo-atlas-cwd-alias-{pid}-{n}")));
            let alias_res_cand =
                crate::paths::simplify(tmp_dir.join(format!("repo-atlas-cwd-res-{pid}-{n}")));
            if absent_cand.exists() || alias_cand.exists() || alias_res_cand.exists() {
                continue;
            }
            match std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(&cand)
            {
                Ok(f) => break (cand, f, n),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let absent = crate::paths::simplify(tmp_dir.join(format!("repo-atlas-absent-{pid}-{n}")));
        let alias_dir =
            crate::paths::simplify(tmp_dir.join(format!("repo-atlas-cwd-alias-{pid}-{n}")));
        let alias_resource_dir =
            crate::paths::simplify(tmp_dir.join(format!("repo-atlas-cwd-res-{pid}-{n}")));
        let mut dirs: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
        for (i, path) in shadowed.iter().enumerate() {
            let Some(parent) = path.parent() else {
                continue;
            };
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let dir_key = clang_path(parent);
            let dir_key = if dir_key.len() > 1 {
                dir_key.trim_end_matches('/').to_owned()
            } else {
                dir_key
            };
            let ext = clang_path(&absent.join(format!("h{i}")));
            dirs.entry(dir_key).or_default().push(json!({
                "name": name,
                "type": "file",
                "external-contents": ext,
            }));
        }
        let mut roots: Vec<_> = dirs
            .into_iter()
            .map(|(name, contents)| {
                json!({
                    "name": name,
                    "type": "directory",
                    "contents": contents,
                })
            })
            .collect();
        roots.push(json!({
            "name": clang_path(&alias_dir),
            "type": "directory-remap",
            "external-contents": clang_path(env_cwd),
        }));
        roots.push(json!({
            "name": clang_path(&alias_resource_dir.join("include")),
            "type": "directory-remap",
            "external-contents": clang_path(env_cwd),
        }));
        let yaml = json!({
            "version": 0,
            "case-sensitive": cfg!(not(windows)),
            "use-external-names": true,
            "fallthrough": true,
            "roots": roots,
        });
        if let Err(e) = file
            .write_all(yaml.to_string().as_bytes())
            .and_then(|()| file.flush())
        {
            drop(file);
            let _ = std::fs::remove_file(&yaml_path);
            return Err(e);
        }
        Ok(Self {
            yaml_path,
            alias_dir,
            alias_resource_dir,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.yaml_path
    }

    pub(crate) fn alias(&self) -> &Path {
        &self.alias_dir
    }

    pub(crate) fn alias_resource_dir(&self) -> &Path {
        &self.alias_resource_dir
    }
}

impl Drop for CwdGuardVfs {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.yaml_path);
    }
}

/// Resolves `path` through `overlay` when `path` lies under `root` and an overlaid file exists.
pub fn resolve_disk_path(root: &Path, overlay: Option<&Path>, path: &Path) -> PathBuf {
    disk_path(root, overlay, path).into_owned()
}

/// The same, `path` itself not copied when the overlay has no file for it.
pub(crate) fn disk_path<'p>(root: &Path, overlay: Option<&Path>, path: &'p Path) -> Cow<'p, Path> {
    if let Some(ov) = overlay
        && let Some(rel) = crate::paths::relative_to(root, path)
        && !rel.is_empty()
    {
        let cand = ov.join(&rel);
        if cand.is_file() {
            return Cow::Owned(cand);
        }
    }
    Cow::Borrowed(path)
}

/// Resolves a repo-relative (or `@label/...` external include-root) path to its disk file.
pub fn resolve_relative(
    root: &Path,
    overlay: Option<&Path>,
    include_roots: &[(Option<String>, PathBuf)],
    rel: &str,
) -> PathBuf {
    if let Some(ov) = overlay {
        let cand = ov.join(rel);
        if cand.is_file() {
            return cand;
        }
    }
    let primary = root.join(rel);
    if primary.is_file() {
        return primary;
    }
    for (label, dir) in include_roots {
        let prefix = include_root_prefix(label.as_deref(), dir);
        if let Some(rest) = rel.strip_prefix(&prefix).and_then(|r| r.strip_prefix('/')) {
            let cand = dir.join(rest);
            if cand.is_file() {
                return cand;
            }
        }
    }
    primary
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str, files: &[&str]) -> PathBuf {
        let dir = crate::paths::canonical(&std::env::temp_dir())
            .join(format!("atlas-vfs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        for f in files {
            std::fs::create_dir_all(dir.join(f).parent().expect("parent")).expect("dir");
            std::fs::write(dir.join(f), f).expect("write");
        }
        dir
    }

    #[test]
    fn overlay_files_are_listed_by_folder_without_verbatim_paths() {
        let dir = tree(
            "yaml",
            &["base/src/a.cc", "ov/src/a.cc", "ov/b.h", "ov/src/new/n.h"],
        );
        let (root, ov) = (dir.join("base"), dir.join("ov"));
        let vfs = OverlayVfs::prepare(&root, Some(&ov)).expect("vfs");
        let other = OverlayVfs::prepare(&root, Some(&ov)).expect("vfs");
        let path = vfs.yaml_path().expect("yaml").to_path_buf();
        assert_ne!(Some(path.as_path()), other.yaml_path());
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains(r"\\") && !text.contains("//?"), "{text}");
        let yaml: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(yaml["version"], 0);
        assert_eq!(yaml["use-external-names"], false);
        assert_eq!(yaml["case-sensitive"], cfg!(not(windows)));
        let base = clang_path(&root);
        let listed: Vec<(String, Vec<String>)> = yaml["roots"]
            .as_array()
            .expect("roots")
            .iter()
            .map(|r| {
                let files = r["contents"].as_array().expect("contents").iter();
                let name = r["name"].as_str().expect("name").to_string();
                (
                    name,
                    files
                        .map(|f| f["name"].as_str().expect("name").to_string())
                        .collect(),
                )
            })
            .collect();
        let expected = [
            (base.clone(), vec!["b.h".to_string()]),
            (format!("{base}/src"), vec!["a.cc".to_string()]),
            (format!("{base}/src/new"), vec!["n.h".to_string()]),
        ];
        assert_eq!(listed, expected);
        assert_eq!(
            yaml["roots"][1]["contents"][0]["external-contents"],
            clang_path(&ov.join("src/a.cc"))
        );
        drop(vfs);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).expect("remove");
    }

    #[test]
    fn no_overlay_an_empty_one_and_a_missing_one() {
        let dir = tree("empty", &["base/a.cc"]);
        std::fs::create_dir_all(dir.join("ov/only/folders")).expect("dir");
        let root = dir.join("base");
        assert!(
            OverlayVfs::prepare(&root, None)
                .expect("none")
                .yaml_path()
                .is_none()
        );
        let empty = OverlayVfs::prepare(&root, Some(&dir.join("ov"))).expect("empty");
        assert!(empty.yaml_path().is_none());
        assert!(OverlayVfs::prepare(&root, Some(&dir.join("absent"))).is_err());
        assert!(OverlayVfs::prepare(&root, Some(&root.join("a.cc"))).is_err());
        std::fs::remove_dir_all(&dir).expect("remove");
    }

    #[test]
    fn disk_paths_go_through_the_overlay() {
        let dir = tree(
            "resolve",
            &[
                "base/src/a.cc",
                "base/src/b.cc",
                "ov/src/a.cc",
                "ov/new/n.h",
                "ext/e.h",
            ],
        );
        let (root, ov) = (dir.join("base"), dir.join("ov"));
        let on_disk = |p: &Path| resolve_disk_path(&root, Some(&ov), p);
        assert_eq!(on_disk(&root.join("src/a.cc")), ov.join("src/a.cc"));
        assert_eq!(on_disk(&root.join("src/b.cc")), root.join("src/b.cc"));
        // a header (and its folder) only the overlay has
        assert_eq!(on_disk(&root.join("new/n.h")), ov.join("new/n.h"));
        assert_eq!(on_disk(&dir.join("ext/e.h")), dir.join("ext/e.h"));
        assert_eq!(
            resolve_disk_path(&root, None, &root.join("src/a.cc")),
            root.join("src/a.cc")
        );
        #[cfg(windows)]
        {
            let upper = root.to_string_lossy().to_uppercase().replace('\\', "/");
            let found = on_disk(Path::new(&format!(r"\\?\{upper}/SRC/A.CC")));
            assert!(
                found
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&ov.join("src/a.cc").to_string_lossy())
            );
        }
        let roots = [(Some("ext".to_string()), dir.join("ext"))];
        let rel = |r: &str| resolve_relative(&root, Some(&ov), &roots, r);
        assert_eq!(rel("src/a.cc"), ov.join("src/a.cc"));
        assert_eq!(rel("src/b.cc"), root.join("src/b.cc"));
        assert_eq!(rel("new/n.h"), ov.join("new/n.h"));
        assert_eq!(rel("@ext/e.h"), dir.join("ext/e.h"));
        std::fs::remove_dir_all(&dir).expect("remove");
    }

    #[test]
    fn cwd_guard_vfs_hides_only_listed_shadow_files_in_libclang() {
        let dir = tree(
            "cwd-guard",
            &["poison/h.h", "poison/keep.h", "real/h.h", "src/a.c"],
        );
        std::fs::write(dir.join("poison/h.h"), "#error wrong_poison\n").unwrap();
        std::fs::write(dir.join("poison/keep.h"), "#define KEPT 7\n").unwrap();
        std::fs::write(dir.join("real/h.h"), "#define REAL 5\n").unwrap();
        std::fs::write(
            dir.join("src/a.c"),
            "#include \"keep.h\"\nint f(void) { return REAL + KEPT; }\n",
        )
        .unwrap();
        let guard =
            CwdGuardVfs::create(&[dir.join("poison/h.h")], &dir.join("poison")).expect("guard");
        let _lock = crate::lock();
        let clang = clang::Clang::new().expect("clang");
        let index = clang::Index::new(&clang, false, false);
        let args = vec![
            "-I".into(),
            dir.join("poison").to_string_lossy().into_owned(),
            "-I".into(),
            dir.join("real").to_string_lossy().into_owned(),
            "-ivfsoverlay".into(),
            guard.path().to_string_lossy().into_owned(),
            "-Wp,-include,h.h".into(),
        ];
        let tu = index
            .parser(dir.join("src/a.c"))
            .arguments(&args)
            .parse()
            .expect("parse");
        let errs: Vec<_> = tu
            .get_diagnostics()
            .into_iter()
            .filter(|d| d.get_severity() >= clang::diagnostic::Severity::Error)
            .map(|d| d.get_text())
            .collect();
        assert!(errs.is_empty(), "{errs:?}");
        // A31: pre-existing file at the next counter slot is neither overwritten nor deleted.
        let pid = std::process::id();
        let pre = dir.join(format!("repo-atlas-cwd-guard-{pid}-0.yaml"));
        std::fs::write(&pre, "sentinel").unwrap();
        let next = std::sync::atomic::AtomicU64::new(0);
        let g2 =
            CwdGuardVfs::create_in(&dir, &next, &[dir.join("poison/h.h")], &dir.join("poison"))
                .expect("collision retry");
        assert_ne!(g2.path(), pre.as_path());
        drop(g2);
        assert_eq!(std::fs::read_to_string(&pre).unwrap(), "sentinel");
        let yaml_path = guard.path().to_path_buf();
        drop(guard);
        assert!(!yaml_path.exists());
        std::fs::remove_dir_all(&dir).expect("remove");
    }
}
