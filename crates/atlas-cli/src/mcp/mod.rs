//! `repo-atlas mcp`: synchronous stdio MCP server over one atlas snapshot (`atlas_search`,
//! `atlas_trace`, `atlas_symbol`, `atlas_graph_diff`, `atlas_coverage`, `atlas_impact`,
//! `atlas_tests_for`) with mtime+len hot reload,
//! and an optional personal-workspace delta (`--delta`) applied over it in memory.

pub(crate) mod protocol;
pub(crate) mod tools;

use crate::Failure;
use anyhow::{Context, bail};
use atlas_engine::{AtlasDelta, DELTA_SCHEMA, DeltaApplyOutcome, Engine, View, apply_delta};
use atlas_model::{Atlas, validate};
use serde_json::json;
use std::cell::{OnceCell, RefCell};
use std::io::{BufRead, Write};
use std::path::Path;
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
    /// the last `atlas_graph_diff`: its key (the files' stamps and the options) and its result
    pub(crate) diff: RefCell<Option<(String, serde_json::Value)>>,
    /// `snapshot.overlay` of every answer: what `--delta` did, when its file exists
    pub(crate) overlay: Option<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    modified: Option<SystemTime>,
    pub(crate) len: u64,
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
    Ok((crate::read_checked(path)?, stamp))
}

fn load_reload(path: &Path) -> anyhow::Result<(Atlas, FileStamp)> {
    let stamp = file_stamp(path)?;
    let data = crate::read_json(path)?;
    let report = validate(&data);
    if !report.ok() {
        let first = report
            .errors
            .first()
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_default();
        bail!("데이터 오류 {}건 ({first})", report.errors.len());
    }
    Ok((Atlas::from_value(data).context("데이터 읽기")?, stamp))
}

fn delta_stamp(path: Option<&Path>) -> anyhow::Result<Option<FileStamp>> {
    path.filter(|p| p.exists()).map(file_stamp).transpose()
}

fn load_delta(base: &Atlas, path: Option<&Path>) -> anyhow::Result<Delta> {
    let Some(stamp) = delta_stamp(path)? else {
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
fn reload(ctx: &EpochState<'_>, loaded: &LoadedAtlas) -> anyhow::Result<Option<Reload>> {
    let base = if file_stamp(ctx.atlas_path)? == loaded.stamp {
        None
    } else {
        let path = ctx.atlas_path.display().to_string();
        Some(load_reload(ctx.atlas_path).context(path)?)
    };
    if base.is_none() && delta_stamp(ctx.delta_path)? == loaded.delta.stamp {
        return Ok(None);
    }
    let delta = load_delta(base.as_ref().map_or(&loaded.base, |b| &b.0), ctx.delta_path)?;
    Ok(Some(Reload { base, delta }))
}

enum EpochExit {
    Eof,
    Reload { next: Box<Reload>, pending: String },
}

struct EpochState<'p> {
    atlas_path: &'p Path,
    report_path: Option<&'p Path>,
    delta_path: Option<&'p Path>,
    session: SessionState,
    pending: Option<String>,
}

fn serve_epoch<'a>(
    ctx: &mut EpochState<'_>,
    loaded: &'a LoadedAtlas,
    view: &View<'a>,
    session: &Session<'a>,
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

        let mut reload_err: Option<String> = None;
        if protocol::line_has_tool_call(&line) {
            match reload(ctx, loaded) {
                Ok(None) => {}
                Ok(Some(next)) => {
                    return Ok(EpochExit::Reload {
                        next: Box::new(next),
                        pending: line,
                    });
                }
                Err(err) => reload_err = Some(format!("{err:#}")),
            }
        }

        let mut call_tool = |name: &str, args: serde_json::Value| match &reload_err {
            Some(msg) => ToolCallResult::ToolError(msg.clone()),
            None => tools::dispatch(session, loaded.atlas(), view, ctx.report_path, name, args),
        };

        if let Some(resp) = protocol::handle_line(&line, &mut ctx.session, &mut call_tool) {
            writeln!(stdout, "{resp}").context("표준 출력 쓰기 실패")?;
            stdout.flush().context("표준 출력 flush 실패")?;
        }
    }
}

pub(crate) fn run(
    file: &Path,
    report: Option<&Path>,
    delta: Option<&Path>,
    mut stdin: impl BufRead,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let (base, stamp) = load_initial(file)?;
    let mut loaded = LoadedAtlas {
        delta: load_delta(&base, delta)?,
        base,
        stamp,
    };
    let mut ctx = EpochState {
        atlas_path: file,
        report_path: report,
        delta_path: delta,
        session: SessionState::default(),
        pending: None,
    };

    loop {
        let exit = {
            let engine = Engine::new(loaded.atlas()).context("policy 정규식")?;
            let last = engine.history().len().saturating_sub(1);
            let view = engine.view(last);
            let since = |t: SystemTime| t.duration_since(SystemTime::UNIX_EPOCH).ok();
            let session = Session {
                loaded_at: loaded.stamp.modified.and_then(since).map(|d| d.as_secs()),
                overlay: loaded.delta.overlay.clone(),
                ..Session::default()
            };
            serve_epoch(&mut ctx, &loaded, &view, &session, &mut stdin, stdout)?
        };
        match exit {
            EpochExit::Eof => return Ok(()),
            EpochExit::Reload { next, pending } => {
                if let Some((base, stamp)) = next.base {
                    (loaded.base, loaded.stamp) = (base, stamp);
                }
                loaded.delta = next.delta;
                ctx.pending = Some(pending);
            }
        }
    }
}
