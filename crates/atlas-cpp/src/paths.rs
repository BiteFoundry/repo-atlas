//! Paths written the Windows way (`C:\repo\src\a.cpp`, `\\?\C:\…`, `\\server\share\…`) next to the
//! Unix way, so that the files and ids of the data are the same on every OS (C3-4): relative to the
//! repository, with `/`. Plain string work, so the Windows forms are tested on any OS.
//!
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// `std::fs::canonicalize`, without the `\\?\` prefix Windows puts on the result when the plain
/// form means the same file (`\\?\C:\x` is `C:\x`, `\\?\UNC\srv\share\x` is `\\srv\share\x`).
/// libclang and CMake write the plain form. Unbuilt files still need stable comparison keys.
pub fn canonical(p: &Path) -> PathBuf {
    static PATHS: OnceLock<RwLock<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    let paths = PATHS.get_or_init(RwLock::default);
    if let Some(path) = paths.read().unwrap().get(p) {
        return path.clone();
    }
    // the file system is asked without the lock, so other threads go on
    match std::fs::canonicalize(p) {
        Ok(c) => {
            let mut paths = paths.write().unwrap();
            paths.entry(p.to_owned()).or_insert(simplify(c)).clone()
        }
        // not remembered: a file or link made later gets its own answer then
        Err(_) => absolute_lexical(p),
    }
}

/// Normalizes `p` without resolving symlinks when `keep_symlinks` is true (absolute, no `.` or
/// `..`, nothing remembered), or using [`canonical`] when false. Either way without the Windows
/// `\\?\` verbatim prefix, which Clang's VFS overlay does not match, and with the drive letter in
/// upper case.
pub fn normalize_path(p: &Path, keep_symlinks: bool) -> PathBuf {
    if keep_symlinks {
        absolute_lexical(p)
    } else {
        canonical(p)
    }
}

fn absolute_lexical(p: &Path) -> PathBuf {
    #[cfg(not(windows))]
    if let Some(s) = p.to_str().filter(|s| is_windows(s)) {
        return PathBuf::from(normalize(s));
    }
    let p = simplify(p.to_path_buf());
    let abs = std::path::absolute(&p).unwrap_or(p);
    let abs = lexical(&abs);
    match abs.to_str() {
        Some(s) if is_drive(s) && s.as_bytes()[0].is_ascii_lowercase() => {
            PathBuf::from(format!("{}{}", s[..1].to_ascii_uppercase(), &s[1..]))
        }
        _ => abs,
    }
}

/// Collapse native path components when a generated file cannot be canonicalized.
pub(crate) fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            Component::ParentDir if out.has_root() => {}
            c => out.push(c),
        }
    }
    out
}

/// A canonical path without the verbatim prefix. Other paths are given back as they are.
pub fn simplify(p: PathBuf) -> PathBuf {
    let Some(s) = p.to_str() else {
        return p;
    };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && is_drive(rest)
    {
        return PathBuf::from(rest);
    }
    p
}

/// `C:\…` or `C:/…`
fn is_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// A path written the Windows way: a drive letter (`C:\`, `c:/`), a UNC share (`\\srv\share`,
/// `//srv/share`) or a verbatim path (`\\?\`, `\\.\`). A Unix path (`/home/x`) is not.
pub fn is_windows(s: &str) -> bool {
    is_drive(s) || s.starts_with(r"\\") || s.starts_with("//")
}

/// A Windows path in one form: `/` between parts, no verbatim prefix, the drive letter upper case,
/// a UNC share as `//srv/share`, no `.` parts, `..` taken off with the part before it, no `/` at
/// the end. Other paths come back with only `\` turned into `/`.
pub fn normalize(s: &str) -> String {
    if !is_windows(s) {
        return s.replace('\\', "/");
    }
    let s = s.replace('\\', "/");
    let (head, rest) = if let Some(r) = s.strip_prefix("//?/UNC/").or(s.strip_prefix("//./UNC/")) {
        ("//".to_string(), r.to_string())
    } else if let Some(r) = s.strip_prefix("//?/").or(s.strip_prefix("//./")) {
        if is_drive(r) {
            (drive_head(r), r[3..].to_string())
        } else {
            ("//?/".to_string(), r.to_string())
        }
    } else if let Some(r) = s.strip_prefix("//") {
        ("//".to_string(), r.to_string())
    } else {
        (drive_head(&s), s[3..].to_string())
    };
    let mut parts: Vec<&str> = Vec::new();
    for p in rest.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                // a UNC path keeps its server and share
                if !(head == "//" && parts.len() <= 2) {
                    parts.pop();
                }
            }
            p => parts.push(p),
        }
    }
    format!("{head}{}", parts.join("/"))
}

fn drive_head(s: &str) -> String {
    format!("{}:/", s[..1].to_ascii_uppercase())
}

/// `path` relative to `root` with `/`, when both are Windows paths and `root` holds `path`. Windows
/// file systems ignore case, so the parts are compared that way; the result keeps `path`'s case.
/// None for Unix paths: there `Path::strip_prefix` decides.
pub fn relative(root: &str, path: &str) -> Option<String> {
    if !is_windows(root) || !is_windows(path) {
        return None;
    }
    let (root, path) = (normalize(root), normalize(path));
    let root = root.trim_end_matches('/');
    let mut r = root.chars();
    let mut p = path.char_indices();
    loop {
        match (r.next(), p.next()) {
            (None, None) => return Some(String::new()),
            (None, Some((i, '/'))) => return Some(path[i + 1..].to_string()),
            (None, Some(_)) => return None,
            (Some(_), None) => return None,
            (Some(a), Some((_, b))) => {
                if a != b && !a.to_lowercase().eq(b.to_lowercase()) {
                    return None;
                }
            }
        }
    }
}

/// Compute the same relative spelling for scope filtering and for build-directory filtering.
pub fn relative_to(root: &Path, path: &Path) -> Option<String> {
    if let Some(rel) = plain_relative(root, path) {
        return Some(rel);
    }
    if let (Some(r), Some(p)) = (root.to_str(), path.to_str())
        && is_windows(r)
        && is_windows(p)
    {
        return relative(r, p);
    }
    let path = lexical(path);
    let root = lexical(root);
    path.strip_prefix(root)
        .ok()
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
}

/// `path` under `root` by plain parts, the common case: what [`relative_to`] gives, without
/// normalizing both paths first. None for anything else.
fn plain_relative(root: &Path, path: &Path) -> Option<String> {
    use std::path::Component;
    let rest = path.strip_prefix(root).ok()?;
    let mut rel = String::with_capacity(rest.as_os_str().len());
    for part in rest.components() {
        let Component::Normal(part) = part else {
            return None;
        };
        if !rel.is_empty() {
            rel.push('/');
        }
        rel.push_str(&part.to_string_lossy());
    }
    Some(if rel.contains('\\') {
        rel.replace('\\', "/")
    } else {
        rel
    })
}

/// Whether `path` is `dir` or in it after normalization.
pub fn within(path: &Path, dir: &Path) -> bool {
    relative_to(dir, path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unbuilt_source_has_one_native_key_and_scope() {
        let root = std::env::temp_dir();
        let build = root.join("build");
        let source = root.join("src/atlas_unbuilt.cpp");
        let spelling = build.join("../src/./atlas_unbuilt.cpp");
        assert!(!within(&spelling, &build));
        assert_eq!(
            relative_to(&root, &spelling).as_deref(),
            Some("src/atlas_unbuilt.cpp")
        );
        assert_eq!(canonical(&spelling), canonical(&source));
    }

    /// A folder link: a symlink on Unix, a junction (no privilege needed) on Windows.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("symlink");
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([link, target])
                .output()
                .expect("mklink")
                .status
                .success()
        );
    }

    #[test]
    fn keep_and_resolve_modes_do_not_share_answers() {
        let dir =
            canonical(&std::env::temp_dir()).join(format!("atlas-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real/sub")).expect("dir");
        std::fs::write(dir.join("real/sub/a.h"), "").expect("write");
        let spelled = dir.join("link/sub/../sub/./a.h");
        // before the link exists both modes give the lexical path, and resolve does not keep it
        assert_eq!(normalize_path(&spelled, false), dir.join("link/sub/a.h"));
        link_dir(&dir.join("real"), &dir.join("link"));
        assert_eq!(normalize_path(&spelled, true), dir.join("link/sub/a.h"));
        assert_eq!(normalize_path(&spelled, false), dir.join("real/sub/a.h"));
        assert_eq!(normalize_path(&spelled, true), dir.join("link/sub/a.h"));
        for keep in [true, false] {
            let p = normalize_path(&dir.join("real/sub/a.h"), keep);
            assert!(!p.to_string_lossy().starts_with(r"\\?\"), "{p:?}");
        }
        std::fs::remove_dir_all(&dir).expect("remove");
    }

    #[cfg(not(windows))]
    #[test]
    fn foreign_windows_paths_have_stable_lexical_keys() {
        let source = "C:/Users/Me/My Repo/src/net/conn.cpp";
        for (spelling, expected) in [
            (r"C:\a\..\b", "C:/b"),
            ("c:/b", "C:/b"),
            (r"\\?\C:\a\..\b", "C:/b"),
            (r"C:\Users\Me\My Repo\src\..\src\.\net\conn.cpp", source),
            (
                "c:/users/me/my repo/src/net/conn.cpp",
                "C:/users/me/my repo/src/net/conn.cpp",
            ),
            (r"\\?\C:\Users\Me\My Repo\src\net\conn.cpp", source),
            ("//srv/share/a", "//srv/share/a"),
            (r"\\?\UNC\srv\share\a", "//srv/share/a"),
        ] {
            let p = Path::new(spelling);
            assert_eq!(
                normalize_path(p, true).to_str(),
                Some(expected),
                "{spelling}"
            );
            assert_eq!(canonical(p).to_str(), Some(expected), "{spelling}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_spellings_normalize_to_one_path_in_both_modes() {
        let dir =
            canonical(&std::env::temp_dir()).join(format!("atlas-paths-w-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("a.h");
        std::fs::write(&file, "").expect("write");
        let plain = file.to_str().expect("utf8");
        assert!(plain.as_bytes()[0].is_ascii_uppercase() && !plain.contains('/'));
        let lower = format!("{}{}", plain[..1].to_ascii_lowercase(), &plain[1..]);
        for spelling in [
            plain.to_string(),
            lower.clone(),
            lower.replace('\\', "/"),
            format!(r"\\?\{plain}"),
            format!(r"\\?\{lower}"),
        ] {
            for keep in [true, false] {
                assert_eq!(
                    normalize_path(Path::new(&spelling), keep),
                    file,
                    "{spelling} keep={keep}"
                );
            }
        }
        std::fs::remove_dir_all(&dir).expect("remove");
    }

    #[test]
    fn verbatim_prefixes_come_off() {
        let s = |p: &str| simplify(PathBuf::from(p)).to_string_lossy().into_owned();
        assert_eq!(s(r"\\?\C:\repo\src\a.cpp"), r"C:\repo\src\a.cpp");
        assert_eq!(s(r"\\?\UNC\srv\share\repo"), r"\\srv\share\repo");
        assert_eq!(s(r"\\?\Volume{1234}\x"), r"\\?\Volume{1234}\x");
        assert_eq!(s("/home/u/repo"), "/home/u/repo");
    }

    #[test]
    fn windows_paths_have_one_form() {
        assert_eq!(normalize(r"c:\Repo\src\..\inc\.\a.h"), "C:/Repo/inc/a.h");
        assert_eq!(normalize(r"C:/Repo//src/"), "C:/Repo/src");
        assert_eq!(normalize(r"\\?\C:\Repo\a.cpp"), "C:/Repo/a.cpp");
        assert_eq!(
            normalize(r"\\?\UNC\srv\share\r\a.cpp"),
            "//srv/share/r/a.cpp"
        );
        assert_eq!(normalize(r"\\srv\share\..\..\r"), "//srv/share/r");
        assert_eq!(normalize("/home/u/a.cpp"), "/home/u/a.cpp");
        assert!(is_windows(r"D:\x") && is_windows("//srv/s") && !is_windows("/usr/include"));
    }

    #[test]
    fn relative_paths_ignore_case_and_slashes_on_windows() {
        assert_eq!(
            relative(r"C:\Users\Me\Repo", r"c:/users/me/repo/src/Main.cpp").as_deref(),
            Some("src/Main.cpp")
        );
        assert_eq!(
            relative(r"\\?\C:\Repo", r"C:\Repo\include\a.h").as_deref(),
            Some("include/a.h")
        );
        assert_eq!(
            relative(r"\\srv\share\repo", r"\\?\UNC\srv\share\repo\a.c").as_deref(),
            Some("a.c")
        );
        assert_eq!(relative(r"C:\Repo", r"C:\Repo").as_deref(), Some(""));
        assert_eq!(relative(r"C:\Repo", r"C:\Repository\a.c"), None);
        assert_eq!(relative(r"C:\Repo", r"D:\Repo\a.c"), None);
        // Unix paths are Path::strip_prefix's
        assert_eq!(relative("/home/u/repo", "/home/u/repo/a.c"), None);
        assert!(within(Path::new(r"c:\b\x\gen.cpp"), Path::new(r"C:\B\x")));
        assert!(within(Path::new("/r/build/a.c"), Path::new("/r/build")));
        assert!(!within(Path::new("/r/buildx/a.c"), Path::new("/r/build")));
    }

    /// The files of the data (and so the ids with `@file`) are the same whichever form clang,
    /// CMake or canonicalize gives a Windows path in.
    #[test]
    fn scope_gives_one_relative_path_for_every_windows_form() {
        let scope = crate::parse::Scope {
            root: PathBuf::from(r"C:\Users\Me\My Repo"),
            exclude: vec!["third_party/".into()],
            generated: vec![".pb.cc".into()],
            ..crate::parse::Scope::default()
        };
        for p in [
            r"C:\Users\Me\My Repo\src\net\conn.cpp",
            r"c:/users/me/my repo/src/net/conn.cpp",
            r"\\?\C:\Users\Me\My Repo\src\net\conn.cpp",
            r"C:\Users\Me\My Repo\src\..\src\.\net\conn.cpp",
        ] {
            assert_eq!(
                scope.relative(Path::new(p)).as_deref(),
                Some("src/net/conn.cpp"),
                "{p}"
            );
        }
        assert_eq!(
            scope.relative(Path::new(r"C:\Users\Me\My Repo\third_party\x.h")),
            None
        );
        assert_eq!(
            scope.shown(Path::new(r"C:\Users\Me\My Repo\gen\a.pb.cc")),
            None
        );
        assert_eq!(
            scope.relative(Path::new(
                r"C:\Program Files\LLVM\lib\clang\18\include\stddef.h"
            )),
            None
        );
        let unc = crate::parse::Scope {
            root: PathBuf::from(r"\\fileserver\src\repo"),
            ..crate::parse::Scope::default()
        };
        assert_eq!(
            unc.relative(Path::new(r"\\?\UNC\FileServer\src\repo\lib\a.c"))
                .as_deref(),
            Some("lib/a.c")
        );
    }
}
