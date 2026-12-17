use super::split_command;
use anyhow::Context;
use serde_json::Value;
use std::path::{Path, PathBuf};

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
    /// Per-compileGroup macro definitions (`compileGroups[i].defines[].define`).
    pub compile_defines: Vec<Vec<String>>,
    /// Parallel to `sources`: each source's `compileGroupIndex`.
    pub source_groups: Vec<Option<usize>>,
}

/// The executables and libraries of the File API reply in `build`, in the code model's order
/// (CMake sorts them by name). None when there is no reply.
pub fn file_api_targets(build: &Path) -> anyhow::Result<Option<Vec<Target>>> {
    file_api_targets_with(build, false)
}

pub fn file_api_targets_with(
    build: &Path,
    symlinks_keep: bool,
) -> anyhow::Result<Option<Vec<Target>>> {
    let api = SharedFileApi::read(build)?;
    api.map(|api| api.targets(symlinks_keep)).transpose()
}

/// A build folder's File API reply (`.cmake/api/v1/reply`), read once for its targets
/// ([`SharedFileApi::targets`]) and for the project's
/// ([`Project::read_with`](crate::tests_api::Project::read_with)).
pub(crate) struct SharedFileApi {
    /// the code model's source and build folders
    pub(crate) source: PathBuf,
    pub(crate) build: PathBuf,
    /// the first configuration's targets: each one's reply, or why it could not be read
    pub(crate) targets: Vec<Result<Value, String>>,
    /// its directories' reply files, read when asked for ([`SharedFileApi::directories`])
    directories: Vec<PathBuf>,
}

impl SharedFileApi {
    /// None when there is no reply, or no configuration in its code model.
    pub(crate) fn read(build: &Path) -> anyhow::Result<Option<Self>> {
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
        let ix = read_json(&index)?;
        let Some(cm) = ix["reply"]["codemodel-v2"]["jsonFile"].as_str() else {
            return Ok(None);
        };
        let cm = read_json(&reply.join(cm))?;
        let path = |k: &str| PathBuf::from(cm["paths"][k].as_str().unwrap_or("."));
        let Some(config) = cm["configurations"].as_array().and_then(|c| c.first()) else {
            return Ok(None);
        };
        let files = |k: &str| {
            let list = config[k].as_array().into_iter().flatten();
            list.filter_map(|t| t["jsonFile"].as_str())
                .map(|f| reply.join(f))
                .collect::<Vec<_>>()
        };
        Ok(Some(Self {
            source: path("source"),
            build: path("build"),
            targets: (files("targets").iter())
                .map(|f| read_json(f).map_err(|e| format!("{e:#}")))
                .collect(),
            directories: files("directories"),
        }))
    }

    /// The directories' replies, those that can be read.
    pub(crate) fn directories(&self) -> impl Iterator<Item = Value> + '_ {
        self.directories.iter().filter_map(|f| read_json(f).ok())
    }

    /// The executables and libraries, in the code model's order. Err: a target's reply could
    /// not be read.
    pub(crate) fn targets(&self, symlinks_keep: bool) -> anyhow::Result<Vec<Target>> {
        let mut out = Vec::new();
        let mut replies = Vec::new();
        for t in &self.targets {
            let t = t.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
            if let Some(target) = parse_target(t, &self.source, symlinks_keep) {
                out.push(target);
                replies.push(t);
            }
        }
        resolve_links(&mut out, &replies);
        Ok(out)
    }
}

fn read_json(p: &Path) -> anyhow::Result<Value> {
    let t = std::fs::read_to_string(p).with_context(|| format!("{} 읽기 실패", p.display()))?;
    serde_json::from_str(&t).with_context(|| format!("{} 형식 오류", p.display()))
}

fn parse_target(t: &Value, source_root: &Path, symlinks_keep: bool) -> Option<Target> {
    let kind = t["type"].as_str().unwrap_or("");
    let executable = kind == "EXECUTABLE";
    if !executable && !kind.ends_with("_LIBRARY") {
        return None;
    }
    let compile_defines: Vec<Vec<String>> = t["compileGroups"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| {
            g["defines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|d| d["define"].as_str().map(str::to_owned))
                .collect()
        })
        .collect();
    let mut sources = Vec::new();
    let mut source_groups = Vec::new();
    for s in t["sources"].as_array().into_iter().flatten() {
        let Some(p) = s["path"].as_str() else {
            continue;
        };
        let p = Path::new(p);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            source_root.join(p)
        };
        sources.push(crate::paths::normalize_path(&p, symlinks_keep));
        source_groups.push(s["compileGroupIndex"].as_u64().map(|n| n as usize));
    }
    Some(Target {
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
        compile_defines,
        source_groups,
    })
}

fn resolve_links(out: &mut [Target], replies: &[&Value]) {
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
}
