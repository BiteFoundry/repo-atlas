//! `repo-atlas mcp`: synchronous stdio MCP server over one atlas snapshot, or over several named
//! ones (`--data NAME=PATH`, picked per call by `snapshot`; the first is the default) (`atlas_search`,
//! `atlas_trace`, `atlas_path`, `atlas_symbol`, `atlas_graph_diff`, `atlas_coverage`, `atlas_impact`,
//! `atlas_tests_for`, `atlas_hotspots`, `atlas_refs`, `atlas_smells`) with mtime+len hot reload, an optional
//! personal-workspace delta (`--delta`) applied over it in memory, and optional coverage (`--coverage`) and metrics
//! (`--metrics`) sidecars, read again whenever their files change, and with `--repo` each answered
//! function's file checked against the hash the atlas recorded for it.

pub(crate) mod protocol;
pub(crate) mod tools;

use crate::Failure;
use anyhow::{Context, bail};
use atlas_engine::{
    AtlasDelta, CoverageSidecar, DELTA_SCHEMA, DeltaApplyOutcome, Engine, MetricsSidecar,
    RefsIndex, StaticMetricsIndex, View, apply_delta,
};
use atlas_model::Atlas;
use atlas_model::binary::ReadSections;
use serde_json::json;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProtocolVersion {
    V2024_11_05,
    V2025_03_26,
}

impl ProtocolVersion {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::V2024_11_05 => "2024-11-05",
            Self::V2025_03_26 => "2025-03-26",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionState {
    pub(crate) version: ProtocolVersion,
    pub(crate) initialized: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            version: ProtocolVersion::V2025_03_26,
            initialized: false,
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum ToolCallResult {
    /// Successful tool output serialized as compact JSON inside `content[0].text`.
    Ok(serde_json::Value),
    /// Runtime tool failure (missing/ambiguous function, unreadable file, etc.) -> `isError: true`.
    ToolError(String),
    /// Unknown tool or invalid/missing parameters -> JSON-RPC `-32602`.
    InvalidParams(String),
}

/// What the tools keep between calls while one atlas is loaded.
#[derive(Default)]
pub(crate) struct Session<'a> {
    /// when the atlas file was written, in seconds since 1970
    pub(crate) loaded_at: Option<u64>,
    /// the view without inferred edges, made by the first `direct_only` command path
    pub(crate) direct: OnceCell<View<'a>>,
    /// the functions by what a target may call them, made by the first target that is no id
    pub(crate) names: OnceCell<tools::NameIndex<'a>>,
    /// the last `atlas_graph_diff`: its key (the files' stamps and the options) and its result
    pub(crate) diff: RefCell<Option<(String, serde_json::Value)>>,
    /// `snapshot.overlay` of every answer: what `--delta` did, when its file exists
    pub(crate) overlay: Option<serde_json::Value>,
    /// every function's static metrics, computed by the first `atlas_hotspots`
    pub(crate) static_metrics: OnceCell<StaticMetricsIndex>,
    /// reverse index of `Atlas.refs`, computed on the first `atlas_refs` call per loaded atlas
    /// epoch
    pub(crate) refs_index: OnceCell<RefsIndex>,
    /// the `--coverage` and `--metrics` sidecar files
    pub(crate) coverage_path: Option<PathBuf>,
    pub(crate) metrics_path: Option<PathBuf>,
    /// each sidecar as last read, with its file's stamp then; None while the file does not exist
    pub(crate) coverage_cache: RefCell<Option<(FileStamp, CoverageSidecar)>>,
    pub(crate) metrics_cache: RefCell<Option<(FileStamp, MetricsSidecar)>>,
    /// the snapshot's name under `--data NAME=PATH`; None when the server has one unnamed file
    pub(crate) slot_name: Option<String>,
    /// `--repo`, canonical: the checkout whose files `freshness` compares with `Atlas.fileHashes`
    pub(crate) repo_root: Option<PathBuf>,
}

/// One atlas file the server is started with: `FILE` (no name) or one `--data NAME=PATH`.
pub(crate) struct SlotSpec {
    pub(crate) name: Option<String>,
    pub(crate) path: PathBuf,
}

/// A slot's file as loaded; it outlives the epochs that serve it.
struct LoadedSlot {
    name: Option<String>,
    path: PathBuf,
    loaded: LoadedAtlas,
}

/// A slot while one epoch serves it. The first slot is the default one, and the only one with a
/// report and sidecars.
pub(crate) struct ActiveSlot<'a> {
    pub(crate) name: Option<&'a str>,
    pub(crate) atlas: &'a Atlas,
    pub(crate) view: View<'a>,
    pub(crate) session: Session<'a>,
    pub(crate) report_path: Option<&'a Path>,
    /// why this slot's changed file could not be loaded, as of the last tool call; the calls that
    /// pick the slot answer with it, the other slots go on
    pub(crate) reload_err: RefCell<Option<String>>,
}

impl Session<'_> {
    /// Under `--repo`: `unchanged` or `modified` when the file `rel` of `atlas` lies inside the
    /// repository and the atlas has its hash, else `unknown`. None without `--repo`. `seen` holds
    /// the files already read in this call.
    pub(crate) fn freshness(
        &self,
        atlas: &Atlas,
        rel: &str,
        seen: &mut HashMap<String, &'static str>,
    ) -> Option<&'static str> {
        let root = self.repo_root.as_deref()?;
        if let Some(&known) = seen.get(rel) {
            return Some(known);
        }
        let expected = atlas.file_hashes.as_ref().and_then(|m| m.get(rel));
        let fresh = expected.map_or("unknown", |hash| file_freshness(root, rel, hash));
        seen.insert(rel.to_string(), fresh);
        Some(fresh)
    }

    /// Brings `coverage_cache` up to date with the `--coverage` file (see [`refresh`]).
    pub(crate) fn ensure_coverage(&self) -> Result<(), String> {
        let path = self.coverage_path.as_deref();
        refresh(path, &self.coverage_cache, CoverageSidecar::from_json)
    }

    /// Brings `metrics_cache` up to date with the `--metrics` file (see [`refresh`]).
    pub(crate) fn ensure_metrics(&self) -> Result<(), String> {
        let path = self.metrics_path.as_deref();
        refresh(path, &self.metrics_cache, MetricsSidecar::from_json)
    }
}

/// Reads the sidecar at `path` into `cache` again when its file's stamp changed, and empties
/// `cache` while the file does not exist. A file that cannot be read or parsed is an error that
/// leaves `cache` as it was.
fn refresh<T>(
    path: Option<&Path>,
    cache: &RefCell<Option<(FileStamp, T)>>,
    parse: fn(&str) -> Result<T, String>,
) -> Result<(), String> {
    let Some(stamp) = existing_stamp(path).map_err(|e| format!("{e:#}"))? else {
        *cache.borrow_mut() = None;
        return Ok(());
    };
    if cache.borrow().as_ref().is_some_and(|(s, _)| *s == stamp) {
        return Ok(());
    }
    let path = path.expect("a stamp is of a path");
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("{} 읽기 실패: {e}", path.display()))?;
    let sidecar = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    *cache.borrow_mut() = Some((stamp, sidecar));
    Ok(())
}

/// Whether the file `rel` under `root` hashes to `expected`; `unknown` when `rel` is not a
/// relative path that stays inside `root`, links included, or names no file there.
fn file_freshness(root: &Path, rel: &str, expected: &str) -> &'static str {
    let rel = rel.replace('\\', "/");
    let mut parts = Path::new(&rel).components();
    if rel.is_empty() || !parts.all(|c| matches!(c, Component::Normal(_))) {
        return "unknown";
    }
    let Ok(path) = std::fs::canonicalize(root.join(&rel)) else {
        return "unknown";
    };
    if !path.starts_with(root) || !path.is_file() {
        return "unknown";
    }
    match std::fs::read(&path) {
        Ok(bytes) if atlas_model::hash::file_hash(&bytes) == expected => "unchanged",
        Ok(_) => "modified",
        Err(_) => "unknown",
    }
}

/// `--repo` as a canonical path, so that `freshness` can tell a file inside it from one a link
/// leads out of.
fn repo_root(dir: &Path) -> anyhow::Result<PathBuf> {
    let root = std::fs::canonicalize(dir).with_context(|| format!("--repo {}", dir.display()))?;
    if !root.is_dir() {
        bail!("--repo {}: 폴더가 아님", dir.display());
    }
    Ok(root)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

pub(crate) fn file_stamp(path: &Path) -> anyhow::Result<FileStamp> {
    let meta =
        std::fs::metadata(path).with_context(|| format!("{} 상태 확인 실패", path.display()))?;
    Ok(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// The atlas file and the `--delta` file over it, as loaded.
struct LoadedAtlas {
    base: Atlas,
    stamp: FileStamp,
    delta: Delta,
}

impl LoadedAtlas {
    /// The data the tools answer from.
    fn atlas(&self) -> &Atlas {
        self.delta.effective.as_ref().unwrap_or(&self.base)
    }
}

/// What `--delta` gave. All empty without the option and while its file does not exist.
#[derive(Default)]
struct Delta {
    stamp: Option<FileStamp>,
    /// the base with the delta applied; without one the base itself is served
    effective: Option<Atlas>,
    overlay: Option<serde_json::Value>,
}

fn load_initial(path: &Path) -> Result<(Atlas, FileStamp), Failure> {
    let stamp = file_stamp(path)?;
    Ok((crate::read_checked_with_cache(path, false)?, stamp))
}

fn load_reload(path: &Path) -> anyhow::Result<Atlas> {
    crate::load_validated_result(path, ReadSections::ALL, false)?
        .map_err(|report| crate::data_error(&report))
}

/// The stamp of the file at `path`, None without a path or while the file does not exist.
fn existing_stamp(path: Option<&Path>) -> anyhow::Result<Option<FileStamp>> {
    path.filter(|p| p.exists()).map(file_stamp).transpose()
}

fn load_delta(base: &Atlas, path: Option<&Path>) -> anyhow::Result<Delta> {
    let Some(stamp) = existing_stamp(path)? else {
        return Ok(Delta::default());
    };
    let path = path.expect("a stamp is of a path");
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let delta: AtlasDelta = serde_json::from_str(&text)
        .with_context(|| format!("{} delta 형식 오류", path.display()))?;
    if delta.schema != DELTA_SCHEMA {
        bail!("{}: schema가 {DELTA_SCHEMA}가 아님", path.display());
    }
    let (effective, overlay) = match apply_delta(base, &delta) {
        DeltaApplyOutcome::Applied {
            atlas,
            functions_changed,
            functions_removed,
            edge_sources_changed,
        } => {
            let mut overlay = json!({"applied": true, "functionsChanged": functions_changed,
                "functionsRemoved": functions_removed, "edgeSourcesChanged": edge_sources_changed});
            if let Some(label) = delta.label {
                overlay["label"] = json!(label);
            }
            (Some(*atlas), overlay)
        }
        DeltaApplyOutcome::Mismatch { reason } => {
            (None, json!({"applied": false, "reason": reason}))
        }
    };
    Ok(Delta {
        stamp: Some(stamp),
        effective,
        overlay: Some(overlay),
    })
}

/// What a changed file gave: the base when its file changed, and the delta over the base.
struct Reload {
    base: Option<(Atlas, FileStamp)>,
    delta: Delta,
}

/// None while neither file changed since `loaded`. An error leaves `loaded` as it is.
/// When `force` is true (after a prior reload error), re-reads even if `(mtime, len)` matches the
/// pre-error stamp, so a same-size replacement within the same coarse mtime tick or with its mtime
/// restored is not missed.
fn reload(
    path: &Path,
    delta_path: Option<&Path>,
    loaded: &LoadedAtlas,
    force: bool,
) -> anyhow::Result<Option<Reload>> {
    let stamp = file_stamp(path)?;
    let base = if !force && stamp == loaded.stamp {
        None
    } else {
        let base = load_reload(path).with_context(|| path.display().to_string())?;
        Some((base, stamp))
    };
    if !force && base.is_none() && existing_stamp(delta_path)? == loaded.delta.stamp {
        return Ok(None);
    }
    let delta = load_delta(base.as_ref().map_or(&loaded.base, |b| &b.0), delta_path)?;
    Ok(Some(Reload { base, delta }))
}

enum EpochExit {
    Eof,
    /// the slots whose files changed, by index, and the line to answer from them
    Reload {
        next: Vec<(usize, Reload)>,
        pending: String,
    },
}

struct EpochState<'p> {
    delta_path: Option<&'p Path>,
    session: SessionState,
    pending: Option<String>,
}

fn serve_epoch(
    ctx: &mut EpochState<'_>,
    loaded: &[LoadedSlot],
    slots: &[ActiveSlot<'_>],
    stdin: &mut impl BufRead,
    stdout: &mut impl Write,
) -> anyhow::Result<EpochExit> {
    loop {
        let line = match ctx.pending.take() {
            Some(line) => line,
            None => {
                let mut buf = String::new();
                if stdin.read_line(&mut buf).context("표준 입력 읽기 실패")? == 0 {
                    return Ok(EpochExit::Eof);
                }
                buf
            }
        };

        if protocol::line_has_tool_call(&line) {
            // each slot on its own: one that cannot be loaded keeps its last data and its error
            let mut next = Vec::new();
            for (i, (slot, active)) in loaded.iter().zip(slots).enumerate() {
                let delta_path = ctx.delta_path.filter(|_| i == 0);
                let force = active.reload_err.borrow().is_some();
                let err = match reload(&slot.path, delta_path, &slot.loaded, force) {
                    Ok(None) => None,
                    Ok(Some(r)) => {
                        next.push((i, r));
                        None
                    }
                    Err(err) => Some(format!("{err:#}")),
                };
                *active.reload_err.borrow_mut() = err;
            }
            if !next.is_empty() {
                return Ok(EpochExit::Reload {
                    next,
                    pending: line,
                });
            }
        }

        let mut call_tool = |name: &str, args: serde_json::Value| tools::call(slots, name, args);

        if let Some(resp) = protocol::handle_line(&line, &mut ctx.session, &mut call_tool) {
            writeln!(stdout, "{resp}").context("표준 출력 쓰기 실패")?;
            stdout.flush().context("표준 출력 flush 실패")?;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    specs: Vec<SlotSpec>,
    report: Option<&Path>,
    delta: Option<&Path>,
    coverage: Option<&Path>,
    metrics: Option<&Path>,
    repo: Option<&Path>,
    mut stdin: impl BufRead,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let repo = repo.map(repo_root).transpose()?;
    let mut slots = Vec::new();
    for (i, spec) in specs.into_iter().enumerate() {
        let (base, stamp) = load_initial(&spec.path)?;
        let delta = load_delta(&base, delta.filter(|_| i == 0))?;
        slots.push(LoadedSlot {
            name: spec.name,
            path: spec.path,
            loaded: LoadedAtlas { base, stamp, delta },
        });
    }
    let mut ctx = EpochState {
        delta_path: delta,
        session: SessionState::default(),
        pending: None,
    };

    loop {
        let exit = {
            let engines = (slots.iter())
                .map(|s| Engine::new(s.loaded.atlas()))
                .collect::<Result<Vec<_>, _>>()
                .context("policy 정규식")?;
            let since = |t: SystemTime| t.duration_since(SystemTime::UNIX_EPOCH).ok();
            let active: Vec<ActiveSlot<'_>> = (slots.iter().zip(&engines).enumerate())
                .map(|(i, (slot, engine))| {
                    let loaded = &slot.loaded;
                    // the report and the sidecars are the first slot's
                    let own = |p: Option<&Path>| p.filter(|_| i == 0).map(Path::to_path_buf);
                    ActiveSlot {
                        name: slot.name.as_deref(),
                        atlas: loaded.atlas(),
                        view: engine.view(engine.history().len().saturating_sub(1)),
                        session: Session {
                            loaded_at: loaded.stamp.modified.and_then(since).map(|d| d.as_secs()),
                            overlay: loaded.delta.overlay.clone(),
                            coverage_path: own(coverage),
                            metrics_path: own(metrics),
                            slot_name: slot.name.clone(),
                            repo_root: own(repo.as_deref()),
                            ..Session::default()
                        },
                        report_path: report.filter(|_| i == 0),
                        reload_err: RefCell::new(None),
                    }
                })
                .collect();
            serve_epoch(&mut ctx, &slots, &active, &mut stdin, stdout)?
        };
        match exit {
            EpochExit::Eof => return Ok(()),
            EpochExit::Reload { next, pending } => {
                for (i, r) in next {
                    let loaded = &mut slots[i].loaded;
                    if let Some((base, stamp)) = r.base {
                        (loaded.base, loaded.stamp) = (base, stamp);
                    }
                    loaded.delta = r.delta;
                }
                ctx.pending = Some(pending);
            }
        }
    }
}

#[cfg(test)]
mod reload_tests {
    use super::*;
    use std::time::Duration;

    fn replace_with_mtime(path: &Path, text: &str, modified: SystemTime) {
        std::fs::write(path, text).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(modified).unwrap();
    }

    fn modified(path: &Path) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    /// Writes `text` at `path` with the time the file there has.
    fn replace(path: &Path, text: &str) {
        replace_with_mtime(path, text, modified(path));
    }

    /// Writes `text` at `path` with a time one second after that of the file there.
    fn rewrite(path: &Path, text: &str) {
        replace_with_mtime(path, text, modified(path) + Duration::from_secs(1));
    }

    #[test]
    fn a_rewritten_file_is_read_again_and_one_as_long_and_as_old_is_not_opened() {
        let dir = std::env::temp_dir().join(format!("atlas-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, delta) = (dir.join("a.json"), dir.join("delta.json"));
        // compact, as `build` could have written it
        let atlas = Atlas::from_json(include_str!(
            "../../../../fixtures/extract-svc/atlas-data.json"
        ))
        .unwrap();
        let text = serde_json::to_string(&atlas).unwrap();
        std::fs::write(&path, &text).unwrap();
        let Ok((base, stamp)) = load_initial(&path) else {
            panic!("the example data")
        };
        let mut loaded = LoadedAtlas {
            base,
            stamp,
            delta: Delta::default(),
        };
        let run = |loaded: &LoadedAtlas, force| reload(&path, Some(&delta), loaded, force);
        assert!(run(&loaded, false).unwrap().is_none());

        let name = format!("\"name\":\"{}\"", atlas.repo.name);
        let renamed = name.to_uppercase().replace("NAME", "name");
        assert_ne!(name, renamed);
        let renamed = text.replacen(&name, &renamed, 1);
        replace(&path, &renamed);
        assert!(run(&loaded, false).unwrap().is_none());
        rewrite(&path, &renamed);
        let (base, stamp) = run(&loaded, false).unwrap().unwrap().base.unwrap();
        assert_eq!(base.repo.name, atlas.repo.name.to_uppercase());
        (loaded.base, loaded.stamp) = (base, stamp);

        // errors name the file and what is wrong, and leave what was loaded
        rewrite(&path, &text.replacen("repo-atlas/1", "repo-atlas/9", 1));
        let err = format!("{:#}", run(&loaded, false).err().unwrap());
        assert!(
            err.contains("a.json") && err.contains("데이터 오류 "),
            "{err}"
        );
        // good again under the stamp from before the error: only `force` reads it
        replace_with_mtime(&path, &renamed, loaded.stamp.modified.unwrap());
        assert!(run(&loaded, false).unwrap().is_none());
        let (base, stamp) = run(&loaded, true).unwrap().unwrap().base.unwrap();
        (loaded.base, loaded.stamp) = (base, stamp);

        // the delta alone: over the base that is loaded
        let functions = loaded.base.base.functions.len();
        let given = json!({"schema": DELTA_SCHEMA, "label": "one",
            "base": {"functions": functions, "edges": loaded.base.base.edges.len()}});
        std::fs::write(&delta, given.to_string()).unwrap();
        let next = run(&loaded, false).unwrap().unwrap();
        assert!(next.base.is_none());
        assert_eq!(next.delta.overlay.as_ref().unwrap()["label"], "one");
        loaded.delta = next.delta;
        rewrite(&delta, &given.to_string().replace("one", "two"));
        let next = run(&loaded, false).unwrap().unwrap();
        assert_eq!(next.delta.overlay.unwrap()["label"], "two");

        assert!(!atlas_model::binary::cache_path(&path).unwrap().exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
