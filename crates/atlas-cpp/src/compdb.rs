//! Compile commands and targets: `compile_commands.json` found or made by a CMake configure, and
//! the targets of CMake's File API (codemodel v2).
use anyhow::{Context, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

mod args;
mod file_api;
mod msvc;
mod read;
mod stamp;
#[cfg(test)]
mod tests;

pub(crate) use args::{Output, output_option, program_start};
pub use args::{
    Syntax, command_syntax, expand_response_files, is_msvc, split_command, split_windows,
};
pub(crate) use args::{compiler_syntax, strip_wrappers};
pub(crate) use file_api::SharedFileApi;
pub use file_api::{Target, file_api_targets, file_api_targets_with};
pub use msvc::msvc_to_clang;
pub(crate) use read::{extract_output, map_arg_paths};
pub use read::{read, read_with_options, with_sysroot};

/// Where the compile commands came from, for the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// a file given (`--compile-commands`, atlas.toml) or found in the repository
    File(PathBuf),
    /// made by `cmake` configuring into this build folder
    Cmake(PathBuf),
}

#[derive(Debug, Deserialize)]
pub(crate) struct Entry {
    pub(crate) directory: PathBuf,
    pub(crate) file: PathBuf,
    #[serde(default)]
    pub(crate) output: Option<PathBuf>,
    #[serde(default)]
    pub(crate) arguments: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) command: Option<String>,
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

/// Whether `path` is one of the places [`find`] looks for the compile commands of `dir`, whatever is
/// there now: a file made there would be read instead of those it finds. `same` tells whether two
/// paths are one file.
pub fn is_searched(dir: &Path, path: &Path, same: impl Fn(&Path, &Path) -> bool) -> bool {
    const NAME: &str = "compile_commands.json";
    let presets = dir.join("out/build");
    // a preset's folder may be a link: what is made where it points is found through it
    let linked = || {
        let mut found = std::fs::read_dir(&presets).into_iter().flatten().flatten();
        found.any(|e| same(path, &e.path().join(NAME)))
    };
    let preset = || {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        path.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(NAME))
            && (path.parent().and_then(Path::parent)).is_some_and(|p| same(p, &presets))
    };
    same(path, &dir.join(NAME)) || same(path, &dir.join("build").join(NAME)) || preset() || linked()
}

/// The compile commands a CMake configure of `dir` into `build` ([`build_dir`]) writes, there or
/// not; none when `dir` is no CMake repository.
pub fn cmake_output(dir: &Path, build: Option<&Path>) -> anyhow::Result<Option<PathBuf>> {
    if !dir.join("CMakeLists.txt").is_file() {
        return Ok(None);
    }
    Ok(Some(build_dir(dir, build)?.join("compile_commands.json")))
}

/// The build folder for a CMake configure of `dir`: `given`, else a folder in the temporary
/// directory named after the repository's path, so the next run finds it again.
pub fn build_dir(dir: &Path, given: Option<&Path>) -> anyhow::Result<PathBuf> {
    if let Some(g) = given {
        return Ok(g.to_path_buf());
    }
    let h = path_hash(dir)?;
    Ok(std::env::temp_dir().join(format!("repo-atlas-cmake-{h:016x}")))
}

fn path_hash(p: &Path) -> std::io::Result<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::path::absolute(p)?.hash(&mut h);
    Ok(h.finish())
}

/// Runs `cmake -S dir -B build -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` (configure only, no
/// build) with File API queries for the code model and CMake's inputs, unless the last configure
/// of `build` was the same and nothing it read has changed. Returns the compile commands file.
pub fn cmake_configure(dir: &Path, build: &Path, extra: &[String]) -> anyhow::Result<PathBuf> {
    if let Some(cc) = stamp::fresh(dir, build, extra) {
        return Ok(cc);
    }
    stamp::forget(build);
    let query = build.join(".cmake/api/v1/query");
    std::fs::create_dir_all(&query).with_context(|| format!("{} 만들기 실패", query.display()))?;
    for kind in ["codemodel-v2", "cmakeFiles-v1"] {
        std::fs::write(query.join(kind), "")
            .with_context(|| format!("{} 쓰기 실패", query.display()))?;
    }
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
    stamp::record(dir, build, extra);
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
/// `CMakeLists.txt` into a temporary folder of these compile commands next to [`build_dir`]'s, with
/// the options of the build folder's `CMakeCache.txt` and `extra` (atlas.toml `[cpp] cmake_args`).
/// The folder stays for the next run's configure.
/// `Ok(None)`: not a CMake repository. `Err`: the configure failed (why).
pub fn targets_for(
    root: &Path,
    cc: &Path,
    extra: &[String],
) -> Result<Option<(Vec<Target>, &'static str)>, String> {
    let build = cc.parent().unwrap_or(Path::new("."));
    let api = SharedFileApi::read(build).map_err(|e| format!("{e:#}"))?;
    targets_for_with_api(root, cc, extra, api.as_ref())
}

/// [`targets_for`] reusing an already-parsed [`SharedFileApi`] next to `cc`.
pub(crate) fn targets_for_with_api(
    root: &Path,
    cc: &Path,
    extra: &[String],
    api: Option<&SharedFileApi>,
) -> Result<Option<(Vec<Target>, &'static str)>, String> {
    let build = cc.parent().unwrap_or(Path::new("."));
    if let Some(api) = api {
        let list = api.targets(false).map_err(|e| format!("{e:#}"))?;
        if !list.is_empty() {
            return Ok(Some((list, "cmake")));
        }
    }
    if !root.join("CMakeLists.txt").is_file() {
        return Ok(None);
    }
    let mut dir = build_dir(root, None)
        .map_err(|e| format!("{e:#}"))?
        .into_os_string();
    dir.push(format!(
        "-targets-{:016x}",
        path_hash(cc).map_err(|e| e.to_string())?
    ));
    let dir = PathBuf::from(dir);
    let mut args = cache_options(build);
    args.extend(extra.iter().cloned());
    let got = cmake_configure(root, &dir, &args)
        .and_then(|_| file_api_targets(&dir))
        .map_err(|e| format!("{e:#}"))?;
    match got {
        Some(list) if !list.is_empty() => Ok(Some((list, "cmake-configure"))),
        _ => Err("cmake configure가 File API 응답을 쓰지 않음".into()),
    }
}
