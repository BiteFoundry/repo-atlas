//! A CMake configure that worked, recorded to skip the next one while nothing it read has changed:
//! CMake's inputs (its `cmakeFiles-v1` reply), its cache, its replies and the compile commands.
use super::file_api::{newest_index, read_json};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const STAMP: &str = "atlas-configure.json";

#[derive(Serialize, Deserialize)]
struct Stamp {
    source: PathBuf,
    args: Vec<String>,
    /// each file with its length and modification time (ns)
    files: Vec<(PathBuf, Option<(u64, u128)>)>,
}

fn state(p: &Path) -> Option<(u64, u128)> {
    let m = std::fs::metadata(p).ok()?;
    let at = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((m.len(), at.as_nanos()))
}

/// The compile commands of `build`'s last configure, when it was of `source` with `args` and none
/// of its files has changed since.
pub(super) fn fresh(source: &Path, build: &Path, args: &[String]) -> Option<PathBuf> {
    let text = std::fs::read(build.join(STAMP)).ok()?;
    let s: Stamp = serde_json::from_slice(&text).ok()?;
    let same =
        s.source == source && s.args == args && s.files.iter().all(|(p, at)| state(p) == *at);
    same.then(|| build.join("compile_commands.json"))
}

pub(super) fn forget(build: &Path) {
    let _ = std::fs::remove_file(build.join(STAMP));
}

/// Records the configure of `build` that just worked, unless a glob makes the next one count.
pub(super) fn record(source: &Path, build: &Path, args: &[String]) {
    let Some(files) = files(build) else { return };
    let s = Stamp {
        source: source.to_path_buf(),
        args: args.to_vec(),
        files: (files.into_iter())
            .map(|p| (state(&p), p))
            .map(|(at, p)| (p, at))
            .collect(),
    };
    if let Ok(text) = serde_json::to_vec(&s) {
        let _ = std::fs::write(build.join(STAMP), text);
    }
}

/// What the configure read and wrote; `None` without both replies, or when it globs the
/// project's files (`CONFIGURE_DEPENDS`, `file(GLOB)`, `aux_source_directory`), whose results
/// only a configure sees.
fn files(build: &Path) -> Option<Vec<PathBuf>> {
    let reply = build.join(".cmake/api/v1/reply");
    let index = newest_index(&reply)?;
    let ix = read_json(&index).ok()?;
    let model = reply.join(ix["reply"]["codemodel-v2"]["jsonFile"].as_str()?);
    let inputs = reply.join(ix["reply"]["cmakeFiles-v1"]["jsonFile"].as_str()?);
    let cf = read_json(&inputs).ok()?;
    let globs = cf["globsDependent"]
        .as_array()
        .is_some_and(|g| !g.is_empty());
    if globs || build.join("CMakeFiles/VerifyGlobs.cmake").is_file() {
        return None;
    }
    let source = PathBuf::from(cf["paths"]["source"].as_str()?);
    let cc = build.join("compile_commands.json");
    let mut out = vec![index, model, inputs, build.join("CMakeCache.txt"), cc];
    for i in cf["inputs"].as_array()? {
        let p = source.join(i["path"].as_str()?);
        if globs_files(i, &p) {
            return None;
        }
        out.push(p);
    }
    Some(out)
}

/// Whether the project's own CMake file `p` (input `i`) lists files by a pattern.
fn globs_files(i: &serde_json::Value, p: &Path) -> bool {
    let flag = |k: &str| i[k].as_bool().unwrap_or(false);
    let own = !flag("isCMake") && !flag("isExternal") && !flag("isGenerated");
    own && std::fs::read_to_string(p).is_ok_and(|t| {
        t.contains("GLOB") || t.to_ascii_lowercase().contains("aux_source_directory")
    })
}
