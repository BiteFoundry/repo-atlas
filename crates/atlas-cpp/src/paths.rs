//! Paths written the Windows way (`C:\repo\src\a.cpp`, `\\?\C:\…`, `\\server\share\…`) next to the
//! Unix way, so that the files and ids of the data are the same on every OS (C3-4): relative to the
//! repository, with `/`. Plain string work, so the Windows forms are tested on any OS.
//!
//! On Linux and macOS nothing here changes a path: a canonical path there never looks like a
//! Windows one, and [`relative`] and [`within`] only answer for Windows ones.
use std::path::{Path, PathBuf};

/// `std::fs::canonicalize`, without the `\\?\` prefix Windows puts on the result when the plain
/// form means the same file (`\\?\C:\x` is `C:\x`, `\\?\UNC\srv\share\x` is `\\srv\share\x`).
/// libclang and CMake write the plain form; the path stays as given when it does not exist.
pub fn canonical(p: &Path) -> PathBuf {
    match std::fs::canonicalize(p) {
        Ok(c) => simplify(c),
        Err(_) => p.to_path_buf(),
    }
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

/// Whether `path` is `dir` or in it: `Path::starts_with`, and for Windows paths [`relative`].
pub fn within(path: &Path, dir: &Path) -> bool {
    if path.starts_with(dir) {
        return true;
    }
    match (path.to_str(), dir.to_str()) {
        (Some(p), Some(d)) => relative(d, p).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            public: Vec::new(),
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
            exclude: Vec::new(),
            generated: Vec::new(),
            public: Vec::new(),
        };
        assert_eq!(
            unc.relative(Path::new(r"\\?\UNC\FileServer\src\repo\lib\a.c"))
                .as_deref(),
            Some("lib/a.c")
        );
    }
}
