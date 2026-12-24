use super::{Scope, Unit, driver};
use crate::compdb::Output;
use clang::{Clang, Index};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock};

/// Options whose value is the next argument, which is never read as an option of its own.
const TAKES_VALUE: [&str; 12] = [
    "-Xclang",
    "-Xpreprocessor",
    "-Xassembler",
    "-Xlinker",
    "-mllvm",
    "-D",
    "-U",
    "-x",
    "-target",
    "-arch",
    "-imacros",
    "-include-pch",
];
/// Search folders (and `-include`), given as two arguments with an absolute path.
const DIR_OPTS: [&str; 6] = [
    "-I",
    "-isystem-after",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
];
/// Other path options, given apart or attached; their path made absolute.
const PATH_OPTS: [&str; 7] = [
    "--sysroot",
    "-resource-dir",
    "-isysroot",
    "-ivfsoverlay",
    "-working-directory",
    "-B",
    "-F",
];
const PATH_ATTACHED: [&str; 10] = [
    "--sysroot=",
    "-resource-dir=",
    "-fmodule-map-file=",
    "-fmodule-file=",
    "-fprebuilt-module-path=",
    "-working-directory=",
    "-isysroot",
    "-ivfsoverlay",
    "-B",
    "-F",
];
/// Linker modes spelled like `-B<path>`.
const LINKER_B: [&str; 4] = [
    "-Bstatic",
    "-Bdynamic",
    "-Bsymbolic",
    "-Bsymbolic-functions",
];
/// Options that change no declaration, macro or diagnostic setting libclang sees.
const NOISE: [&str; 12] = [
    "-pipe",
    "-Qunused-arguments",
    "-fcolor-diagnostics",
    "-fno-color-diagnostics",
    "-fdiagnostics-color",
    "-fdiagnostics-show-option",
    "-fno-diagnostics-show-option",
    "-ffunction-sections",
    "-fdata-sections",
    "-fomit-frame-pointer",
    "-save-temps",
    "-ftime-trace",
];

/// Options whose file, forwarded past the driver, may also be in a search folder.
const FORWARDED_FILE_OPTS: [&str; 2] = ["-include", "-imacros"];
/// Path options that only the frontend takes as two words.
const FORWARDED_PATH_OPTS: [&str; 2] = ["-include-pch", "-fmodule-map-file"];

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
    clang_args_keep(unit, force_cpp, false)
}

fn clang_args_keep(unit: &Unit, force_cpp: bool, symlinks_keep: bool) -> Vec<String> {
    let front = frontend_args(unit);
    let c_mode = is_c(&unit.file, &front)
        && !(is_c_source(&unit.file)
            && !has_explicit_lang(&front)
            && (is_cpp_driver(&unit.args) || force_cpp));
    let env_cwd = std::env::current_dir().unwrap_or_else(|_| unit.dir.clone());
    let mut fixed =
        absolute_paths_with(&front, &unit.dir, &env_cwd, c_mode, symlinks_keep, |name| {
            std::env::var(name).ok()
        });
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
    // The MSVC STL of VS 18 (14.52+) stops with STL1000 under a Clang older than it expects; let
    // C++ units for the MSVC ABI through unless the command defines or undefines the macro itself.
    if !is_c(&unit.file, &fixed)
        && targets_msvc(&fixed, cfg!(windows))
        && !defines_or_undefs(&fixed, STL_MISMATCH)
    {
        fixed.push(format!("-D{STL_MISMATCH}"));
    }
    fixed
}

const STL_MISMATCH: &str = "_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH";

/// Whether clang targets the MSVC ABI: the last driver `-target`/`--target=` triple decides, else
/// the host. A `windows` or `win32` triple means MSVC unless it names another environment.
fn targets_msvc(args: &[String], windows_host: bool) -> bool {
    let mut triple = None;
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if a == "-target" {
            triple = it.next().or(triple);
        } else if let Some(t) = a.strip_prefix("--target=") {
            triple = Some(t);
        } else if TAKES_VALUE.contains(&a) || DIR_OPTS.contains(&a) || PATH_OPTS.contains(&a) {
            it.next();
        }
    }
    let Some(triple) = triple.map(str::to_ascii_lowercase) else {
        return windows_host;
    };
    let any = |f: fn(&str) -> bool| triple.split('-').any(f);
    if any(|p| p == "msvc") {
        return true;
    }
    if any(|p| {
        matches!(p, "cygnus" | "itanium" | "macho" | "elf" | "musl")
            || p.starts_with("gnu")
            || p.starts_with("mingw")
    }) {
        return false;
    }
    any(|p| matches!(p, "windows" | "win32"))
}

/// Whether `args` define or undefine the macro `name` (`-D`, `-U`, also through `-Xclang`).
fn defines_or_undefs(args: &[String], name: &str) -> bool {
    let named = |v: &str| v.split_once('=').map_or(v, |(n, _)| n) == name;
    let mut it = args.iter().map(String::as_str);
    let mut next = move || match it.next()? {
        "-Xclang" => it.next(),
        a => Some(a),
    };
    while let Some(a) = next() {
        let value = match a {
            "-D" | "-U" => next(),
            _ if TAKES_VALUE.contains(&a) || DIR_OPTS.contains(&a) || PATH_OPTS.contains(&a) => {
                next();
                None
            }
            _ => a.strip_prefix("-D").or_else(|| a.strip_prefix("-U")),
        };
        if value.is_some_and(named) {
            return true;
        }
    }
    false
}

/// Stray positional non-flag arguments in `unit` after skipping the compiler, known option
/// operands (`TAKES_VALUE`, `DIR_OPTS`, `PATH_OPTS`, `output_option`), noise flags, and
/// `unit.file` itself — used by `cdb audit` to flag extra objects/archives/split args accurately.
#[allow(dead_code)]
pub(crate) fn extra_positionals_for_audit(unit: &Unit) -> Vec<String> {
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
            "-c" | "--" => {}
            f if TAKES_VALUE.contains(&f) || DIR_OPTS.contains(&f) || PATH_OPTS.contains(&f) => {
                let _ = it.next();
            }
            f if NOISE.contains(&f) || f.starts_with("-fdiagnostics-color=") => {}
            _ if !a.starts_with('-') && same_file(a) => {}
            f => match crate::compdb::output_option(f) {
                Output::No(_) if !a.starts_with('-') => out.push(a.clone()),
                Output::No(_) | Output::Alone => {}
                Output::WithNext => {
                    let _ = it.next();
                }
            },
        }
    }
    out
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
            "-c" | "--" => {}
            f if TAKES_VALUE.contains(&f) || DIR_OPTS.contains(&f) || PATH_OPTS.contains(&f) => {
                out.push(a.clone());
                out.extend(it.next().cloned());
            }
            f if NOISE.contains(&f) || f.starts_with("-fdiagnostics-color=") => {}
            _ if !a.starts_with('-') && same_file(a) => {}
            f => match crate::compdb::output_option(f) {
                Output::No(f) => out.push(f.into_owned()),
                Output::Alone => {}
                Output::WithNext => drop(it.next()),
            },
        }
    }
    out
}

/// One header-search tier in Clang's driver->cc1 order: direct driver flags first, then
/// `-Wp,`/`-Xpreprocessor`, then `-Xclang`.
#[derive(Default)]
struct TierDirs {
    direct: Vec<String>,
    preprocessor: Vec<String>,
    frontend: Vec<String>,
}

impl TierDirs {
    fn iter(&self) -> impl Iterator<Item = &str> {
        self.direct
            .iter()
            .chain(&self.preprocessor)
            .chain(&self.frontend)
            .map(String::as_str)
    }
}

/// Search directories extracted from a unit's flags and environment in Clang's exact lookup order:
/// `-iquote` (direct -> `-Wp,`/`-Xpreprocessor` -> `-Xclang`),
/// `-I` (direct -> `-Wp,`/`-Xpreprocessor` -> `-Xclang`) -> `CPATH`,
/// `-isystem` (direct -> `-Wp,`/`-Xpreprocessor` -> `-Xclang`) -> `C_INCLUDE_PATH`/`CPLUS_INCLUDE_PATH`,
/// `-isystem-after`/`-idirafter` (direct -> `-Wp,`/`-Xpreprocessor` -> `-Xclang`).
#[derive(Default)]
struct ExplicitSearchDirs {
    iquote: TierDirs,
    include: TierDirs,
    cpath: Vec<String>,
    isystem: TierDirs,
    lang_env: Vec<String>,
    after: TierDirs,
}

impl ExplicitSearchDirs {
    fn push(&mut self, channel: u8, flag: &str, raw: &str, abs: &impl Fn(&str) -> String) {
        if raw.is_empty() || raw == "-" || raw.starts_with('=') {
            return;
        }
        let dir = abs(raw);
        let tier = match flag {
            "-iquote" => &mut self.iquote,
            "-I" => &mut self.include,
            "-isystem" => &mut self.isystem,
            "-isystem-after" | "-idirafter" => &mut self.after,
            _ => return,
        };
        match channel {
            0 => tier.direct.push(dir),
            1 => tier.preprocessor.push(dir),
            _ => tier.frontend.push(dir),
        }
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        self.iquote
            .iter()
            .chain(self.include.iter())
            .chain(self.cpath.iter().map(String::as_str))
            .chain(self.isystem.iter())
            .chain(self.lang_env.iter().map(String::as_str))
            .chain(self.after.iter())
    }
}

/// Collects explicit and environment search directories in Clang's effective lookup order.
fn collect_search_dirs(
    args: &[String],
    abs: &impl Fn(&str) -> String,
    env_cwd: &Path,
    c_mode: bool,
    symlinks_keep: bool,
    get_env: &impl Fn(&str) -> Option<String>,
) -> ExplicitSearchDirs {
    const SEARCH_FLAGS: [&str; 5] = ["-iquote", "-I", "-isystem-after", "-isystem", "-idirafter"];
    enum Pending {
        None,
        Search(&'static str),
        Skip,
    }
    let mut dirs = ExplicitSearchDirs::default();
    let observe =
        |dirs: &mut ExplicitSearchDirs, channel: u8, word: &str, pending: &mut Pending| {
            match std::mem::replace(pending, Pending::None) {
                Pending::None => {}
                Pending::Search(flag) => {
                    dirs.push(channel, flag, word, abs);
                    return;
                }
                Pending::Skip => return,
            }
            if let Some(&flag) = SEARCH_FLAGS.iter().find(|&&f| f == word) {
                *pending = Pending::Search(flag);
                return;
            }
            if FORWARDED_FILE_OPTS.contains(&word)
                || FORWARDED_PATH_OPTS.contains(&word)
                || PATH_OPTS.contains(&word)
                || TAKES_VALUE.contains(&word)
            {
                *pending = Pending::Skip;
                return;
            }
            if let Some((flag, p)) = attached(word, &SEARCH_FLAGS) {
                dirs.push(channel, flag, p, abs);
            }
        };
    let (mut to_frontend, mut to_preprocessor) = (Pending::None, Pending::None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let f = a.as_str();
        match f {
            "-Xclang" => {
                if let Some(word) = it.next() {
                    observe(&mut dirs, 2, word, &mut to_frontend);
                }
            }
            "-Xpreprocessor" => {
                if let Some(word) = it.next() {
                    observe(&mut dirs, 1, word, &mut to_preprocessor);
                }
            }
            _ if f.starts_with("-Wp,") => {
                for word in f["-Wp,".len()..].split(',') {
                    observe(&mut dirs, 1, word, &mut to_preprocessor);
                }
            }
            _ if TAKES_VALUE.contains(&f) => {
                let _ = it.next();
            }
            _ if SEARCH_FLAGS.contains(&f) => {
                if let Some(p) = it.next() {
                    dirs.push(0, f, p, abs);
                }
            }
            _ if PATH_OPTS.contains(&f) || f == "-include" => {
                let _ = it.next();
            }
            _ => {
                if let Some((flag, p)) = attached(f, &SEARCH_FLAGS) {
                    dirs.push(0, flag, p, abs);
                }
            }
        }
    }
    let collect_env = |name: &str| -> Vec<String> {
        let Some(list) = get_env(name).filter(|l| !l.is_empty()) else {
            return Vec::new();
        };
        std::env::split_paths(&list)
            .map(|d| {
                let s = d.to_string_lossy();
                if s.is_empty() {
                    crate::paths::normalize_path(env_cwd, symlinks_keep)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    absolute_in(env_cwd, &s, symlinks_keep)
                }
            })
            .collect()
    };
    let no_std_inc = args
        .iter()
        .any(|a| a == "-nostdinc" || a == "-nostdlibinc" || (!c_mode && a == "-nostdinc++"));
    dirs.cpath = collect_env("CPATH");
    dirs.lang_env = if no_std_inc {
        Vec::new()
    } else {
        collect_env(if c_mode {
            "C_INCLUDE_PATH"
        } else {
            "CPLUS_INCLUDE_PATH"
        })
    };
    dirs
}

/// `args` with the paths of their path options absolute against `dir`; the search folders as
/// two arguments each. What goes past the driver (`-Xclang`, `-Xpreprocessor`, `-Wp,`) still does.
#[cfg(test)]
fn absolute_paths(args: &[String], dir: &Path, symlinks_keep: bool) -> Vec<String> {
    absolute_paths_with(args, dir, dir, false, symlinks_keep, |_| None)
}

fn absolute_paths_with(
    args: &[String],
    dir: &Path,
    env_cwd: &Path,
    c_mode: bool,
    symlinks_keep: bool,
    get_env: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let abs = |p: &str| absolute_in(dir, p, symlinks_keep);
    let search_dirs = collect_search_dirs(args, &abs, env_cwd, c_mode, symlinks_keep, &get_env);
    // clang looks for `-imacros` / forwarded `-include` in the command's folder first, then in
    // search folders (direct -> forwarded -> env) in Clang's exact order. If still not found, an
    // unrelated file of the same name in the CLI process's working directory must NOT shadow it.
    let macros_file = |p: &str| {
        if Path::new(p).is_absolute() {
            return Some(abs(p));
        }
        let first = abs(p);
        if Path::new(&first).is_file() {
            return Some(first);
        }
        if let Some(found) = search_dirs
            .iter()
            .map(|d| absolute_in(Path::new(d), p, symlinks_keep))
            .find(|cand| Path::new(cand).is_file())
        {
            return Some(found);
        }
        // A14: prevent libclang from silently reading an unrelated file in the CLI/worker CWD.
        let in_proc_cwd = absolute_in(env_cwd, p, symlinks_keep);
        (in_proc_cwd != first && Path::new(&in_proc_cwd).is_file()).then_some(first)
    };
    let attached_path = |f: &str| {
        let (flag, p) = attached(f, &PATH_ATTACHED).filter(|_| !LINKER_B.contains(&f))?;
        // `-fmodule-file=` may have a name first: `name=path`
        let named = p.split_once('=').filter(|_| flag == "-fmodule-file=");
        Some(match named {
            Some((name, p)) => format!("{flag}{name}={}", abs(p)),
            None => format!("{flag}{}", abs(p)),
        })
    };
    let forwarded = |word: &str, next: &mut Forwarded| {
        // clang reads a first `=` as the sysroot or as part of the name
        let folder = |p: &str| match p {
            "" => String::new(),
            p if p.starts_with('=') => p.to_owned(),
            p => abs(p),
        };
        let file = |p: &str| macros_file(p).unwrap_or_else(|| p.to_owned());
        match std::mem::take(next) {
            Forwarded::Option => {}
            Forwarded::File => return file(word),
            Forwarded::Path => return folder(word),
            Forwarded::Value => return word.to_owned(),
        }
        *next = if FORWARDED_FILE_OPTS.contains(&word) {
            Forwarded::File
        } else if DIR_OPTS.contains(&word)
            || PATH_OPTS.contains(&word)
            || FORWARDED_PATH_OPTS.contains(&word)
        {
            Forwarded::Path
        } else if TAKES_VALUE.contains(&word) {
            Forwarded::Value
        } else {
            Forwarded::Option
        };
        if *next != Forwarded::Option || word.starts_with("-include-pch") {
            return word.to_owned();
        }
        if let Some((flag, p)) = attached(word, &FORWARDED_FILE_OPTS) {
            let (eq, p) = p.strip_prefix('=').map_or(("", p), |p| ("=", p));
            return format!("{flag}{eq}{}", file(p));
        }
        if let Some((flag, p)) = attached(word, &DIR_OPTS) {
            return format!("{flag}{}", folder(p));
        }
        attached_path(word).unwrap_or_else(|| word.to_owned())
    };
    // an option and its value are forwarded one by one, in two lists
    let (mut to_frontend, mut to_preprocessor) = (Forwarded::Option, Forwarded::Option);
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let f = a.as_str();
        let list = match f {
            "-Xclang" => Some(&mut to_frontend),
            "-Xpreprocessor" => Some(&mut to_preprocessor),
            _ => None,
        };
        if let Some(next) = list {
            out.push(a.clone());
            out.extend(it.next().map(|word| forwarded(word, next)));
            continue;
        }
        if let Some(words) = f.strip_prefix("-Wp,") {
            let words = words.split(',').map(|w| forwarded(w, &mut to_preprocessor));
            let words: Vec<String> = words.collect();
            // a folder with a comma in its name would be two words
            if words.iter().any(|w| w.contains(',')) {
                out.extend(words.into_iter().flat_map(|w| ["-Xpreprocessor".into(), w]));
            } else {
                out.push(format!("-Wp,{}", words.join(",")));
            }
            continue;
        }
        if let Some(p) = f.strip_prefix("-imacros") {
            out.push("-imacros".into());
            let p = Some(p).filter(|p| !p.is_empty());
            let p = p.or_else(|| it.next().map(String::as_str));
            out.extend(p.map(|p| macros_file(p).unwrap_or_else(|| p.to_owned())));
            continue;
        }
        if f == "-include-pch" {
            out.push(a.clone());
            out.extend(it.next().map(|p| abs(p)));
            continue;
        }
        if !f.starts_with("-include-pch")
            && let Some((flag, p)) = attached(f, &DIR_OPTS)
        {
            out.extend([flag.to_owned(), abs(p)]);
            continue;
        }
        out.push(attached_path(f).unwrap_or_else(|| a.clone()));
        if TAKES_VALUE.contains(&f) {
            out.extend(it.next().cloned());
        } else if DIR_OPTS.contains(&f) || PATH_OPTS.contains(&f) {
            out.extend(it.next().map(|p| abs(p)));
        }
    }
    out
}

/// What the next word forwarded past the driver is.
#[derive(Default, PartialEq)]
enum Forwarded {
    #[default]
    Option,
    /// a file looked for in the folder of the command, then in the search folders
    File,
    Path,
    /// no path
    Value,
}

/// The first of `flags` that `arg` starts with, and the value after it; none when `arg` is one of
/// them (`-isystem-after` is not `-isystem` of `-after`).
fn attached<'a>(arg: &'a str, flags: &[&'static str]) -> Option<(&'static str, &'a str)> {
    if flags.contains(&arg) {
        return None;
    }
    flags
        .iter()
        .find_map(|f| Some((*f, arg.strip_prefix(f).filter(|p| !p.is_empty())?)))
}

/// Stable clang arguments for `unit` under `scope` (shared by libclang, IR, PCH, and cache keys).
/// Excludes transient `-ivfsoverlay` temp paths.
pub fn clang_args_for_scope(unit: &Unit, scope: &Scope) -> Vec<String> {
    let mut args = clang_args_keep(unit, scope.force_cpp, scope.symlinks_keep);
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
    Clang::new().map_or(true, |clang| needs_resource_dir(&clang, sample, force_cpp))
}

/// [`probe_needs_resource_dir`] with libclang loaded.
pub(crate) fn needs_resource_dir(clang: &Clang, sample: &Unit, force_cpp: bool) -> bool {
    let raw = clang_args_inner(sample, force_cpp);
    let mut args = Vec::with_capacity(raw.len());
    let mut it = raw.into_iter();
    while let Some(a) = it.next() {
        if matches!(a.as_str(), "-Xclang" | "-Xpreprocessor") {
            // its value alone would be left without what it is the value of
            args.push(a);
            args.extend(it.next());
        } else if matches!(a.as_str(), "-include" | "-imacros" | "-include-pch") {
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
    // in memory alone: `cache inspect` writes nothing
    let probe = sample.dir.join(format!("atlas-resource-probe.{ext}"));
    let text = "#include <stddef.h>\n#include <stdarg.h>\n";
    let index = Index::new(clang, false, false);
    let parsed = index
        .parser(&probe)
        .arguments(&args)
        .unsaved(&[clang::Unsaved::new(&probe, text)])
        .keep_going(true)
        .parse();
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
    let rewrite = |raw: &str| -> Option<String> {
        let norm = scope.normalize(Path::new(raw));
        crate::paths::relative_to(&scope.root, &norm)?;
        Some(norm.to_string_lossy().replace('\\', "/"))
    };
    let mut i = 0;
    while i < args.len() {
        if DIR_OPTS.contains(&args[i].as_str()) && i + 1 < args.len() {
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

pub(crate) fn probe_vfs_cxx_tail(clang: &Clang, sample: &Unit, scope: &Scope) -> Vec<String> {
    let index = Index::new(clang, false, false);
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
    absolute_in(dir, p, true)
}

/// Like [`absolute`], collapsing `name/..` pairs only when no folder before a `..` is a symlink.
pub(crate) fn absolute_resolving_links(dir: &Path, p: &str) -> String {
    absolute_in(dir, p, false)
}

/// `p` against `dir`, without `.` folders and, unless `symlinks_keep`, without `name/..` pairs
/// when no folder before a `..` is a symlink (`link/..` is the parent of the link's target).
fn absolute_in(dir: &Path, p: &str, symlinks_keep: bool) -> String {
    let path = Path::new(p);
    if !p.split(['/', '\\']).any(|s| s == "." || s == "..") {
        return if path.is_absolute() {
            p.to_string()
        } else {
            dir.join(path).to_string_lossy().into_owned()
        };
    }
    let joined = dir.join(path);
    let parts: Vec<_> = joined.components().collect();
    let last_up = parts.iter().rposition(|c| *c == Component::ParentDir);
    let linked = |n: usize| (1..=n).any(|k| is_symlink(&parts[..k].iter().collect::<PathBuf>()));
    let collapsed = match last_up {
        Some(n) if symlinks_keep || linked(n) => parts
            .iter()
            .filter(|c| **c != Component::CurDir)
            .collect::<PathBuf>(),
        _ => crate::paths::lexical(&joined),
    };
    collapsed.to_string_lossy().into_owned()
}

fn is_symlink(p: &Path) -> bool {
    static SEEN: OnceLock<RwLock<HashMap<PathBuf, bool>>> = OnceLock::new();
    let seen = SEEN.get_or_init(RwLock::default);
    if let Some(&link) = seen.read().unwrap().get(p) {
        return link;
    }
    let link = std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    seen.write().unwrap().insert(p.to_owned(), link);
    link
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(dir: &Path, args: &[&str]) -> Unit {
        Unit {
            file: dir.join("a.cc"),
            dir: dir.to_path_buf(),
            args: args.iter().map(|a| a.to_string()).collect(),
            outputs: vec![],
        }
    }

    #[test]
    fn only_listed_noise_flags_are_dropped() {
        let dir = std::env::temp_dir();
        let u = unit(
            &dir,
            &[
                "clang++",
                "-pipe",
                "-fdiagnostics-color=always",
                "-Xclang",
                "-fcolor-diagnostics",
                "-Wno-deprecated",
                "-gmodules",
                "-O2",
                "-fPIC",
                "-ffunction-sections",
                "-mllvm",
                "-ftime-trace",
                "-c",
                "a.cc",
            ],
        );
        assert_eq!(
            frontend_args(&u),
            [
                "-Xclang",
                "-fcolor-diagnostics",
                "-Wno-deprecated",
                "-gmodules",
                "-O2",
                "-fPIC",
                "-mllvm",
                "-ftime-trace",
            ]
        );
    }

    #[test]
    fn path_options_become_absolute() {
        let dir = crate::paths::canonical(&std::env::temp_dir());
        let at = |p: &str| dir.join(p).to_string_lossy().into_owned();
        let abs = at("abs");
        let attached_abs = format!("-I{abs}");
        let u = unit(
            &dir,
            &[
                "clang++",
                "-Iinc",
                &attached_abs,
                "-Bstatic",
                "--sysroot=rel",
                "-B",
                "tools",
                "-Ffw",
                "-isysroot",
                "sdk",
                "-Xclang",
                "-Irel",
            ],
        );
        assert_eq!(
            absolute_paths(&frontend_args(&u), &dir, false),
            [
                "-I".into(),
                at("inc"),
                "-I".into(),
                abs,
                "-Bstatic".into(),
                format!("--sysroot={}", at("rel")),
                "-B".into(),
                at("tools"),
                format!("-F{}", at("fw")),
                "-isysroot".into(),
                at("sdk"),
                "-Xclang".into(),
                format!("-I{}", at("rel")),
            ]
        );
    }

    /// A bare file name too: the process that parses is in another folder.
    #[test]
    fn files_named_by_an_option_are_those_of_the_commands_folder() {
        let dir = crate::paths::canonical(&std::env::temp_dir())
            .join(format!("atlas-args-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.h"), "").unwrap();
        let at = |p: &str| dir.join(p).to_string_lossy().into_owned();
        for (args, want) in [
            (
                &["-imacros", "config.h"][..],
                vec!["-imacros".into(), at("config.h")],
            ),
            (
                &["-imacrosconfig.h"],
                vec!["-imacros".into(), at("config.h")],
            ),
            // one that a search folder may have
            (
                &["-imacros", "other.h"],
                vec!["-imacros".into(), "other.h".into()],
            ),
            (&["-include", "foo.h"], vec!["-include".into(), at("foo.h")]),
            (
                &["-include-pch", "a.pch"],
                vec!["-include-pch".into(), at("a.pch")],
            ),
            (&["-iquote", "inc"], vec!["-iquote".into(), at("inc")]),
            (
                &["-fmodule-map-file=module.modulemap"],
                vec![format!("-fmodule-map-file={}", at("module.modulemap"))],
            ),
            (
                &["-fmodule-file=m.pcm", "-fmodule-file=n=n.pcm"],
                vec![
                    format!("-fmodule-file={}", at("m.pcm")),
                    format!("-fmodule-file=n={}", at("n.pcm")),
                ],
            ),
        ] {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            assert_eq!(absolute_paths(&args, &dir, false), want, "{args:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Past the driver too, each word still forwarded as it was.
    #[test]
    fn forwarded_paths_are_those_of_the_commands_folder() {
        let root = crate::paths::canonical(&std::env::temp_dir())
            .join(format!("atlas-args-forwarded-{}", std::process::id()));
        for folder in ["plain", "with,comma"] {
            let dir = root.join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.h"), "").unwrap();
            let at = |p: &str| dir.join(p).to_string_lossy().into_owned();
            // `@` stands before a path of the folder
            for (args, want) in [
                ("-Wp,-imacros,config.h", "-Wp,-imacros,@config.h"),
                ("-Wp,-include,config.h", "-Wp,-include,@config.h"),
                ("-Wp,-imacrosconfig.h", "-Wp,-imacros@config.h"),
                ("-Wp,-imacros=config.h", "-Wp,-imacros=@config.h"),
                ("-Wp,-imacros -Wp,config.h", "-Wp,-imacros -Wp,@config.h"),
                ("-Wp,-I,inc,-DA=b/c", "-Wp,-I,@inc,-DA=b/c"),
                ("-Wp,-isystem,inc", "-Wp,-isystem,@inc"),
                ("-Wp,-iquote,inc,-Iinc", "-Wp,-iquote,@inc,-I@inc"),
                // one that a search folder may have, a macro, and the sysroot's
                ("-Wp,-imacros,other.h", "-Wp,-imacros,other.h"),
                ("-Wp,-include,other.h", "-Wp,-include,other.h"),
                ("-Wp,-D,-Iinc,-I=inc", "-Wp,-D,-Iinc,-I=inc"),
                (
                    "-Xclang -imacros -Xclang config.h",
                    "-Xclang -imacros -Xclang @config.h",
                ),
                (
                    "-Xclang -include -Wp,-D,X -Xclang config.h",
                    "-Xclang -include -Wp,-D,X -Xclang @config.h",
                ),
                (
                    "-Xclang -include-pch -Xclang foo.pch",
                    "-Xclang -include-pch -Xclang @foo.pch",
                ),
                (
                    "-Xclang -fmodule-map-file=m.map -Xclang -fmodule-file=n=n.pcm",
                    "-Xclang -fmodule-map-file=@m.map -Xclang -fmodule-file=n=@n.pcm",
                ),
                (
                    "-Xclang -fmodule-map-file -Xclang m.map",
                    "-Xclang -fmodule-map-file -Xclang @m.map",
                ),
                (
                    "-Xpreprocessor -I -Xpreprocessor inc",
                    "-Xpreprocessor -I -Xpreprocessor @inc",
                ),
            ] {
                let args: Vec<String> = args.split(' ').map(String::from).collect();
                let want = want.split(' ').flat_map(|w| {
                    let whole = w.replace('@', &at(""));
                    match w.strip_prefix("-Wp,") {
                        Some(list) if whole.matches(',').count() > w.matches(',').count() => list
                            .split(',')
                            .flat_map(|w| ["-Xpreprocessor".into(), w.replace('@', &at(""))])
                            .collect(),
                        _ => vec![whole],
                    }
                });
                let want: Vec<String> = want.collect();
                let got = absolute_paths(&args, &dir, false);
                assert_eq!(got, want);
                assert_eq!(absolute_paths(&got, &dir, false), want);
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn dot_dot_collapses_unless_a_symlink_precedes_it() {
        let root = crate::paths::canonical(&std::env::temp_dir())
            .join(format!("atlas-args-{}", std::process::id()));
        let real = root.join("real").join("sub");
        std::fs::create_dir_all(&real).unwrap();
        let got = |p: &str, keep: bool| PathBuf::from(absolute_in(&root, p, keep));
        assert_eq!(
            got("real/./sub/../inc", false),
            root.join("real").join("inc")
        );
        assert_eq!(
            got("real/./sub/../inc", true),
            root.join("real").join("sub").join("..").join("inc")
        );
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&real, root.join("link"));
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&real, root.join("link"));
        if linked.is_ok() {
            assert_eq!(
                got("link/../inc", false),
                root.join("link").join("..").join("inc")
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn output_options_are_dropped_from_the_frontend_args() {
        let dir = std::env::temp_dir();
        let u = unit(
            &dir,
            &[
                "cc",
                "-Wp,-MD,obj/a.d,-D_FORTIFY_SOURCE=2",
                "-MFobj/a.d",
                "-MT",
                "a.o",
                "-fparse-all-comments",
                "-c",
                "a.cc",
            ],
        );
        assert_eq!(
            frontend_args(&u),
            ["-Wp,-D_FORTIFY_SOURCE=2", "-fparse-all-comments"]
        );
    }

    #[test]
    fn isystem_after_and_the_object_name_are_options_of_their_own() {
        let dir = crate::paths::canonical(&std::env::temp_dir());
        let u = unit(
            &dir,
            &[
                "clang++",
                "-isystem-after",
                "inc",
                "-isystem-afterinc",
                "-isysteminc",
                "-object-file-name=test.o",
                "-otest.o",
                "-c",
                "a.cc",
            ],
        );
        let inc = dir.join("inc").to_string_lossy().into_owned();
        let want = [
            "-isystem-after",
            &inc,
            "-isystem-after",
            &inc,
            "-isystem",
            &inc,
            "-object-file-name=test.o",
        ];
        assert_eq!(clang_args(&u)[..want.len()], want);
        let named = ["cc", "-object-file-name=x.o", "-o", "a.o"].map(String::from);
        let output = |n: usize| crate::compdb::extract_output(None, &named[..n]);
        assert_eq!((output(2), output(4)), (None, Some("a.o".into())));
    }

    #[test]
    fn root_and_unc_search_folders_stay_as_written() {
        let root = if cfg!(windows) {
            r"\\server\share\include"
        } else {
            "/"
        };
        let args = absolute_paths(&[format!("-I{root}")], &std::env::temp_dir(), false);
        assert_eq!(args, ["-I", root]);
    }

    #[test]
    fn msvc_target_is_the_last_driver_triple_else_the_host() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (msvc, linux) = ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu");
        for host in [false, true] {
            assert_eq!(targets_msvc(&[], host), host);
            for triple in [
                msvc,
                "aarch64-pc-windows-msvc",
                "x86_64-pc-windows",
                "x86_64-windows",
                "x86_64-pc-win32",
            ] {
                assert!(targets_msvc(&args(&["-target", triple]), host), "{triple}");
                assert!(
                    targets_msvc(&[format!("--target={triple}")], host),
                    "{triple}"
                );
            }
            for triple in [linux, "x86_64-w64-mingw32", "x86_64-pc-windows-gnu"] {
                assert!(!targets_msvc(&args(&["-target", triple]), host), "{triple}");
            }
            assert!(!targets_msvc(
                &args(&["-target", msvc, "-target", linux]),
                host
            ));
            assert!(targets_msvc(
                &args(&["-target", linux, "-target", msvc]),
                host
            ));
            for triple in [msvc, linux] {
                let imacros = args(&["-imacros", "-target", triple]);
                let xclang = args(&["-Xclang", "-target", "-Xclang", triple]);
                assert_eq!(targets_msvc(&imacros, host), host, "{triple}");
                assert_eq!(targets_msvc(&xclang, host), host, "{triple}");
            }
        }
    }

    #[test]
    fn macros_files_resolve_from_explicit_search_dirs_in_clang_order() {
        let root = crate::paths::canonical(&std::env::temp_dir())
            .join(format!("atlas-args-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["q", "inc", "sys", "after", "fake"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("inc/cfg.h"), "#define N 1\n").unwrap();
        std::fs::write(root.join("sys/cfg.h"), "#define N 2\n").unwrap();
        std::fs::write(root.join("q/qcfg.h"), "#define Q 1\n").unwrap();
        std::fs::write(root.join("after/acfg.h"), "#define A 1\n").unwrap();
        std::fs::write(root.join("fake/only_fake.h"), "#define F 1\n").unwrap();
        let at = |p: &str| root.join(p).to_string_lossy().into_owned();
        let at2 = |d: &str, f: &str| root.join(d).join(f).to_string_lossy().into_owned();
        let args = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Forwarded `-Wp,-I,inc` resolves `-Wp,-imacros,cfg.h` (even when `-I` appears after)
        assert_eq!(
            absolute_paths(&args(&["-Wp,-imacros,cfg.h", "-Wp,-I,inc"]), &root, false),
            vec![
                format!("-Wp,-imacros,{}", at2("inc", "cfg.h")),
                format!("-Wp,-I,{}", at("inc")),
            ]
        );
        // `-I` wins over `-isystem` regardless of flag order; `-iquote` and `-idirafter` work too
        assert_eq!(
            absolute_paths(
                &args(&[
                    "-isystem",
                    "sys",
                    "-Iinc",
                    "-iquote",
                    "q",
                    "-idirafter",
                    "after",
                    "-Xclang",
                    "-imacros",
                    "-Xclang",
                    "cfg.h",
                    "-Xclang",
                    "-include",
                    "-Xclang",
                    "qcfg.h",
                    "-imacros",
                    "acfg.h",
                ]),
                &root,
                false,
            ),
            vec![
                "-isystem".into(),
                at("sys"),
                "-I".into(),
                at("inc"),
                "-iquote".into(),
                at("q"),
                "-idirafter".into(),
                at("after"),
                "-Xclang".into(),
                "-imacros".into(),
                "-Xclang".into(),
                at2("inc", "cfg.h"),
                "-Xclang".into(),
                "-include".into(),
                "-Xclang".into(),
                at2("q", "qcfg.h"),
                "-imacros".into(),
                at2("after", "acfg.h"),
            ]
        );
        // `-Wp,-D,-Ifake` is a macro argument, NOT a search directory
        assert_eq!(
            absolute_paths(
                &args(&["-Wp,-D,-Ifake", "-Wp,-imacros,only_fake.h"]),
                &root,
                false,
            ),
            vec!["-Wp,-D,-Ifake", "-Wp,-imacros,only_fake.h"]
        );
        // A26: direct `-I` beats forwarded `-Wp,-I` / `-Xclang -I`; CPATH beats `-isystem`
        for d in ["first", "second", "env_cpath", "poison_cwd"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("first/conflict.h"), "#error first\n").unwrap();
        std::fs::write(root.join("second/conflict.h"), "#define OK 1\n").unwrap();
        std::fs::write(root.join("env_cpath/cfg.h"), "#define ENV 1\n").unwrap();
        std::fs::write(root.join("poison_cwd/missing.h"), "#error poison\n").unwrap();
        assert_eq!(
            absolute_paths_with(
                &args(&["-Wp,-I,first", "-Isecond", "-Wp,-imacros,conflict.h"]),
                &root,
                &root,
                true,
                false,
                |_| None,
            ),
            vec![
                format!("-Wp,-I,{}", at("first")),
                "-I".into(),
                at("second"),
                format!("-Wp,-imacros,{}", at2("second", "conflict.h")),
            ]
        );
        assert_eq!(
            absolute_paths_with(
                &args(&["-isystem", "sys", "-Wp,-imacros,cfg.h"]),
                &root,
                &root,
                true,
                false,
                |n| (n == "CPATH").then(|| "env_cpath".into()),
            ),
            vec![
                "-isystem".into(),
                at("sys"),
                format!("-Wp,-imacros,{}", at2("env_cpath", "cfg.h")),
            ]
        );
        // A14: unresolved header shadowed only in process CWD is pinned to unit.dir (nonexistent)
        assert_eq!(
            absolute_paths_with(
                &args(&["-Wp,-imacros,missing.h"]),
                &root,
                &root.join("poison_cwd"),
                true,
                false,
                |_| None,
            ),
            vec![format!("-Wp,-imacros,{}", at("missing.h"))]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
