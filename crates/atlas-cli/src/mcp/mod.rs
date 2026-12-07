//! `repo-atlas mcp`: synchronous stdio MCP server over one atlas snapshot (`atlas_search`,
//! `atlas_trace`, `atlas_symbol`, `atlas_graph_diff`, `atlas_coverage`) with mtime+len hot reload.

pub(crate) mod protocol;
pub(crate) mod tools;

use crate::Failure;
use anyhow::{Context, bail};
use atlas_engine::{Engine, View};
use atlas_model::{Atlas, validate};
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

struct LoadedAtlas {
    atlas: Atlas,
    stamp: FileStamp,
}

impl LoadedAtlas {
    fn load_initial(path: &Path) -> Result<Self, Failure> {
        let stamp = file_stamp(path)?;
        let atlas = crate::read_checked(path)?;
        Ok(Self { atlas, stamp })
    }

    fn load_reload(path: &Path) -> anyhow::Result<Self> {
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
        let atlas = Atlas::from_value(data).context("데이터 읽기")?;
        Ok(Self { atlas, stamp })
    }
}

enum EpochExit {
    Eof,
    Reload {
        next: Box<LoadedAtlas>,
        pending: String,
    },
}

struct EpochState<'p> {
    atlas_path: &'p Path,
    report_path: Option<&'p Path>,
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
            match file_stamp(ctx.atlas_path) {
                Ok(now) if now == loaded.stamp => {}
                Ok(_) => match LoadedAtlas::load_reload(ctx.atlas_path) {
                    Ok(next) => {
                        return Ok(EpochExit::Reload {
                            next: Box::new(next),
                            pending: line,
                        });
                    }
                    Err(err) => reload_err = Some(format!("{}: {err:#}", ctx.atlas_path.display())),
                },
                Err(err) => reload_err = Some(format!("{err:#}")),
            }
        }

        let mut call_tool = |name: &str, args: serde_json::Value| match &reload_err {
            Some(msg) => ToolCallResult::ToolError(msg.clone()),
            None => tools::dispatch(session, &loaded.atlas, view, ctx.report_path, name, args),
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
    mut stdin: impl BufRead,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let mut loaded = LoadedAtlas::load_initial(file)?;
    let mut ctx = EpochState {
        atlas_path: file,
        report_path: report,
        session: SessionState::default(),
        pending: None,
    };

    loop {
        let exit = {
            let engine = Engine::new(&loaded.atlas).context("policy 정규식")?;
            let last = engine.history().len().saturating_sub(1);
            let view = engine.view(last);
            let since = |t: SystemTime| t.duration_since(SystemTime::UNIX_EPOCH).ok();
            let session = Session {
                loaded_at: loaded.stamp.modified.and_then(since).map(|d| d.as_secs()),
                ..Session::default()
            };
            serve_epoch(&mut ctx, &loaded, &view, &session, &mut stdin, stdout)?
        };
        match exit {
            EpochExit::Eof => return Ok(()),
            EpochExit::Reload { next, pending } => {
                loaded = *next;
                ctx.pending = Some(pending);
            }
        }
    }
}
