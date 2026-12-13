use super::{Scope, Unit, driver};
use clang::{Clang, Index};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn is_cpp_driver(args: &[String]) -> bool {
    if args.iter().any(|a| a == "--driver-mode=g++") {
        return true;
    }
    let Some(driver) = args.first() else {
        return false;
    };
    let name = driver
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(driver)
        .to_ascii_lowercase();
    let mut parts = name.strip_suffix(".exe").unwrap_or(&name).rsplit('-');
    let mut tool = parts.next().unwrap_or_default();
    if !tool.is_empty() && tool.chars().all(|c| c.is_ascii_digit() || c == '.') {
        tool = parts.next().unwrap_or_default();
    }
    matches!(tool, "g++" | "c++" | "clang++")
}

pub(crate) fn is_c_source(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "c")
}

fn has_explicit_lang(args: &[String]) -> bool {
    args.iter().any(|a| a.starts_with("-x"))
}

/// Whether libclang reads `file` as C with `args`: the last `-x` language, else the file name
/// ending, as clang decides (the compiler itself is not among the arguments libclang gets). Not a
/// declaration's language: libclang reports C for every C-like declaration (`int main()`) of a C++
/// unit too.
pub fn is_c(file: &Path, args: &[String]) -> bool {
    matches!(language(file, args), "c" | "c-header" | "cpp-output")
}

pub(super) fn effective_lang(file: &Path, args: &[String]) -> String {
    language(file, args).to_owned()
}

fn language<'a>(file: &Path, args: &'a [String]) -> &'a str {
    let mut lang: Option<&str> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "-x" {
            lang = it.next().map(String::as_str);
        } else if let Some(l) = a.strip_prefix("-x")
            && !l.is_empty()
        {
            lang = Some(l);
        }
    }
    lang.unwrap_or_else(|| match file.extension().and_then(|e| e.to_str()) {
        Some("c" | "h" | "i") => "c",
        _ => "c++",
    })
}

/// The arguments libclang gets for `unit`: the command without the compiler, the source file,
/// the output and the dependency-file options; warnings off and every comment kept for summaries.
pub fn clang_args(unit: &Unit) -> Vec<String> {
    clang_args_inner(unit, false)
}

pub(crate) fn clang_args_inner(unit: &Unit, force_cpp: bool) -> Vec<String> {
    let out = frontend_args(unit);
    // relative include paths are relative to the command's folder
    let mut fixed = Vec::with_capacity(out.len() + 2);
    let mut i = 0;
    while i < out.len() {
        let a = &out[i];
        let dir_opt = ["-I", "-isystem", "-iquote", "-idirafter", "-include"];
        if dir_opt.contains(&a.as_str()) && i + 1 < out.len() {
            fixed.push(a.clone());
            fixed.push(absolute(&unit.dir, &out[i + 1]));
            i += 2;
            continue;
        }
        if let Some(rest) = a.strip_prefix("-I")
            && !rest.is_empty()
        {
            fixed.push(format!("-I{}", absolute(&unit.dir, rest)));
        } else if let Some((flag, rest)) = ["-isystem", "-iquote", "-idirafter"]
            .into_iter()
            .find_map(|f| a.strip_prefix(f).filter(|r| !r.is_empty()).map(|r| (f, r)))
        {
            fixed.push(flag.into());
            fixed.push(absolute(&unit.dir, rest));
        } else {
            fixed.push(a.clone());
        }
        i += 1;
    }
    fixed.push("-w".into());
    fixed.push("-fparse-all-comments".into());
    if is_c_source(&unit.file)
        && !has_explicit_lang(&fixed)
        && (is_cpp_driver(&unit.args) || force_cpp)
    {
        fixed.splice(..0, ["-x".into(), "c++".into()]);
    }
    // On Windows MSVC targets Clang enables -fdelayed-template-parsing by default, leaving
    // uninstantiated template bodies without a CompoundStmt in libclang's AST. Disable it for C++
    // units unless the compile command explicitly chose a delayed-template-parsing mode.
    if !is_c(&unit.file, &fixed)
        && !fixed
            .iter()
            .any(|a| a == "-fdelayed-template-parsing" || a == "-fno-delayed-template-parsing")
    {
        fixed.push("-fno-delayed-template-parsing".into());
    }
    fixed
}

fn frontend_args(unit: &Unit) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = unit.args.iter().skip(1).peekable();
    let same_file = |a: &str| {
        let p = Path::new(a);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            unit.dir.join(p)
        };
        p == unit.file
            || crate::paths::normalize_path(&p, false)
                == crate::paths::normalize_path(&unit.file, false)
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "-c" | "-MD" | "-MMD" | "-MP" | "--" => {}
            "-o" | "-MF" | "-MT" | "-MQ" => {
                it.next();
            }
            _ if a.starts_with("-o") && a.len() > 2 => {}
            _ if !a.starts_with('-') && same_file(a) => {}
            _ => out.push(a.clone()),
        }
    }
    out
}

/// Stable clang arguments for `unit` under `scope` (shared by libclang, IR, PCH, and cache keys).
/// Excludes transient `-ivfsoverlay` temp paths.
pub fn clang_args_for_scope(unit: &Unit, scope: &Scope) -> Vec<String> {
    let mut args = clang_args_inner(unit, scope.force_cpp);
    // F3: the builtin headers of the clang that parses, unless the command names its own
    if !args
        .iter()
        .any(|a| a == "-resource-dir" || a.starts_with("-resource-dir="))
        && let Some(dir) = &scope.clang_resource_dir
    {
        args.push("-resource-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    args
}

/// Checks once whether libclang can resolve `<stddef.h>` and `<stdarg.h>` with `sample`'s flags
/// without injecting `-resource-dir`. Returns `true` when those builtin headers are missing.
pub fn probe_needs_resource_dir(sample: &Unit, force_cpp: bool) -> bool {
    let _guard = crate::lock();
    let Ok(clang) = Clang::new() else {
        return true;
    };
    let raw = clang_args_inner(sample, force_cpp);
    let mut args = Vec::with_capacity(raw.len());
    let mut it = raw.into_iter();
    while let Some(a) = it.next() {
        if matches!(a.as_str(), "-include" | "-imacros" | "-include-pch") {
            let _ = it.next();
        } else if !a.starts_with("-include") && !a.starts_with("-imacros") {
            args.push(a);
        }
    }
    let ext = sample
        .file
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .unwrap_or("cpp");
    let probe =
        std::env::temp_dir().join(format!("atlas-resource-probe-{}.{ext}", std::process::id()));
    if std::fs::write(&probe, "#include <stddef.h>\n#include <stdarg.h>\n").is_err() {
        return true;
    }
    let index = Index::new(&clang, false, false);
    let parsed = index
        .parser(&probe)
        .arguments(&args)
        .keep_going(true)
        .parse();
    let _ = std::fs::remove_file(&probe);
    let Ok(parsed) = parsed else {
        return true;
    };
    parsed.get_diagnostics().into_iter().any(|d| {
        use clang::diagnostic::Severity;
        if !matches!(d.get_severity(), Severity::Error | Severity::Fatal) {
            return false;
        }
        let text = d.get_text().to_lowercase();
        (text.contains("stddef.h") || text.contains("stdarg.h"))
            && ["file not found", "cannot open", "no such file"]
                .iter()
                .any(|w| text.contains(w))
    })
}

/// What `libatlas_clang` bundles or `clang -print-resource-dir` says; asked once.
pub fn detect_resource_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(dir) = atlas_clang_ext::loaded_resource_dir().or_else(|| {
            crate::libclang::resolved_library_path()
                .and_then(|p| atlas_clang_ext::AtlasClangExt::open(&p)?.resource_dir())
        }) {
            return Some(dir);
        }
        let out = Command::new(driver("clang")?)
            .arg("-print-resource-dir")
            .output()
            .ok()?;
        let dir = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && !dir.trim().is_empty()).then(|| PathBuf::from(dir.trim()))
    })
    .clone()
}

/// Rewrites repo-internal include flags to the canonical spelling used by `OverlayVfs::prepare`
/// so Clang's string-matched `-ivfsoverlay` still matches Windows 8.3 short paths (`RUNNER~1`).
fn normalize_overlay_include_args(args: &mut [String], scope: &Scope) {
    const OPTS: &[&str] = &["-I", "-isystem", "-iquote", "-idirafter", "-include"];
    let rewrite = |raw: &str| -> Option<String> {
        let norm = scope.normalize(Path::new(raw));
        crate::paths::relative_to(&scope.root, &norm)?;
        Some(norm.to_string_lossy().replace('\\', "/"))
    };
    let mut i = 0;
    while i < args.len() {
        if OPTS.contains(&args[i].as_str()) && i + 1 < args.len() {
            if let Some(norm) = rewrite(&args[i + 1]) {
                args[i + 1] = norm;
            }
            i += 2;
            continue;
        }
        if let Some(rest) = args[i].strip_prefix("-I")
            && !rest.is_empty()
            && let Some(norm) = rewrite(rest)
        {
            args[i] = format!("-I{norm}");
        }
        i += 1;
    }
}

/// Clang arguments including transient tail flags (such as `-ivfsoverlay`) for actual invocation.
pub fn clang_args_with_tail(unit: &Unit, scope: &Scope) -> Vec<String> {
    let mut args = clang_args_for_scope(unit, scope);
    if let Some(vfs) = &scope.vfs_overlay {
        normalize_overlay_include_args(&mut args, scope);
        args.push("-ivfsoverlay".into());
        args.push(vfs.to_string_lossy().into_owned());
        if !is_c(&unit.file, &args) && uses_default_cxx_stdlib(&args) {
            args.extend_from_slice(&scope.vfs_cxx_tail);
        }
    }
    args
}

pub(crate) fn uses_default_cxx_stdlib(args: &[String]) -> bool {
    const OVERRIDES: &[&str] = &[
        "-nostdinc",
        "-nostdinc++",
        "-nobuiltininc",
        "--gcc-toolchain",
        "--sysroot",
        "-stdlib",
        "-target",
        "--target",
    ];
    !args.iter().any(|arg| {
        let flag = arg.split_once('=').map_or(arg.as_str(), |(flag, _)| flag);
        OVERRIDES.contains(&flag) || arg.starts_with("-isysroot")
    })
}

pub(crate) fn probe_vfs_cxx_tail(sample: &Unit, scope: &Scope) -> Vec<String> {
    let _guard = crate::lock();
    let Ok(clang) = Clang::new() else {
        return Vec::new();
    };
    let index = Index::new(&clang, false, false);
    let file = sample.dir.join("atlas-vfs-probe.cpp");
    let probe = |args: &[String]| {
        let unsaved = clang::Unsaved::new(&file, "#include <cstddef>\n");
        let tu = index
            .parser(&file)
            .arguments(args)
            .unsaved(&[unsaved])
            .parse()
            .ok()?;
        Some(
            tu.get_diagnostics()
                .into_iter()
                .filter(|d| d.get_severity() >= clang::diagnostic::Severity::Error)
                .map(|d| d.get_text())
                .collect::<Vec<_>>(),
        )
    };
    if probe(&clang_args_for_scope(sample, scope)).as_deref() != Some(&[]) {
        return Vec::new();
    }
    let args = clang_args_with_tail(sample, scope);
    let missing = |errors: Vec<String>| {
        errors
            .iter()
            .any(|e| e.contains("'cstddef' file not found"))
    };
    if !probe(&args).is_some_and(missing) {
        return Vec::new();
    }
    let works = |tail: &[String]| probe(&[args.as_slice(), tail].concat()).as_deref() == Some(&[]);
    let search = driver("clang++")
        .and_then(|driver| {
            Command::new(driver)
                .args(["-v", "-x", "c++", "-", "-fsyntax-only"])
                .stdin(Stdio::null())
                .output()
                .ok()
        })
        .map(|out| String::from_utf8_lossy(&out.stderr).into_owned())
        .unwrap_or_default();
    let installation = search
        .lines()
        .find_map(|l| l.strip_prefix("Selected GCC installation: "))
        .and_then(|p| std::fs::canonicalize(p.trim()).ok());
    let gcc = installation
        .as_deref()
        .and_then(|p| p.ancestors().find(|p| p.ends_with("lib/gcc")));
    let prefix = gcc.and_then(|p| p.parent()?.parent()).or_else(|| {
        Path::new("/usr/lib/gcc")
            .is_dir()
            .then_some(Path::new("/usr"))
    });
    if let Some(prefix) = prefix {
        let tail = vec![format!("--gcc-toolchain={}", prefix.display())];
        if works(&tail) {
            return tail;
        }
    }
    let mut lines = search.lines();
    lines.find(|l| l.contains("#include <...> search starts here:"));
    let dirs = lines.take_while(|l| l.starts_with(' ') && !l.contains("lib/clang/"));
    let tail: Vec<_> = dirs
        .map(str::trim)
        .filter(|p| p.contains("c++"))
        .flat_map(|p| ["-isystem".into(), p.into()])
        .collect();
    if works(&tail) { tail } else { Vec::new() }
}

pub(super) fn absolute(dir: &Path, p: &str) -> String {
    let path = Path::new(p);
    if path.is_absolute() {
        p.to_string()
    } else {
        dir.join(path).to_string_lossy().into_owned()
    }
}
