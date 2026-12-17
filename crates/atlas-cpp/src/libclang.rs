//! Where libclang is on each OS, beyond the places clang-sys looks (C3-4), and what to install
//! when it is nowhere.
//!
//! clang-sys (the `runtime` feature) looks at `LIBCLANG_PATH` only when it is set, else at
//! `llvm-config --prefix`, `LD_LIBRARY_PATH`, `LIBRARY_PATH` and fixed folders: on Windows
//! `C:\Program Files*\LLVM\lib` and its `bin`, Scoop, MSYS2 and the LLVM of Visual Studio; on macOS
//! `/usr/local/opt/llvm*/lib`, the Command Line Tools and Xcode. It does not look at `PATH`, at
//! LLVM installed on another drive, or at Homebrew on Apple silicon (`/opt/homebrew`). [`extra_dir`]
//! looks there, and the caller runs again with `LIBCLANG_PATH` set to what it found (a process
//! cannot set its own environment without `unsafe`).
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    Macos,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    fn sep(self) -> char {
        if self == Self::Windows { '\\' } else { '/' }
    }

    fn list_sep(self) -> char {
        if self == Self::Windows { ';' } else { ':' }
    }

    /// the file name of libclang
    pub fn file(self) -> &'static str {
        match self {
            Self::Windows => "libclang.dll",
            Self::Macos => "libclang.dylib",
            Self::Linux => "libclang.so",
        }
    }
}

fn join(os: Os, dir: &str, part: &str) -> String {
    let dir = dir.trim_end_matches(['\\', '/']);
    format!("{dir}{}{part}", os.sep())
}

fn windows_candidates(var: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let os = Os::Windows;
    let mut out = Vec::new();
    // the LLVM installer can add its bin to PATH; so do winget, Chocolatey and Scoop
    if let Some(path) = var("PATH") {
        for d in path.split(os.list_sep()) {
            let d = d.trim().trim_matches('"');
            if !d.is_empty() {
                out.push(d.to_string());
            }
        }
    }
    for k in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(p) = var(k) {
            out.push(join(os, &join(os, &p, "LLVM"), "bin"));
        }
    }
    if let Some(p) = var("LOCALAPPDATA") {
        out.push(join(
            os,
            &join(os, &join(os, &p, "Programs"), "LLVM"),
            "bin",
        ));
    }
    if let Some(p) = var("USERPROFILE") {
        out.push(join(os, &p, r"scoop\apps\llvm\current\bin"));
    }
    // a Developer Command Prompt of Visual Studio with its "C++ Clang tools"
    if let Some(p) = var("VCINSTALLDIR") {
        out.push(join(os, &p, r"Tools\Llvm\x64\bin"));
        out.push(join(os, &p, r"Tools\Llvm\bin"));
    }

    out
}

fn macos_candidates(
    var: impl Fn(&str) -> Option<String>,
    list: &dyn Fn(&str) -> Vec<String>,
) -> Vec<String> {
    let os = Os::Macos;
    let mut out = Vec::new();
    let mut prefixes = Vec::new();
    if let Some(p) = var("HOMEBREW_PREFIX") {
        prefixes.push(p);
    }
    for p in ["/opt/homebrew", "/usr/local"] {
        if !prefixes.iter().any(|x| x == p) {
            prefixes.push(p.into());
        }
    }
    for p in prefixes {
        let opt = join(os, &p, "opt");
        out.push(join(os, &join(os, &opt, "llvm"), "lib"));
        // llvm@19, llvm@18, …: the newest first
        let mut versioned: Vec<String> = list(&opt)
            .into_iter()
            .filter(|n| n.starts_with("llvm@"))
            .collect();
        versioned.sort_by_key(|n| std::cmp::Reverse(version(n)));
        for n in versioned {
            out.push(join(os, &join(os, &opt, &n), "lib"));
        }
    }
    // MacPorts
    let mut ports: Vec<String> = list("/opt/local/libexec")
        .into_iter()
        .filter(|n| n.starts_with("llvm-"))
        .collect();
    ports.sort_by_key(|n| std::cmp::Reverse(version(n)));
    for n in ports {
        out.push(format!("/opt/local/libexec/{n}/lib"));
    }
    out.push("/Library/Developer/CommandLineTools/usr/lib".into());

    out
}

/// The folders to look in for libclang after clang-sys's, in order. `env` reads an environment
/// variable; `list` gives the names in a folder (for `llvm@18`-like Homebrew folders).
pub fn candidates(
    os: Os,
    env: &dyn Fn(&str) -> Option<OsString>,
    list: &dyn Fn(&str) -> Vec<String>,
) -> Vec<String> {
    let var = |k: &str| {
        env(k)
            .and_then(|v| v.into_string().ok())
            .filter(|v| !v.is_empty())
    };

    let mut out = match os {
        Os::Windows => windows_candidates(var),
        Os::Macos => macos_candidates(var, list),
        Os::Linux => Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    out.retain(|d| seen.insert(d.to_lowercase()));
    out
}

/// the number after `@` or `-` (`llvm@18`, `llvm-17`)
fn version(name: &str) -> u32 {
    name.rsplit(['@', '-'])
        .next()
        .and_then(|v| v.split('.').next())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// `LIBCLANG_PATH`, unless unset or empty.
fn libclang_path() -> Option<OsString> {
    std::env::var_os("LIBCLANG_PATH").filter(|v| !v.is_empty())
}

/// Bundled `libclang` shipped beside the `repo-atlas` executable, ignoring `LIBCLANG_PATH`.
pub fn find_bundled_dir() -> Option<PathBuf> {
    bundled_beside(&std::env::current_exe().ok()?)
}

/// The folder next to `exe` (its real location when it is a link) that has libclang: its own,
/// its `lib` or `bin`, or its parent's `lib` or `bin`.
fn bundled_beside(exe: &Path) -> Option<PathBuf> {
    let exe = crate::paths::canonical(exe);
    let dir = exe.parent()?;
    let up = dir.parent().unwrap_or(dir);
    let file = Os::current().file();
    [
        dir.to_path_buf(),
        dir.join("lib"),
        dir.join("bin"),
        up.join("lib"),
        up.join("bin"),
    ]
    .into_iter()
    .find(|d| d.join(file).is_file())
}

/// Bundled `libclang` shipped beside the `repo-atlas` executable, when `LIBCLANG_PATH` is unset.
pub fn bundled_dir() -> Option<PathBuf> {
    if libclang_path().is_some() {
        return None;
    }
    find_bundled_dir()
}

/// The first folder of [`candidates`] that has libclang, for this OS. None when `LIBCLANG_PATH`
/// is set (clang-sys then looks only there) or nothing is found.
pub fn extra_dir() -> Option<PathBuf> {
    if libclang_path().is_some() {
        return None;
    }
    if let Some(dir) = bundled_dir() {
        return Some(dir);
    }
    let os = Os::current();
    let env = |k: &str| std::env::var_os(k);
    let list = |d: &str| -> Vec<String> {
        std::fs::read_dir(d)
            .map(|r| {
                r.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default()
    };
    candidates(os, &env, &list)
        .into_iter()
        .map(PathBuf::from)
        .find(|d| d.join(os.file()).is_file())
}

/// Concrete `libclang` shared library path configured by `LIBCLANG_PATH`, bundled beside the
/// binary, or found in [`extra_dir`].
pub fn resolved_library_path() -> Option<PathBuf> {
    let file = Os::current().file();
    if let Some(raw) = libclang_path() {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
        // distributions without the development package ship only the versioned name
        let versioned = (Os::current() == Os::Linux).then_some("libclang.so.1");
        return [Some(file), versioned]
            .into_iter()
            .flatten()
            .map(|f| p.join(f))
            .find(|c| c.is_file());
    }
    extra_dir().map(|d| d.join(file))
}

/// What to install or set when libclang cannot be loaded, for `os`.
pub fn help(os: Os) -> &'static str {
    match os {
        Os::Windows => {
            "Windows: LLVM을 설치(winget install LLVM.LLVM 또는 https://github.com/llvm/llvm-project/releases 의 LLVM-<버전>-win64.exe)하면 C:\\Program Files\\LLVM\\bin\\libclang.dll이 생김. 다른 곳에 있으면 그 폴더를 PATH에 넣거나 LIBCLANG_PATH=<libclang.dll이 있는 폴더>. 64비트 libclang이어야 함"
        }
        Os::Macos => {
            "macOS: brew install llvm(/opt/homebrew/opt/llvm/lib/libclang.dylib) 또는 xcode-select --install(/Library/Developer/CommandLineTools/usr/lib/libclang.dylib). 다른 곳에 있으면 LIBCLANG_PATH=<libclang.dylib가 있는 폴더>"
        }
        Os::Linux => {
            "Ubuntu는 apt install libclang-18-dev(또는 libclang1-18), AlmaLinux/RHEL은 dnf install clang-libs, 다른 곳에 있으면 LIBCLANG_PATH=<libclang.so가 있는 폴더>"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let m: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).map(OsString::from)
    }

    #[test]
    fn windows_looks_at_path_and_program_files() {
        let env = env_of(&[
            (
                "PATH",
                r#"C:\Windows\system32;"D:\Tools\LLVM\bin";;C:\Windows\system32"#,
            ),
            ("ProgramFiles", r"C:\Program Files"),
            ("ProgramW6432", r"C:\Program Files"),
            ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
            ("LOCALAPPDATA", r"C:\Users\me\AppData\Local"),
            ("USERPROFILE", r"C:\Users\me"),
            (
                "VCINSTALLDIR",
                r"C:\Program Files\Microsoft Visual Studio\2022\Community\VC\",
            ),
        ]);
        let none = |_: &str| Vec::new();
        assert_eq!(
            candidates(Os::Windows, &env, &none),
            [
                r"C:\Windows\system32",
                r"D:\Tools\LLVM\bin",
                r"C:\Program Files\LLVM\bin",
                r"C:\Program Files (x86)\LLVM\bin",
                r"C:\Users\me\AppData\Local\Programs\LLVM\bin",
                r"C:\Users\me\scoop\apps\llvm\current\bin",
                r"C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\Llvm\x64\bin",
                r"C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\Llvm\bin",
            ]
        );
    }

    #[test]
    fn macos_looks_at_homebrew_newest_first() {
        let env = env_of(&[]);
        let list = |d: &str| -> Vec<String> {
            match d {
                "/opt/homebrew/opt" => vec!["llvm@17".into(), "llvm@19".into(), "lz4".into()],
                "/opt/local/libexec" => vec!["llvm-16".into()],
                _ => Vec::new(),
            }
        };
        assert_eq!(
            candidates(Os::Macos, &env, &list),
            [
                "/opt/homebrew/opt/llvm/lib",
                "/opt/homebrew/opt/llvm@19/lib",
                "/opt/homebrew/opt/llvm@17/lib",
                "/usr/local/opt/llvm/lib",
                "/opt/local/libexec/llvm-16/lib",
                "/Library/Developer/CommandLineTools/usr/lib",
            ]
        );
        assert!(candidates(Os::Linux, &env, &list).is_empty());
    }

    #[test]
    fn bundled_libclang_is_found_beside_the_real_executable() {
        let root = crate::paths::canonical(&std::env::temp_dir())
            .join(format!("atlas-bundled-{}", std::process::id()));
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        let exe = bin.join("repo-atlas");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(bundled_beside(&exe), None);
        std::fs::write(root.join("lib").join(Os::current().file()), "").unwrap();
        assert_eq!(bundled_beside(&exe), Some(root.join("lib")));
        std::fs::write(bin.join(Os::current().file()), "").unwrap();
        assert_eq!(bundled_beside(&exe), Some(bin.clone()));
        #[cfg(unix)]
        {
            let link = root.join("elsewhere");
            std::fs::create_dir_all(&link).unwrap();
            std::os::unix::fs::symlink(&exe, link.join("repo-atlas")).unwrap();
            assert_eq!(bundled_beside(&link.join("repo-atlas")), Some(bin));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Setting a variable in this process needs `unsafe`, so the test runs itself again.
    #[test]
    fn empty_libclang_path_counts_as_unset() {
        const NAME: &str = "libclang::tests::empty_libclang_path_counts_as_unset";
        if std::env::var_os("ATLAS_TEST_EMPTY_LIBCLANG_PATH").is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env("LIBCLANG_PATH", "")
                .env("ATLAS_TEST_EMPTY_LIBCLANG_PATH", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{stdout}");
            assert!(stdout.contains("1 passed"), "{stdout}");
            return;
        }
        assert_eq!(std::env::var_os("LIBCLANG_PATH"), Some(OsString::new()));
        assert_eq!(libclang_path(), None);
        assert_eq!(bundled_dir(), find_bundled_dir());
        assert_eq!(
            resolved_library_path(),
            extra_dir().map(|d| d.join(Os::current().file()))
        );
    }

    #[test]
    fn help_names_what_to_install() {
        assert!(help(Os::Windows).contains("LLVM") && help(Os::Windows).contains("libclang.dll"));
        assert!(help(Os::Macos).contains("brew install llvm"));
        assert!(help(Os::Linux).contains("libclang-18"));
    }
}
