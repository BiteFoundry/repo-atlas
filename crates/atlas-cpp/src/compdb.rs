//! Compile commands and targets: `compile_commands.json` found or made by a CMake configure, and
//! the targets of CMake's File API (codemodel v2).
use crate::parse::Unit;
use anyhow::{Context, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Where the compile commands came from, for the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// a file given (`--compile-commands`, atlas.toml) or found in the repository
    File(PathBuf),
    /// made by `cmake` configuring into this build folder
    Cmake(PathBuf),
}

impl Source {
    pub fn path(&self) -> &Path {
        match self {
            Self::File(p) | Self::Cmake(p) => p,
        }
    }
}

#[derive(Debug, Deserialize)]
struct Entry {
    directory: PathBuf,
    file: PathBuf,
    #[serde(default)]
    arguments: Option<Vec<String>>,
    #[serde(default)]
    command: Option<String>,
}

/// Splits a `command` string as a POSIX shell would for plain words, quotes and backslashes.
pub fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = s.chars();
    let (mut single, mut double) = (false, false);
    while let Some(c) = chars.next() {
        match c {
            '\'' if !double => {
                single = !single;
                has = true;
            }
            '"' if !single => {
                double = !double;
                has = true;
            }
            '\\' if !single => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has = true;
                }
            }
            c if c.is_whitespace() && !single && !double => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// How a `command` string is split into words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// as a POSIX shell: [`split_command`]
    Gnu,
    /// as Windows programs split their command line: [`split_windows`]
    Windows,
}

/// Prefer the compiler's explicit path dialect. A bare, ambiguous compiler name
/// uses the host convention, as in clang's JSON compilation database.
pub fn command_syntax(command: &str) -> Syntax {
    let compiler = first_word(command);
    if cfg!(windows) && !windows_word(compiler) && posix_quoted_path(command) {
        return Syntax::Gnu;
    }
    compiler_syntax(compiler)
}

/// A standalone single-quoted path, or a single-quoted include directory, is
/// POSIX quoting. Ignore apostrophes inside Windows double-quoted arguments.
fn posix_quoted_path(command: &str) -> bool {
    command.split('"').step_by(2).any(|part| {
        part.split_whitespace().any(|word| {
            let path = word.strip_prefix("-I").unwrap_or(word);
            path.starts_with('\'') && path.contains(['/', '\\'])
        })
    })
}

fn compiler_syntax(compiler: &str) -> Syntax {
    if windows_word(compiler) || (cfg!(windows) && !compiler.starts_with('/')) {
        Syntax::Windows
    } else {
        Syntax::Gnu
    }
}

fn first_word(s: &str) -> &str {
    let s = s.trim_start();
    if let Some(quote @ ('"' | '\'')) = s.chars().next() {
        return s[1..].split(quote).next().unwrap_or("");
    }
    s.split(char::is_whitespace).next().unwrap_or("")
}

fn windows_word(w: &str) -> bool {
    crate::paths::is_windows(w)
        || w.contains('\\')
        || w.to_ascii_lowercase().ends_with(".exe")
        || is_cl(w)
}

/// The compiler's name without folder and `.exe`, lower case.
fn compiler_name(w: &str) -> String {
    let name = w
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(w)
        .to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// `cl` or `clang-cl` (`clang-cl-18`): a compiler that takes MSVC options.
fn is_cl(w: &str) -> bool {
    let n = compiler_name(w);
    n == "cl" || n.starts_with("clang-cl")
}

/// Splits a command line as Windows programs do (the rules of the Microsoft C runtime that clang
/// follows): spaces outside `"…"` separate words, `\` is a plain character except before `"`,
/// `2n` of them before `"` are `n` and the quote opens or closes, `2n + 1` are `n` and a `"`, and
/// `""` inside quotes is a `"`.
pub fn split_windows(s: &str) -> Vec<String> {
    let c: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut has, mut quoted) = (false, false);
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' => {
                let k = c[i..].iter().take_while(|&&x| x == '\\').count();
                if c.get(i + k) == Some(&'"') {
                    cur.extend(std::iter::repeat_n('\\', k / 2));
                    if k % 2 == 1 {
                        cur.push('"');
                        i += k + 1;
                    } else {
                        i += k;
                    }
                } else {
                    cur.extend(std::iter::repeat_n('\\', k));
                    i += k;
                }
                has = true;
            }
            '"' => {
                if quoted && c.get(i + 1) == Some(&'"') {
                    cur.push('"');
                    i += 2;
                } else {
                    quoted = !quoted;
                    i += 1;
                }
                has = true;
            }
            x if x.is_whitespace() && !quoted => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
                i += 1;
            }
            x => {
                cur.push(x);
                has = true;
                i += 1;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// The words of a response file: UTF-8 (with or without a byte order mark) or UTF-16 with its
/// mark, as MSVC tools write them.
fn read_response(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if let Some(b) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_le_bytes(*p))
            .collect();
        return String::from_utf16(&units).ok();
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    String::from_utf8(b.to_vec()).ok()
}

/// The arguments with every `@file` (relative to the command's folder) replaced by the words in
/// it, as compilers do; libclang does not. A response file that is not there (CMake can name one
/// that only the build writes) is left out.
pub fn expand_response_files(args: Vec<String>, dir: &Path, syntax: Syntax) -> Vec<String> {
    fn go(args: Vec<String>, dir: &Path, syntax: Syntax, depth: usize, out: &mut Vec<String>) {
        for (i, a) in args.into_iter().enumerate() {
            let Some(name) = a.strip_prefix('@').filter(|n| i > 0 && !n.is_empty()) else {
                out.push(a);
                continue;
            };
            let p = Path::new(name);
            let p = if p.is_absolute() {
                p.to_path_buf()
            } else {
                dir.join(p)
            };
            let Some(text) = read_response(&p).filter(|_| depth < 8) else {
                continue;
            };
            let words = match syntax {
                Syntax::Gnu => split_command(&text),
                Syntax::Windows => split_windows(&text),
            };
            // a nested `@` in the file is expanded too; its words are never the compiler
            let mut nested = vec![String::new()];
            nested.extend(words);
            let mut inner = Vec::new();
            go(nested, dir, syntax, depth + 1, &mut inner);
            out.extend(inner.into_iter().skip(1));
        }
    }
    let mut out = Vec::with_capacity(args.len());
    go(args, dir, syntax, 0, &mut out);
    out
}

/// Whether the command takes MSVC options: the compiler is `cl` or `clang-cl`, or an argument
/// says `--driver-mode=cl`.
pub fn is_msvc(args: &[String]) -> bool {
    args.first().is_some_and(|c| is_cl(c)) || args.iter().any(|a| a == "--driver-mode=cl")
}

/// An MSVC command (`cl.exe`, `clang-cl`) as the clang options libclang takes, which are the
/// ones the rest of the extractor reads (`-I`, `-D`, `-x`, `-std=`). `file` is the entry's source
/// file, for the language of `/std:`. MSVC options take `/` or `-`.
///
/// - `/I`, `/D` (`#` for `=`), `/U`, `/FI` (`-include`), `/external:I` and `-imsvc` (`-isystem`),
///   `/TC`, `/TP`, `/Tc`, `/Tp` (`-x`), `/std:` (only the one for the file's language), `/EHs`,
///   `/EHa`, `/GX` (exceptions), `/MD`, `/MT` and their `d` forms (the macros clang-cl defines:
///   `_MT`, `_DLL`, `_DEBUG`), `/J` (`-funsigned-char`), `/clang:x` (`x`), `-Xclang x`
/// - the clang options clang-cl also takes (`-f…` and `-m…` without `:`, `--…`, `-std=`,
///   `-isystem`, `-include`, `-iquote`, `-idirafter`, `-target`) stay
/// - the rest (output files, optimisation, warnings, debug information, `/Zc:`, `/permissive-`,
///   `/utf-8`, `/nologo`, `/c`, …) is left out: none of it changes what the code declares, and an
///   option libclang does not know would stop the unit. `/link` ends the compile options
pub fn msvc_to_clang(args: &[String], file: &Path) -> Vec<String> {
    let mut out = vec![args.first().cloned().unwrap_or_default()];
    let (mut cxx_std, mut c_std, mut c_lang) = (None::<String>, None::<String>, None::<bool>);
    let mut exceptions = false;
    let mut it = args.iter().skip(1);
    // the value of an option written `/Xvalue` or `/X value`
    fn value<'a>(rest: &str, it: &mut impl Iterator<Item = &'a String>) -> Option<String> {
        if rest.is_empty() {
            it.next().cloned()
        } else {
            Some(rest.to_string())
        }
    }
    while let Some(a) = it.next() {
        let slash = a.starts_with('/');
        if !(slash || a.starts_with('-')) || (slash && Path::new(a).is_file()) {
            // the source file (on Linux and macOS a `/…` path may also be one)
            out.push(a.clone());
            continue;
        }
        let o = &a[1..];
        let dash = !slash;
        if o == "link" {
            break;
        }
        if o.starts_with("-driver-mode=") {
            continue;
        }
        if let Some(r) = o.strip_prefix("clang:") {
            out.push(r.to_string());
        } else if o == "Xclang" {
            out.push("-Xclang".into());
            out.extend(it.next().cloned());
        } else if let Some(r) = o
            .strip_prefix("external:I")
            .or_else(|| o.strip_prefix("imsvc"))
            .or_else(|| o.strip_prefix("isystem").filter(|_| dash))
        {
            if let Some(v) = value(r, &mut it) {
                out.extend(["-isystem".to_string(), v]);
            }
        } else if let Some(r) = o.strip_prefix("FI") {
            if let Some(v) = value(r, &mut it) {
                out.extend(["-include".to_string(), v]);
            }
        } else if let Some(r) = o.strip_prefix('I') {
            if let Some(v) = value(r, &mut it) {
                out.push(format!("-I{v}"));
            }
        } else if let Some(r) = o.strip_prefix('D') {
            if let Some(v) = value(r, &mut it) {
                let v = if v.contains('=') {
                    v
                } else {
                    v.replacen('#', "=", 1)
                };
                out.push(format!("-D{v}"));
            }
        } else if let Some(r) = o.strip_prefix('U') {
            if let Some(v) = value(r, &mut it) {
                out.push(format!("-U{v}"));
            }
        } else if let Some(s) = o.strip_prefix("std:") {
            let s = match s {
                "c++latest" => "c++2c",
                "c++23preview" => "c++23",
                "clatest" => "c2x",
                s => s,
            };
            if s.starts_with("c++") {
                cxx_std = Some(s.into());
            } else {
                c_std = Some(s.into());
            }
        } else if o == "TC" || o == "TP" {
            c_lang = Some(o == "TC");
            out.extend(["-x".to_string(), if o == "TC" { "c" } else { "c++" }.into()]);
        } else if let Some(r) = o.strip_prefix("Tc").or_else(|| o.strip_prefix("Tp")) {
            let c = o.starts_with("Tc");
            c_lang = Some(c);
            out.extend(["-x".to_string(), if c { "c" } else { "c++" }.into()]);
            out.extend(value(r, &mut it));
        } else if (o.starts_with("EH") && !o.ends_with('-') && (o.contains('s') || o.contains('a')))
            || o == "GX"
        {
            exceptions = true;
        } else if matches!(o, "MD" | "MDd" | "MT" | "MTd") {
            out.push("-D_MT".into());
            if o.starts_with("MD") {
                out.push("-D_DLL".into());
            }
            if o.ends_with('d') {
                out.push("-D_DEBUG".into());
            }
        } else if o == "J" {
            out.push("-funsigned-char".into());
        } else if matches!(
            o,
            "Fo:" | "Fe:" | "Fd:" | "Fp:" | "Fa:" | "Fi:" | "Fm:" | "Fr:" | "FR:"
        ) {
            it.next();
        } else if dash
            && (((o.starts_with('f') || o.starts_with('m')) && !o.contains(':'))
                || o.starts_with('-')
                || o.starts_with("std="))
        {
            out.push(a.clone());
        } else if dash && matches!(o, "include" | "iquote" | "idirafter" | "target") {
            out.push(a.clone());
            out.extend(it.next().cloned());
        }
    }
    if exceptions {
        out.extend(["-fexceptions".to_string(), "-fcxx-exceptions".into()]);
    }
    let c = c_lang.unwrap_or_else(|| file.extension().is_some_and(|e| e == "c"));
    if let Some(s) = if c { c_std } else { cxx_std } {
        out.push(format!("-std={s}"));
    }
    out
}

/// `args` with `-isysroot sdk` after the compiler when they name no sysroot: on macOS the
/// compilers find the SDK themselves (`xcrun`), libclang does not.
pub fn with_sysroot(mut args: Vec<String>, sdk: &str) -> Vec<String> {
    let named = args
        .iter()
        .any(|a| a == "-isysroot" || a.starts_with("-isysroot") || a.starts_with("--sysroot"));
    if !named && !args.is_empty() {
        args.splice(1..1, ["-isysroot".to_string(), sdk.to_string()]);
    }
    args
}

/// The macOS SDK: `SDKROOT`, else `xcrun --show-sdk-path`. None elsewhere.
fn macos_sdk() -> Option<String> {
    if crate::libclang::Os::current() != crate::libclang::Os::Macos {
        return None;
    }
    if let Some(s) = std::env::var_os("SDKROOT").and_then(|s| s.into_string().ok())
        && !s.is_empty()
    {
        return Some(s);
    }
    let out = std::process::Command::new("xcrun")
        .arg("--show-sdk-path")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// The units of a `compile_commands.json`, one per source file (the first command of a file
/// listed twice), in the file's order. `command` strings are split as [`command_syntax`] says,
/// response files are read, MSVC commands become clang options ([`msvc_to_clang`]), and on macOS
/// the SDK is added when the command names none.
pub fn read(path: &Path) -> anyhow::Result<Vec<Unit>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let entries: Vec<Entry> = serde_json::from_str(&text)
        .with_context(|| format!("{} 형식 오류 (JSON compilation database)", path.display()))?;
    let base = path.parent().unwrap_or(Path::new("."));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut sdk: Option<Option<String>> = None;
    for e in entries {
        let dir = if e.directory.is_absolute() {
            e.directory
        } else {
            base.join(e.directory)
        };
        let file = if e.file.is_absolute() {
            e.file
        } else {
            dir.join(e.file)
        };
        let file = crate::paths::canonical(&file);
        let (args, syntax) = match (e.arguments, e.command) {
            (Some(a), _) => {
                let s = a.first().map_or(Syntax::Gnu, |c| compiler_syntax(c));
                (a, s)
            }
            (None, Some(c)) => {
                let s = command_syntax(&c);
                let words = match s {
                    Syntax::Gnu => split_command(&c),
                    Syntax::Windows => split_windows(&c),
                };
                (words, s)
            }
            (None, None) => bail!(
                "{}: {}의 항목에 arguments도 command도 없음",
                path.display(),
                file.display()
            ),
        };
        let mut args = expand_response_files(args, &dir, syntax);
        if is_msvc(&args) {
            args = msvc_to_clang(&args, &file);
        }
        if let Some(s) = sdk.get_or_insert_with(macos_sdk) {
            args = with_sysroot(args, s);
        }
        if seen.insert(file.clone()) {
            out.push(Unit { file, dir, args });
        }
    }
    Ok(out)
}

/// The compile commands file to use: `given`, else `compile_commands.json` in the folder or in
/// its `build/`, else the one in `out/build/<preset>/` (where Visual Studio's "Open Folder" builds
/// a CMake project; more than one is an error naming them). None when there is none (then CMake
/// may make one).
pub fn find(dir: &Path, given: Option<&Path>) -> anyhow::Result<Option<PathBuf>> {
    if let Some(g) = given {
        let p = if g.is_relative() && !g.exists() {
            dir.join(g)
        } else {
            g.to_path_buf()
        };
        if !p.is_file() {
            bail!("컴파일 명령 파일 {}이 없음", g.display());
        }
        return Ok(Some(p));
    }
    for p in [
        dir.join("compile_commands.json"),
        dir.join("build/compile_commands.json"),
    ] {
        if p.is_file() {
            return Ok(Some(p));
        }
    }
    let mut vs: Vec<PathBuf> = std::fs::read_dir(dir.join("out/build"))
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path().join("compile_commands.json")))
        .filter(|p| p.is_file())
        .collect();
    vs.sort();
    match vs.len() {
        0 => Ok(None),
        1 => Ok(vs.pop()),
        _ => bail!(
            "compile_commands.json이 여럿 있음 ({}). --compile-commands로 하나를 고를 것",
            vs.iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The build folder for a CMake configure of `dir`: `given`, else a folder in the temporary
/// directory named after the repository's path, so the next run finds it again.
pub fn build_dir(dir: &Path, given: Option<&Path>) -> anyhow::Result<PathBuf> {
    if let Some(g) = given {
        return Ok(g.to_path_buf());
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::path::absolute(dir)?.hash(&mut h);
    Ok(std::env::temp_dir().join(format!("repo-atlas-cmake-{:016x}", h.finish())))
}

/// Runs `cmake -S dir -B build -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` (configure only, no
/// build) with a File API query for the code model. Returns the compile commands file.
pub fn cmake_configure(dir: &Path, build: &Path, extra: &[String]) -> anyhow::Result<PathBuf> {
    let query = build.join(".cmake/api/v1/query");
    std::fs::create_dir_all(&query).with_context(|| format!("{} 만들기 실패", query.display()))?;
    std::fs::write(query.join("codemodel-v2"), "")
        .with_context(|| format!("{} 쓰기 실패", query.display()))?;
    let mut cmd = std::process::Command::new("cmake");
    cmd.arg("-S").arg(dir).arg("-B").arg(build);
    // a build folder configured before keeps its generator
    if !build.join("CMakeCache.txt").exists() && ninja_found() {
        cmd.args(["-G", "Ninja"]);
    }
    cmd.arg("-DCMAKE_EXPORT_COMPILE_COMMANDS=ON").args(extra);
    let out = cmd.stdin(std::process::Stdio::null()).output().context(
        "cmake 실행 실패. cmake를 설치하거나 --compile-commands로 컴파일 명령 파일을 줄 것",
    )?;
    if !out.status.success() {
        let log = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = log.lines().rev().take(20).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        bail!(
            "cmake configure 실패 ({}). CMake 인자는 atlas.toml [cpp]의 cmake_args로 줄 수 있음{}\n{}",
            out.status,
            if crate::libclang::Os::current() == crate::libclang::Os::Windows {
                ". Windows에서 컴파일러를 찾지 못하면 Visual Studio의 x64 Native Tools Command Prompt에서 돌리거나 cmake_args = [\"-DCMAKE_C_COMPILER=clang\", \"-DCMAKE_CXX_COMPILER=clang++\"] (docs/OS-SUPPORT.md)"
            } else {
                ""
            },
            tail.join("\n")
        );
    }
    let cc = build.join("compile_commands.json");
    if !cc.is_file() {
        bail!(
            "cmake가 {}를 만들지 않음 (Ninja나 Makefile 생성기만 컴파일 명령을 씀. Visual Studio 생성기는 쓰지 않음). ninja를 PATH에 두고(Windows는 winget install Ninja-build.Ninja, Visual Studio의 C++ CMake 도구에도 있음) 이 빌드 폴더 {}를 지운 뒤 다시 돌리거나, cmake -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON으로 만든 파일을 --compile-commands로 줄 것",
            cc.display(),
            build.display()
        );
    }
    Ok(cc)
}

fn ninja_found() -> bool {
    std::process::Command::new("ninja")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// A CMake target: an executable or a library, with its source files (canonical paths).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub executable: bool,
    pub id: String,
    pub kind: String,
    pub artifacts: Vec<String>,
    pub links: Vec<String>,
    pub sources: Vec<PathBuf>,
}

/// The executables and libraries of the File API reply in `build`, in the code model's order
/// (CMake sorts them by name). None when there is no reply.
pub fn file_api_targets(build: &Path) -> anyhow::Result<Option<Vec<Target>>> {
    let reply = build.join(".cmake/api/v1/reply");
    let Ok(list) = std::fs::read_dir(&reply) else {
        return Ok(None);
    };
    // the newest index file names the current reply
    let mut index: Vec<PathBuf> = list
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("index-") && n.ends_with(".json"))
        })
        .collect();
    index.sort();
    let Some(index) = index.pop() else {
        return Ok(None);
    };
    let read = |p: &Path| -> anyhow::Result<serde_json::Value> {
        let t = std::fs::read_to_string(p).with_context(|| format!("{} 읽기 실패", p.display()))?;
        serde_json::from_str(&t).with_context(|| format!("{} 형식 오류", p.display()))
    };
    let ix = read(&index)?;
    let Some(cm) = ix["reply"]["codemodel-v2"]["jsonFile"].as_str() else {
        return Ok(None);
    };
    let cm = read(&reply.join(cm))?;
    let source_root = PathBuf::from(cm["paths"]["source"].as_str().unwrap_or("."));
    let Some(config) = cm["configurations"].as_array().and_then(|c| c.first()) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    let mut replies = Vec::new();
    for t in config["targets"].as_array().into_iter().flatten() {
        let Some(file) = t["jsonFile"].as_str() else {
            continue;
        };
        let t = read(&reply.join(file))?;
        let kind = t["type"].as_str().unwrap_or("");
        let executable = kind == "EXECUTABLE";
        if !executable && !kind.ends_with("_LIBRARY") {
            continue;
        }
        let sources = t["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["path"].as_str())
            .map(|p| {
                let p = Path::new(p);
                let p = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    source_root.join(p)
                };
                std::fs::canonicalize(&p).unwrap_or(p)
            })
            .collect();
        out.push(Target {
            name: t["name"].as_str().unwrap_or("").to_string(),
            executable,
            id: t["id"].as_str().unwrap_or_default().into(),
            kind: kind.into(),
            artifacts: t["artifacts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a["path"].as_str().map(str::to_owned))
                .collect(),
            links: Vec::new(),
            sources,
        });
        replies.push(t);
    }
    let by_id: std::collections::HashMap<_, _> = out.iter().map(|t| (t.id.as_str(), t)).collect();
    let links = replies
        .iter()
        .map(|t| {
            let libs: Vec<_> = t["link"]["commandFragments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|f| f["role"] == "libraries")
                .filter_map(|f| f["fragment"].as_str())
                .flat_map(|fragment| split_command(&fragment.replace('\\', "/")))
                .collect();
            let graph = &t["backtraceGraph"];
            t["dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|dep| {
                    let target = by_id.get(dep["id"].as_str()?)?;
                    let frame = |i: u64| &graph["nodes"][i as usize];
                    let command = std::iter::successors(dep["backtrace"].as_u64(), |&i| {
                        frame(i)["parent"].as_u64().filter(|&p| p != i)
                    })
                    .take(graph["nodes"].as_array().map_or(0, Vec::len))
                    .find_map(|i| {
                        let cmd = frame(i)["command"].as_u64()?;
                        graph["commands"][cmd as usize]
                            .as_str()
                            .filter(|&c| matches!(c, "add_dependencies" | "target_link_libraries"))
                    });
                    if command == Some("add_dependencies") {
                        return None;
                    }
                    (command == Some("target_link_libraries")
                        || target.kind == "OBJECT_LIBRARY"
                        || target.kind == "INTERFACE_LIBRARY"
                        || libs.iter().any(|lib| {
                            lib == &target.name
                                || lib.strip_prefix("-l") == Some(&target.name)
                                || target.artifacts.iter().any(|a| {
                                    Path::new(lib).ends_with(a)
                                        || (!lib.contains('/') && Path::new(a).ends_with(lib))
                                })
                        }))
                    .then(|| target.id.clone())
                })
                .collect()
        })
        .collect::<Vec<_>>();
    for (target, links) in out.iter_mut().zip(links) {
        target.links = links;
    }
    Ok(Some(out))
}

/// The options a CMake build folder was configured with, from its `CMakeCache.txt`, as `-D`
/// arguments: the `BOOL` and `STRING` entries (the project's options, `CMAKE_BUILD_TYPE`), not
/// CMake's own (`CMAKE_*`), the paths found or the internal ones. Empty without a cache.
pub fn cache_options(build: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(build.join("CMakeCache.txt")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some((name, kind)) = key.split_once(':') else {
            continue;
        };
        if !matches!(kind, "BOOL" | "STRING") {
            continue;
        }
        if name.starts_with("CMAKE_") && name != "CMAKE_BUILD_TYPE" {
            continue;
        }
        out.push(format!("-D{name}:{kind}={value}"));
    }
    out
}

/// The CMake targets for compile commands repo-atlas did not make (C3-2): the File API reply
/// in their folder when CMake wrote one, else a configure-only run of the repository's
/// `CMakeLists.txt` into a new temporary folder, with the options of the build folder's
/// `CMakeCache.txt` and `extra` (atlas.toml `[cpp] cmake_args`). The folder is removed after.
/// `Ok(None)`: not a CMake repository. `Err`: the configure failed (why).
pub fn targets_for(
    root: &Path,
    cc: &Path,
    extra: &[String],
) -> Result<Option<(Vec<Target>, &'static str)>, String> {
    let build = cc.parent().unwrap_or(Path::new("."));
    if let Some(list) = file_api_targets(build).map_err(|e| format!("{e:#}"))?
        && !list.is_empty()
    {
        return Ok(Some((list, "cmake")));
    }
    if !root.join("CMakeLists.txt").is_file() {
        return Ok(None);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = std::env::temp_dir().join(format!(
        "repo-atlas-cmake-targets-{}-{nanos}",
        std::process::id()
    ));
    let mut args = cache_options(build);
    args.extend(extra.iter().cloned());
    let got = cmake_configure(root, &tmp, &args)
        .and_then(|_| file_api_targets(&tmp))
        .map_err(|e| format!("{e:#}"));
    let _ = std::fs::remove_dir_all(&tmp);
    match got? {
        Some(list) if !list.is_empty() => Ok(Some((list, "cmake-configure"))),
        _ => Err("cmake configure가 File API 응답을 쓰지 않음".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_split_like_a_shell() {
        assert_eq!(
            split_command(r#"/usr/bin/c++ -DNAME=\"x y\" -I'a b' "-DQ=1 2" -c f.cpp"#),
            [
                "/usr/bin/c++",
                "-DNAME=\"x",
                "y\"",
                "-Ia b",
                "-DQ=1 2",
                "-c",
                "f.cpp"
            ]
        );
        assert_eq!(split_command("  cc  "), ["cc"]);
        assert_eq!(split_command("cc ''"), ["cc", ""]);
    }

    fn words(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn windows_commands_keep_backslashes() {
        // a command CMake's Ninja generator writes on Windows
        let c = r#"C:\PROGRA~1\MICROS~1\2022\COMMUN~1\VC\Tools\MSVC\1440~1.338\bin\Hostx64\x64\cl.exe  /nologo /TP -DAPP_VERSION=\"1.2\" -IC:\src\my repo\include -I"C:\src\my repo\third party" /DWIN32 /EHsc /O2 -std:c++20 -MD /FoCMakeFiles\app.dir\src\main.cpp.obj /FdCMakeFiles\app.dir\ /FS -c "C:\src\my repo\src\main.cpp""#;
        assert_eq!(command_syntax(c), Syntax::Windows);
        assert_eq!(
            split_windows(c),
            words(&[
                r"C:\PROGRA~1\MICROS~1\2022\COMMUN~1\VC\Tools\MSVC\1440~1.338\bin\Hostx64\x64\cl.exe",
                "/nologo",
                "/TP",
                r#"-DAPP_VERSION="1.2""#,
                r"-IC:\src\my",
                r"repo\include",
                r"-IC:\src\my repo\third party",
                "/DWIN32",
                "/EHsc",
                "/O2",
                "-std:c++20",
                "-MD",
                r"/FoCMakeFiles\app.dir\src\main.cpp.obj",
                r"/FdCMakeFiles\app.dir\",
                "/FS",
                "-c",
                r"C:\src\my repo\src\main.cpp",
            ])
        );
        assert_eq!(
            split_windows(r#"a "b ""c"" d" e\\\"f"#),
            [r"a", r#"b "c" d"#, r#"e\"f"#]
        );
        assert_eq!(command_syntax("/usr/bin/c++ -c a.cpp"), Syntax::Gnu);
        assert_eq!(
            command_syntax(r#""C:/Program Files/LLVM/bin/clang++.exe" -c a.cpp"#),
            Syntax::Windows
        );
        assert_eq!(command_syntax("clang-cl /c a.cpp"), Syntax::Windows);
        assert_eq!(
            command_syntax("clang++ -I'/inc dir' -c 'src/a.cpp'"),
            Syntax::Gnu
        );
        assert_eq!(
            command_syntax(r#"cl.exe /I"C:\O'Brien\inc dir" a.cpp"#),
            Syntax::Windows
        );
    }

    #[test]
    fn msvc_options_become_clang_options() {
        let args = words(&[
            r"C:\VC\bin\cl.exe",
            "/nologo",
            "/TP",
            "-DFOO",
            "/DBAR#2",
            "/D",
            "BAZ=3",
            "-IC:\\inc",
            "/I",
            "rel\\inc",
            "/external:I",
            "C:\\ext",
            "/external:W0",
            "-imsvcC:\\sdk",
            "/FIpch.h",
            "/UNDEBUG",
            "/std:c++latest",
            "/std:c17",
            "/EHsc",
            "/GR-",
            "/MDd",
            "/J",
            "/Zc:__cplusplus",
            "/permissive-",
            "/utf-8",
            "/W4",
            "-Wno-unused",
            "/O2",
            "/Fo:",
            "out\\a.obj",
            "/FoCMakeFiles\\a.obj",
            "/Fdx.pdb",
            "/clang:-fno-delayed-template-parsing",
            "-Xclang",
            "-ast-dump",
            "-fms-compatibility-version=19.40",
            "-fp:fast",
            "--target=x86_64-pc-windows-msvc",
            "--driver-mode=cl",
            "/c",
            "C:\\src\\a.cpp",
            "/link",
            "/DEBUG",
        ]);
        assert!(is_msvc(&args));
        let out = msvc_to_clang(&args, Path::new("a.cpp"));
        let want = words(&[
            r"C:\VC\bin\cl.exe",
            "-x",
            "c++",
            "-DFOO",
            "-DBAR=2",
            "-DBAZ=3",
            "-IC:\\inc",
            "-Irel\\inc",
            "-isystem",
            "C:\\ext",
            "-isystem",
            "C:\\sdk",
            "-include",
            "pch.h",
            "-UNDEBUG",
            "-D_MT",
            "-D_DLL",
            "-D_DEBUG",
            "-funsigned-char",
            "-fno-delayed-template-parsing",
            "-Xclang",
            "-ast-dump",
            "-fms-compatibility-version=19.40",
            "--target=x86_64-pc-windows-msvc",
            "C:\\src\\a.cpp",
            "-fexceptions",
            "-fcxx-exceptions",
            "-std=c++2c",
        ]);
        assert_eq!(out, want);
        // C: the C standard, and /Tc names the file
        let c = msvc_to_clang(
            &words(&["clang-cl", "/std:c++20", "/std:c11", "/Tcsrc/a.c", "/MT"]),
            Path::new("src/a.c"),
        );
        assert_eq!(
            c,
            words(&["clang-cl", "-x", "c", "src/a.c", "-D_MT", "-std=c11"])
        );
        assert!(is_msvc(&words(&["clang++", "--driver-mode=cl"])));
        assert!(!is_msvc(&words(&["/usr/bin/c++", "-MD", "-c", "a.cpp"])));
        assert!(is_cl("CL.EXE") && is_cl("clang-cl-18") && !is_cl("clang++"));
    }

    #[test]
    fn response_files_are_read() {
        let dir = std::env::temp_dir().join(format!("atlas-cpp-rsp-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).expect("dir");
        std::fs::write(
            dir.join("sub/inc.rsp"),
            "/I\"C:\\my inc\" /DX=1 @sub/more.rsp",
        )
        .expect("rsp");
        // UTF-16 with its mark, as MSVC tools may write
        let mut utf16 = vec![0xFF, 0xFE];
        for u in "-DY=2".encode_utf16() {
            utf16.extend(u.to_le_bytes());
        }
        std::fs::write(dir.join("sub/more.rsp"), utf16).expect("rsp");
        std::fs::write(dir.join("gnu.rsp"), "\u{feff}-I'a b' -DZ").expect("rsp");
        let w = expand_response_files(
            words(&["cl.exe", "@sub/inc.rsp", "@missing.rsp", "/c", "a.cpp"]),
            &dir,
            Syntax::Windows,
        );
        assert_eq!(
            w,
            words(&["cl.exe", "/IC:\\my inc", "/DX=1", "-DY=2", "/c", "a.cpp"])
        );
        let g = expand_response_files(words(&["cc", "@gnu.rsp"]), &dir, Syntax::Gnu);
        let database = dir.join("compile_commands.json");
        let entry = serde_json::json!([{
            "directory": dir,
            "file": "a.cpp",
            "arguments": ["/usr/bin/c++", "@gnu.rsp", "-c", "a.cpp"]
        }]);
        std::fs::write(&database, entry.to_string()).expect("compile commands");
        let units = read(&database).expect("read GNU response on either host");
        assert!(units[0].args.iter().any(|arg| arg == "-Ia b"));
        assert_eq!(g, words(&["cc", "-Ia b", "-DZ"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn macos_sdk_is_added_once() {
        assert_eq!(
            with_sysroot(words(&["c++", "-c", "a.cpp"]), "/SDK"),
            words(&["c++", "-isysroot", "/SDK", "-c", "a.cpp"])
        );
        let has = words(&["c++", "-isysroot", "/Other", "a.cpp"]);
        assert_eq!(with_sysroot(has.clone(), "/SDK"), has);
    }

    #[test]
    fn visual_studio_build_folders_are_found() {
        let dir = std::env::temp_dir().join(format!("atlas-cpp-vs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out/build/x64-Debug")).expect("dir");
        std::fs::write(dir.join("out/build/x64-Debug/compile_commands.json"), "[]").expect("cc");
        assert_eq!(
            find(&dir, None).expect("find"),
            Some(dir.join("out/build/x64-Debug/compile_commands.json"))
        );
        std::fs::create_dir_all(dir.join("out/build/x64-Release")).expect("dir");
        std::fs::write(
            dir.join("out/build/x64-Release/compile_commands.json"),
            "[]",
        )
        .expect("cc");
        assert!(find(&dir, None).is_err());
        std::fs::write(dir.join("compile_commands.json"), "[]").expect("cc");
        assert_eq!(
            find(&dir, None).expect("find"),
            Some(dir.join("compile_commands.json"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
