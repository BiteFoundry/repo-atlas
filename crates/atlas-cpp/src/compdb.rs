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

/// The units of a `compile_commands.json`, one per source file (the first command of a file
/// listed twice), in the file's order.
pub fn read(path: &Path) -> anyhow::Result<Vec<Unit>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let entries: Vec<Entry> = serde_json::from_str(&text)
        .with_context(|| format!("{} 형식 오류 (JSON compilation database)", path.display()))?;
    let base = path.parent().unwrap_or(Path::new("."));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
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
        let file = std::fs::canonicalize(&file).unwrap_or(file);
        let args = match (e.arguments, e.command) {
            (Some(a), _) => a,
            (None, Some(c)) => split_command(&c),
            (None, None) => bail!(
                "{}: {}의 항목에 arguments도 command도 없음",
                path.display(),
                file.display()
            ),
        };
        if seen.insert(file.clone()) {
            out.push(Unit { file, dir, args });
        }
    }
    Ok(out)
}

/// The compile commands file to use: `given`, else `compile_commands.json` in the folder or in
/// its `build/`. None when there is none (then CMake may make one).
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
    Ok(None)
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
            "cmake configure 실패 ({}). CMake 인자는 atlas.toml [cpp]의 cmake_args로 줄 수 있음\n{}",
            out.status,
            tail.join("\n")
        );
    }
    let cc = build.join("compile_commands.json");
    if !cc.is_file() {
        bail!(
            "cmake가 {}를 만들지 않음 (Ninja나 Makefile 생성기만 컴파일 명령을 씀)",
            cc.display()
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub executable: bool,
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
    for t in config["targets"].as_array().into_iter().flatten() {
        let Some(file) = t["jsonFile"].as_str() else {
            continue;
        };
        let t = read(&reply.join(file))?;
        let kind = t["type"].as_str().unwrap_or("");
        let executable = kind == "EXECUTABLE";
        if !executable && !kind.ends_with("_LIBRARY") || kind == "INTERFACE_LIBRARY" {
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
            sources,
        });
    }
    Ok(Some(out))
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
}
