//! Entry points and boundary edges that the call graph alone does not show. Which framework call a
//! site is comes from the SCIP symbol at its name; what it holds (paths, handlers, the message
//! type) comes from the syntax tree.
//!
//! | 어댑터 | 찾는 것 | 결과 |
//! |---|---|---|
//! | axum | `Router::route`(메서드 라우터를 만드는 저장소 함수 `get_or_post(h)` 포함), `nest`, `merge`, `layer`, `route_layer` | HTTP 커맨드, 핸들러 → 미들웨어 `mw` 엣지 |
//! | axum 서비스 | 저장소 함수 없이 등록한 `fallback`, `fallback_service`, `nest_service`, `route_service` | 보고서 `inlineHandlers` |
//! | actix-web | `#[get("/p")]` 등과 `service`, `route`, `resource`, `scope`, `configure`, `wrap` | HTTP 커맨드, 핸들러 → 미들웨어 `mw` 엣지 |
//! | tonic | 생성된 `*_server` trait을 구현한 impl의 메서드 | gRPC 커맨드(`Inventory.GetStock`) |
//! | gRPC 클라이언트 | 생성된 `*_client`의 `XClient` 메서드 호출 | 서비스 메서드로 `net` 엣지 (inferred) |
//! | clap 빌더 (`clap_builder.rs`) | `Command::new`에 `.subcommand`로 붙인 정의와 `match m.subcommand() { Some(("build", m)) => … }`, `if let … subcommand_matches("build")` 분기. 이름은 맨 위 커맨드부터의 전체 경로 | CLI 커맨드, 이름이 겹치면 보고서 `commandCollisions` |
//! | clap derive | `#[derive(Subcommand)]`, `#[derive(Parser)]` enum과 그 variant로 나뉘는 `match`(다른 패키지의 enum, 중첩 패턴, `flatten`). 이름은 Parser부터의 전체 경로 | CLI 커맨드, 이름이 겹치면 보고서 `commandCollisions` |
//! | FFI | `#[wasm_bindgen]`, `#[no_mangle]` | FFI 커맨드 |
//! | 주기 작업 | spawn한 함수의 `loop`나 `while`이 `Interval::tick`이나 `sleep`을 기다림 | 내부 트리거 커맨드(`TIMER`), 주기가 리터럴이면 라벨에 |
//! | spawn | `tokio::spawn`, `std::thread::spawn` 등의 인자 안 호출 | `spawn` 엣지 |
//! | 채널 | `Sender::send(T…)`와 `Receiver<T>`를 `recv`하는 함수 | `chan` 엣지 (inferred) |
//! | HTTP 클라이언트 | reqwest 요청과 같은 함수 안의 URL 문자열 | 라우트 핸들러로 `net` 엣지 (inferred) |
//! | MCP (`mcp.rs`) | `"tools/call"` 분기에서 닿는 도구 이름 `match`, rmcp `#[tool]` | MCP 커맨드 |
//!
//! Routers that test code builds are skipped. A middleware is a function handed over as a value in
//! the `layer` or `wrap` argument; a function called there (`Limiter::new(n)`) stays a call.
mod channel_types;
mod channels;
mod clap_tree;
mod commands;
mod handlers;
mod http;
mod picks;
mod rpc;
mod scan;
mod spawn;
#[cfg(test)]
mod tests;
mod wait;

use crate::index::{Pos, Range};
use crate::{Ctx, Site};
use atlas_model::schema::Command;
pub(crate) use channel_types::is_channel;
pub(crate) use handlers::arm_handler_shared;
pub(crate) use scan::find;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterReport {
    pub routes: usize,
    /// gRPC service methods (tonic)
    pub rpcs: usize,
    pub subcommands: usize,
    pub exports: usize,
    /// periodic jobs: spawned functions that loop on a timer
    pub timers: usize,
    /// channel sends whose message type could not be read from the argument
    pub unknown_messages: usize,
    /// channel sends of `()` (signal channels, counted separately rather than matched by type)
    #[serde(skip_serializing_if = "is_zero")]
    pub signal_channels: usize,
    /// HTTP requests whose URL matched no route, gRPC calls that matched no service method
    pub unmatched_requests: Vec<String>,
    /// routes and subcommands handled by inline code (a closure) rather than a function
    pub inline_handlers: Vec<String>,
    /// clap subcommands of different variants that get the same name: the name and where each
    /// arm is. All are kept (`name #2`, …)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command_collisions: Vec<String>,
    /// MCP tools (`mcp.rs`)
    #[serde(skip_serializing_if = "is_zero")]
    pub mcp_tools: usize,
    /// HTTP requests whose URL literal names an external host
    pub external_requests: Vec<String>,
    /// HTTP requests whose URL could not be read from string literals in the function
    pub unknown_url_requests: Vec<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A registered CLI subcommand (clap derive or builder) for resolving self-exec subcommand spawns.
#[derive(Debug, Clone)]
pub(crate) struct CliSubcommand {
    /// Enclosing function where the subcommand dispatch arm lives.
    pub dispatch_fn: Option<usize>,
    /// Subcommand path words after the top command/binary name (e.g. `["cpp-worker"]`).
    pub subcommand: Vec<String>,
    /// Root handler function `Def` index.
    pub root: usize,
    /// Full display label (e.g. `"repo-atlas cpp-worker"`).
    pub label: String,
}

pub(crate) struct Found {
    /// reference positions that register a function rather than call it
    pub skip: HashSet<(usize, Pos)>,
    /// per document: argument ranges of spawn calls
    pub spawn: Vec<Vec<Range>>,
    /// edges the adapters add: (from, site)
    pub extra: Vec<(usize, Site)>,
    /// surviving channel send edges, kept for per-context specialization
    pub chan_sites: Vec<crate::context::ChanEdgeSite>,
    pub commands: Vec<Command>,
    /// registered CLI subcommands (clap derive and builder), for self-exec subcommand resolution
    pub cli_subcommands: Vec<CliSubcommand>,
    pub report: AdapterReport,
}

/// The binary a source file belongs to.
pub(crate) fn bin_of(ctx: &Ctx, file: &str) -> String {
    let Some(p) = ctx.ws.package_of(file) else {
        return "?".into();
    };
    let bins: Vec<_> = p
        .targets
        .iter()
        .filter(|t| t.kind.iter().any(|k| k == "bin"))
        .collect();
    bins.iter()
        .find(|t| t.src_path == file)
        .or(bins.first().filter(|_| bins.len() == 1))
        .map_or_else(|| p.name.clone(), |t| t.name.clone())
}
