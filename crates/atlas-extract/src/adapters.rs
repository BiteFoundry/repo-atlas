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
use crate::index::{Pos, Range};
use crate::symbol::{Desc, Symbol};
use crate::{Ctx, Site};
use atlas_model::schema::{Command, EdgeKind};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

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

const VERBS: [&str; 8] = [
    "get", "post", "put", "delete", "patch", "head", "options", "any",
];
const SPAWN_CRATES: [&str; 7] = [
    "tokio",
    "std",
    "async-std",
    "smol",
    "rayon",
    "rayon-core",
    "actix-rt",
];
const SPAWN_NAMES: [&str; 4] = ["spawn", "spawn_blocking", "spawn_local", "spawn_fifo"];
const CHAN_CRATES: [&str; 8] = [
    "tokio",
    "std",
    "crossbeam-channel",
    "flume",
    "async-channel",
    "kanal",
    "futures-channel",
    "async-broadcast",
];
const CHAN_PATHS: [&str; 7] = [
    "mpsc",
    "broadcast",
    "watch",
    "oneshot",
    "channel",
    "flume",
    "kanal",
];
const SEND_NAMES: [&str; 5] = [
    "send",
    "try_send",
    "blocking_send",
    "send_async",
    "send_timeout",
];
const RECV_NAMES: [&str; 5] = [
    "recv",
    "try_recv",
    "blocking_recv",
    "recv_async",
    "recv_timeout",
];
/// Methods on `tokio::sync::watch::Receiver` that receive or read channel values.
const WATCH_RECV_NAMES: [&str; 4] = ["changed", "wait_for", "borrow", "borrow_and_update"];
/// Generic std/common types that are not distinctive enough to match channels across a workspace.
const GENERIC_MSG_TYPES: [&str; 9] = [
    "String", "Vec", "Option", "Result", "Value", "Bytes", "Error", "IoError", "Any",
];
const CLIENT_CRATES: [&str; 4] = ["reqwest", "ureq", "surf", "isahc"];
/// Methods tonic generates on every client that are not service methods.
const TONIC_CLIENT_SETUP: [&str; 8] = [
    "new",
    "connect",
    "with_origin",
    "with_interceptor",
    "send_compressed",
    "accept_compressed",
    "max_decoding_message_size",
    "max_encoding_message_size",
];

/// Crates whose `sleep` a periodic job waits on (`tokio::time`, `std::thread`, `async_std::task`).
const SLEEP_CRATES: [&str; 3] = ["tokio", "std", "async-std"];
/// Constructors of a generated server that take the service implementation.
const TONIC_SERVER_NEW: [&str; 2] = ["new", "with_interceptor"];

/// What a loop waits on.
enum Wait {
    /// `Interval::tick`: the period is the `interval(…)` the function makes
    Tick,
    /// `sleep(…)` called at this position
    Sleep(Pos),
}

/// A `sleep(d)` whose duration is a variable the loop assigns again (`d = (d * 2).min(max)`): a
/// retry or a wait for a condition that backs off, not a job that runs every period.
fn backoff_sleep(ctx: &Ctx, doc: usize, at: Pos, range: Range) -> bool {
    let (Some(syn), Some(text)) = (&ctx.syntax[doc], ctx.text(doc)) else {
        return false;
    };
    let lines: Vec<&str> = text.lines().collect();
    let Some(arg) = syn
        .calls
        .iter()
        .find(|c| c.at == at)
        .and_then(|c| c.args.first())
    else {
        return false;
    };
    let Some(var) = lines
        .get(arg.start.line as usize)
        .filter(|_| arg.start.line == arg.end.line)
        .and_then(|l| l.get(arg.start.col as usize..arg.end.col as usize))
        .map(str::trim)
        .filter(|v| {
            v.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    else {
        return false;
    };
    let body = lines
        .get(
            range.start.line as usize
                ..=(range.end.line as usize).min(lines.len().saturating_sub(1)),
        )
        .unwrap_or_default();
    body.iter().any(|l| {
        let t = l.trim_start();
        t.strip_prefix(var).is_some_and(|rest| {
            let rest = rest.trim_start();
            let op = rest.trim_start_matches(['+', '-', '*', '/']);
            op.starts_with('=') && !op.starts_with("==")
        })
    })
}

/// The timer a loop waits on. A loop that also receives from a channel is driven by its messages
/// (a debounce), not by the clock. A sleep that backs off (`backoff_sleep`) is not a timer.
fn loop_wait(ctx: &Ctx, doc: usize, range: Range) -> Option<Wait> {
    let refs = &ctx.ix.documents[doc].refs;
    let from = refs.partition_point(|r| r.at < range.start);
    let mut wait = None;
    for r in refs[from..].iter().take_while(|r| range.contains(r.at)) {
        let Some(sym) = Symbol::parse(&r.symbol) else {
            continue;
        };
        let name = sym.method().unwrap_or_default();
        if (is_channel(&r.symbol, &sym) && RECV_NAMES.contains(&name))
            || (is_watch_receiver(&r.symbol, &sym) && matches!(name, "changed" | "wait_for"))
        {
            return None;
        }
        if wait.is_some() {
            continue;
        }
        if sym.package == "tokio" && name == "tick" && r.symbol.contains("Interval") {
            wait = Some(Wait::Tick);
        } else if SLEEP_CRATES.contains(&sym.package.as_str())
            && name == "sleep"
            && ["time/", "thread/", "task/"]
                .iter()
                .any(|p| r.symbol.contains(p))
            && !ctx.syntax[doc]
                .as_ref()?
                .bounded_sleep_loops
                .iter()
                .any(|l| l.contains(r.at) && range.start <= l.start)
            && !backoff_sleep(ctx, doc, r.at, range)
        {
            wait = Some(Wait::Sleep(r.at));
        }
    }
    wait
}

/// For a function whose own body has a loop that waits on a timer: the period in milliseconds
/// when it is written with literals.
fn timer_period(ctx: &Ctx, root: usize) -> Option<Option<u64>> {
    let doc = ctx.doc_of(root);
    let syn = ctx.syntax[doc].as_ref()?;
    let body = ctx.range(root);
    let wait = syn
        .loops
        .iter()
        .filter(|l| body.contains(l.start) && ctx.enclosing(doc, l.start) == Some(root))
        .find_map(|l| loop_wait(ctx, doc, *l))?;
    let literal = |arg: Option<&Range>| {
        let arg = arg?;
        syn.durations
            .iter()
            .find(|(r, _)| r == arg)
            .map(|(_, ms)| *ms)
    };
    Some(match wait {
        Wait::Sleep(at) => literal(
            syn.calls
                .iter()
                .find(|c| c.at == at)
                .and_then(|c| c.args.first()),
        ),
        // `interval(period)`, `interval_at(start, period)`
        Wait::Tick => syn
            .calls
            .iter()
            .filter(|c| body.contains(c.at) && (c.name == "interval" || c.name == "interval_at"))
            .find(|c| {
                ctx.symbol_at(doc, c.at)
                    .is_some_and(|raw| raw.contains(" tokio ") && raw.contains("time/"))
            })
            .and_then(|c| literal(c.args.last())),
    })
}

/// `600_000` → `10분`: the largest unit that divides the period.
fn period_label(ms: u64) -> String {
    if !ms.is_multiple_of(1_000) {
        return format!("{ms}ms");
    }
    let s = ms / 1_000;
    for (unit, name) in [(86_400, "일"), (3_600, "시간"), (60, "분")] {
        if s >= unit && s.is_multiple_of(unit) {
            return format!("{}{name}", s / unit);
        }
    }
    format!("{s}초")
}

struct Route {
    doc: usize,
    verb: String,
    path: String,
    /// where the handler is named; nesting and layers are judged from here
    at: Pos,
    /// `None`: no function of the workspace handles it (a closure, a library service); the route
    /// goes to the report's `inlineHandlers` instead of the commands
    handler: Option<usize>,
    reg: Pos,
}

/// Workspace functions handed over as values inside `range` (`from_fn(require_key)`), not
/// called there: a middleware argument that calls `config.token()` or `Limiter::new(n)` runs that
/// call once while the router is built, and the call stays a call.
fn passed_functions(
    ctx: &Ctx,
    doc: usize,
    syn: &crate::syntax::Syntax,
    range: Range,
) -> Vec<(Pos, usize)> {
    ctx.functions_in(doc, range)
        .into_iter()
        .filter(|(at, _)| syn.calls.binary_search_by_key(at, |c| c.at).is_err())
        .collect()
}

/// The verbs a helper that builds a method router registers: `fn get_or_post(h) -> MethodRouter {
/// get(h).post(h) }` → `["GET", "POST"]`.
fn helper_verbs(ctx: &Ctx, helper: usize) -> Vec<String> {
    let doc = ctx.doc_of(helper);
    let body = ctx.range(helper);
    let Some(syn) = &ctx.syntax[doc] else {
        return Vec::new();
    };
    let mut verbs: Vec<String> = Vec::new();
    for m in syn.calls.iter().filter(|m| body.contains(m.at)) {
        let routing = ctx
            .symbol_at(doc, m.at)
            .is_some_and(|raw| raw.contains(" axum ") && raw.contains("method_routing"));
        let verb = m.name.to_uppercase();
        if routing && VERBS.contains(&m.name.as_str()) && !verbs.contains(&verb) {
            verbs.push(verb);
        }
    }
    verbs
}

struct Wrap {
    doc: usize,
    /// `nest`, actix-web `scope`: the prefix; `merge`, `configure`, `service`: ""
    prefix: String,
    /// the nested router expression
    arg: Range,
}

struct Layer {
    doc: usize,
    /// the router expression the layer wraps
    receiver: Range,
    middleware: Vec<usize>,
}

/// A function's route attributes: (verb, path, document, where the attribute is written).
type AttrRoutes = Vec<(String, String, usize, Pos)>;

/// One actix-web registration, read after every call of the file is known.
enum ActixReg {
    /// `.to(handler)` on a route or resource: where its name is written, where its chain starts,
    /// and its argument
    To {
        doc: usize,
        at: Pos,
        root: Pos,
        arg: Range,
    },
    /// `.service(handler)` of a function with a route attribute
    Attr { doc: usize, at: Pos, handler: usize },
}

/// The outermost method chain built on the call: `web::scope("/v1").service(a).route(…)`.
fn chain_extent(calls: &[crate::syntax::Call], c: &crate::syntax::Call) -> Range {
    calls
        .iter()
        .filter(|o| o.range.start == c.range.start && o.range.end >= c.range.end)
        .map(|o| o.range)
        .max_by_key(|r| r.end)
        .unwrap_or(c.range)
}

/// `get_stock` → `GetStock`, the method's name in the .proto file.
fn camel(name: &str) -> String {
    name.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect()
}

/// For a symbol inside a module tonic generates (`inventory_server`, `inventory_client`): the
/// module name without the suffix.
fn tonic_module<'a>(sym: &'a Symbol, suffix: &str) -> Option<&'a str> {
    sym.module()?.strip_suffix(suffix).filter(|s| !s.is_empty())
}

pub(crate) fn is_channel(raw: &str, sym: &Symbol) -> bool {
    CHAN_CRATES.contains(&sym.package.as_str()) && CHAN_PATHS.iter().any(|p| raw.contains(p))
}

/// What a URL string literal in an HTTP client function points to.
#[derive(Debug, PartialEq, Eq)]
enum UrlKind {
    /// a path that may match a route in this workspace (`/v1/items`, `{server}/v1/items`,
    /// `http://127.0.0.1:3000/v1/items`)
    Local(String),
    /// a URL with an explicit non-loopback host (`https://api.github.com/repos/a/b`)
    External(String),
}

fn is_external_host(host: &str) -> bool {
    if host.is_empty() || host.starts_with('{') || host.contains(char::is_whitespace) {
        return false;
    }
    let h = host.to_ascii_lowercase();
    !matches!(
        h.as_str(),
        "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]" | "::1" | "[::]"
    ) && !h.ends_with(".localhost")
        && !h.starts_with("127.")
}

fn classify_url(s: &str) -> Option<UrlKind> {
    if let Some(i) = s.find("://") {
        let scheme = &s[..i];
        let http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
        let template_scheme = scheme.starts_with('{') && scheme.ends_with('}');
        if !http && !template_scheme {
            return None;
        }
        let after = &s[i + 3..];
        let auth_end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let authority = &after[..auth_end];
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = if host_port.starts_with('[') {
            host_port
                .find(']')
                .map_or(host_port, |end| &host_port[..=end])
        } else {
            host_port.split(':').next().unwrap_or(host_port)
        };
        if http && is_external_host(host) {
            let clean = &s[..s.find(['?', '#']).unwrap_or(s.len())];
            return (!clean.contains(char::is_whitespace))
                .then(|| UrlKind::External(clean.to_string()));
        }
        let rest = &after[after.find('/')?..];
        let end = rest.find(['?', '#']).unwrap_or(rest.len());
        let p = &rest[..end];
        return (p.len() > 1 && !p.contains(char::is_whitespace))
            .then(|| UrlKind::Local(p.to_string()));
    }
    url_path(s).map(UrlKind::Local)
}

/// Whether the SCIP symbol is a method on `tokio::sync::watch::Receiver`.
fn is_watch_receiver(raw: &str, sym: &Symbol) -> bool {
    sym.package == "tokio"
        && raw.contains("watch/")
        && sym
            .impl_of()
            .is_some_and(|(ty, _)| crate::symbol::short_type(ty) == "Receiver")
}

fn is_channel_recv(raw: &str, sym: &Symbol, name: &str) -> bool {
    (is_channel(raw, sym) && RECV_NAMES.contains(&name))
        || (is_watch_receiver(raw, sym) && WATCH_RECV_NAMES.contains(&name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MsgType {
    /// `()` unit signal channel
    Signal,
    /// Named message type (e.g. `CoreEvent`, `FocusTarget`), with its SCIP type symbol if known
    Named {
        name: String,
        symbol: Option<String>,
        field_sym: Option<String>,
    },
}

struct ChanSend {
    doc: usize,
    from: usize,
    at: Pos,
    name: String,
    exact: Option<String>,
    field_sym: Option<String>,
    recv_shape: Option<crate::syntax::Shape>,
}

struct ChanRecv {
    doc: usize,
    func: usize,
    name: String,
    field_sym: Option<String>,
    recv_shape: Option<crate::syntax::Shape>,
}

/// Outcome of reading a channel receiver's message type from SCIP.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RecvType {
    Named {
        name: String,
        field_sym: Option<String>,
    },
    /// SCIP resolved the type, and it is `()` or a primitive/generic container not matched by name
    Ignored,
    /// SCIP had no signature for the receiver expression (fall back to text regex)
    Unknown,
}

/// For a `Kind::Type` or `Kind::Variant` SCIP symbol, returns `(type_symbol, short_name)`.
/// An enum variant (`…/CoreEvent#VaultIndexed#`) maps to its parent enum (`…/CoreEvent#`).
fn type_sym_and_name(ctx: &Ctx, raw: &str) -> Option<(String, String)> {
    use crate::index::Kind;
    let kind = ctx.ix.kind(raw);
    match kind {
        Kind::Type => {
            let s = Symbol::parse(raw)?;
            let name = s.descriptors.iter().rev().find_map(|d| match d {
                Desc::Type(t) => Some(t.as_str()),
                _ => None,
            })?;
            Some((raw.to_string(), name.to_string()))
        }
        Kind::Variant => {
            let without_last = raw.strip_suffix('#').or_else(|| raw.strip_suffix('.'))?;
            let cut = without_last.rfind('#')?;
            let parent = &without_last[..=cut];
            let ps = Symbol::parse(parent)?;
            let name = ps.descriptors.iter().rev().find_map(|d| match d {
                Desc::Type(t) => Some(t.as_str()),
                _ => None,
            })?;
            Some((parent.to_string(), name.to_string()))
        }
        _ => None,
    }
}

/// Resolves a short message type name (from a SCIP signature or regex) to its SCIP type symbol so
/// unrelated private types sharing a short name (`Item`, `Command`, `Job`) in different modules do
/// not collide.
struct ChanTypes<'a> {
    field_def: HashMap<&'a str, (usize, Range)>,
    ws_types: HashMap<String, Vec<&'a str>>,
}

impl<'a> ChanTypes<'a> {
    fn new(ctx: &Ctx<'a>) -> Self {
        let mut field_def = HashMap::new();
        for (di, d) in ctx.ix.documents.iter().enumerate() {
            for def in &d.defs {
                if ctx.ix.kind(&def.symbol) == crate::index::Kind::Field {
                    field_def.insert(&*def.symbol, (di, def.range));
                }
            }
        }
        let mut ws_types: HashMap<String, Vec<&'a str>> = HashMap::new();
        for (raw, info) in &ctx.ix.symbols {
            if info.kind == crate::index::Kind::Type
                && let Some(s) = Symbol::parse(raw)
                && let Some(name) = s.descriptors.iter().rev().find_map(|d| match d {
                    Desc::Type(t) => Some(t.as_str()),
                    _ => None,
                })
            {
                ws_types.entry(name.to_string()).or_default().push(&**raw);
            }
        }
        Self {
            field_def,
            ws_types,
        }
    }

    fn in_doc(&self, ctx: &Ctx<'a>, doc: usize, range: Option<Range>, short: &str) -> Vec<String> {
        let d = &ctx.ix.documents[doc];
        let mut found: Vec<String> = Vec::new();
        let mut push = |sym: String| {
            if !found.contains(&sym) {
                found.push(sym);
            }
        };
        for def in &d.defs {
            if range.is_none_or(|r| r.contains(def.at))
                && let Some((tsym, name)) = type_sym_and_name(ctx, &def.symbol)
                && name == short
            {
                push(tsym);
            }
        }
        for r in &d.refs {
            if range.is_none_or(|rg| rg.contains(r.at))
                && let Some((tsym, name)) = type_sym_and_name(ctx, &r.symbol)
                && name == short
            {
                push(tsym);
            }
        }
        found
    }

    fn key(
        &self,
        ctx: &Ctx<'a>,
        short: &str,
        doc: usize,
        fn_range: Option<Range>,
        field_sym: Option<&str>,
    ) -> String {
        if let Some(fsym) = field_sym
            && let Some(&(fdoc, frange)) = self.field_def.get(fsym)
        {
            let hit = self.in_doc(ctx, fdoc, Some(frange), short);
            if hit.len() == 1 {
                return hit[0].clone();
            }
            let hit = self.in_doc(ctx, fdoc, None, short);
            if hit.len() == 1 {
                return hit[0].clone();
            }
        }
        if let Some(r) = fn_range {
            let hit = self.in_doc(ctx, doc, Some(r), short);
            if hit.len() == 1 {
                return hit[0].clone();
            }
        }
        let hit = self.in_doc(ctx, doc, None, short);
        if hit.len() == 1 {
            return hit[0].clone();
        }
        if let Some(all) = self.ws_types.get(short) {
            if all.len() == 1 {
                return all[0].to_string();
            }
            if let Some(pkg) = ctx.ws.package_of(&ctx.ix.documents[doc].path) {
                let same_pkg: Vec<&str> = all
                    .iter()
                    .copied()
                    .filter(|s| Symbol::parse(s).is_some_and(|sym| sym.package == pkg.name))
                    .collect();
                if same_pkg.len() == 1 {
                    return same_pkg[0].to_string();
                }
            }
        }
        format!("name:{short}")
    }
}

fn shape_field_sym<'a>(ctx: &Ctx<'a>, doc: usize, shape: &crate::syntax::Shape) -> Option<&'a str> {
    use crate::syntax::Shape;
    match shape.without_try() {
        Shape::Ref(inner) | Shape::Deref(inner) => shape_field_sym(ctx, doc, inner),
        Shape::Field(_, at) => ctx.symbol_at(doc, *at),
        _ => None,
    }
}

/// Parses the type after `: ` in a SCIP signature (`let mut rx: Receiver<T>`, `rx: Receiver<T>`).
fn parse_sig_type(sig: &str) -> Option<crate::syntax::TyRaw> {
    let s = sig.trim();
    let s = s.strip_prefix("let ").unwrap_or(s);
    let s = s.strip_prefix("mut ").unwrap_or(s);
    let (_, text) = s.split_once(": ")?;
    crate::syntax::parse_type(text.trim())
}

/// The raw type of a local variable or struct field from SCIP signature documentation.
fn scip_shape_type(
    ctx: &Ctx,
    doc: usize,
    shape: &crate::syntax::Shape,
) -> Option<crate::syntax::TyRaw> {
    use crate::syntax::Shape;
    match shape.without_try() {
        Shape::Ref(inner) | Shape::Deref(inner) => scip_shape_type(ctx, doc, inner),
        Shape::Local(at) => {
            let d = &ctx.ix.documents[doc];
            let i = d.local_occ.partition_point(|(q, _, _)| q < at);
            let (_, sym, _) = d.local_occ.get(i).filter(|(q, _, _)| q == at)?;
            let info = d.local_info.get(sym)?;
            if info.kind == crate::index::LocalKind::TypeParam {
                return None;
            }
            parse_sig_type(info.sig.as_deref()?)
        }
        Shape::Field(_, at) => {
            let sym = ctx.symbol_at(doc, *at)?;
            parse_sig_type(ctx.ix.symbols.get(sym)?.sig.as_deref()?)
        }
        _ => None,
    }
}

/// Extracts the message type argument `T` from a channel Sender/Receiver type (`&mut Receiver<T>`,
/// `Arc<Sender<T>>`, `mpsc::UnboundedReceiver<T>`).
fn chan_arg_from_ty(mut ty: &crate::syntax::TyRaw) -> Option<&crate::syntax::TyRaw> {
    use crate::syntax::TyRaw;
    loop {
        match ty {
            TyRaw::Ref(inner) => ty = inner,
            TyRaw::Path { name, args, .. }
                if matches!(
                    name.as_str(),
                    "Box"
                        | "Arc"
                        | "Rc"
                        | "Option"
                        | "Mutex"
                        | "RwLock"
                        | "MutexGuard"
                        | "RwLockReadGuard"
                        | "RwLockWriteGuard"
                        | "Pin"
                ) =>
            {
                ty = args.first()?;
            }
            TyRaw::Path { args, .. } => return args.first(),
            _ => return None,
        }
    }
}

fn is_matchable_msg_name(name: &str) -> bool {
    name.len() > 1
        && name.chars().next().is_some_and(char::is_uppercase)
        && !GENERIC_MSG_TYPES.contains(&name)
}

fn msg_type_from_ty(mut ty: &crate::syntax::TyRaw) -> Option<MsgType> {
    use crate::syntax::TyRaw;
    loop {
        match ty {
            TyRaw::Tuple(elems) if elems.is_empty() => return Some(MsgType::Signal),
            TyRaw::Ref(inner) => ty = inner,
            TyRaw::Path { name, args, .. }
                if matches!(name.as_str(), "Box" | "Arc" | "Rc" | "Pin") =>
            {
                ty = args.first()?;
            }
            TyRaw::Path { name, .. } => {
                return is_matchable_msg_name(name).then(|| MsgType::Named {
                    name: name.clone(),
                    symbol: None,
                    field_sym: None,
                });
            }
            _ => return None,
        }
    }
}

/// The message type an expression names as a struct or enum variant via its SCIP symbol.
fn scip_named_msg_type(ctx: &Ctx, doc: usize, shape: &crate::syntax::Shape) -> Option<MsgType> {
    use crate::syntax::Shape;
    let at = match shape.without_try() {
        Shape::Ref(inner) => return scip_named_msg_type(ctx, doc, inner),
        Shape::Named(p) | Shape::CallPath(p, _) | Shape::Local(p) => *p,
        _ => return None,
    };
    let raw = ctx.symbol_at(doc, at)?;
    let (tsym, name) = type_sym_and_name(ctx, raw)?;
    is_matchable_msg_name(&name).then_some(MsgType::Named {
        name,
        symbol: Some(tsym),
        field_sym: None,
    })
}

fn is_unit_arg(ctx: &Ctx, doc: usize, arg: Range) -> bool {
    if arg.start.line != arg.end.line {
        return false;
    }
    ctx.text(doc)
        .and_then(|t| t.lines().nth(arg.start.line as usize))
        .and_then(|l| l.get(arg.start.col as usize..arg.end.col as usize))
        .is_some_and(|s| s.trim() == "()")
}

/// Message type of a channel send call from SCIP (argument local/field/symbol, then sender
/// receiver generic argument), falling back to the syntax-guessed `arg_type`.
fn send_msg_type(ctx: &Ctx, doc: usize, c: &crate::syntax::Call) -> Option<MsgType> {
    if c.args.first().is_some_and(|&r| is_unit_arg(ctx, doc, r)) {
        return Some(MsgType::Signal);
    }
    let recv_field = c
        .recv
        .as_ref()
        .and_then(|r| shape_field_sym(ctx, doc, r))
        .map(str::to_string);
    if let Some(arg) = c.shapes.first() {
        if let Some(ty) = scip_shape_type(ctx, doc, arg)
            && let Some(msg) = msg_type_from_ty(&ty)
        {
            return Some(match msg {
                MsgType::Named { name, symbol, .. } => MsgType::Named {
                    name,
                    symbol,
                    field_sym: shape_field_sym(ctx, doc, arg)
                        .map(str::to_string)
                        .or(recv_field),
                },
                MsgType::Signal => MsgType::Signal,
            });
        }
        if let Some(msg) = scip_named_msg_type(ctx, doc, arg) {
            return Some(msg);
        }
    }
    if let Some(recv) = c.recv.as_ref()
        && let Some(ty) = scip_shape_type(ctx, doc, recv)
        && let Some(inner) = chan_arg_from_ty(&ty)
        && let Some(msg) = msg_type_from_ty(inner)
    {
        return Some(match msg {
            MsgType::Named { name, symbol, .. } => MsgType::Named {
                name,
                symbol,
                field_sym: recv_field,
            },
            MsgType::Signal => MsgType::Signal,
        });
    }
    c.arg_type
        .as_deref()
        .filter(|n| is_matchable_msg_name(n))
        .map(|n| MsgType::Named {
            name: n.to_string(),
            symbol: None,
            field_sym: recv_field,
        })
}

/// Message type of a channel receive call from SCIP on its receiver expression (`self.rx`,
/// `events_rx`).
fn recv_msg_type(ctx: &Ctx, doc: usize, c: &crate::syntax::Call) -> RecvType {
    let Some(recv) = c.recv.as_ref() else {
        return RecvType::Unknown;
    };
    let Some(ty) = scip_shape_type(ctx, doc, recv) else {
        return RecvType::Unknown;
    };
    let Some(inner) = chan_arg_from_ty(&ty) else {
        return RecvType::Unknown;
    };
    match msg_type_from_ty(inner) {
        Some(MsgType::Named { name, .. }) => RecvType::Named {
            name,
            field_sym: shape_field_sym(ctx, doc, recv).map(str::to_string),
        },
        Some(MsgType::Signal) | None => RecvType::Ignored,
    }
}

/// The path part of a URL as written in code: `{server}/v1/items` → `/v1/items`.
fn url_path(s: &str) -> Option<String> {
    let rest = if let Some(i) = s.find("://") {
        let after = &s[i + 3..];
        &after[after.find('/')?..]
    } else if s.starts_with('{') {
        let close = s.find('}')?;
        let after = &s[close + 1..];
        if !after.starts_with('/') {
            return None;
        }
        after
    } else if s.starts_with('/') {
        s
    } else {
        return None;
    };
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let p = &rest[..end];
    (p.len() > 1 && !p.contains(char::is_whitespace)).then(|| p.to_string())
}

fn route_matches(route: &str, url: &str) -> bool {
    let r: Vec<&str> = route.trim_end_matches('/').split('/').collect();
    let u: Vec<&str> = url.trim_end_matches('/').split('/').collect();
    r.len() == u.len()
        && r.iter()
            .zip(&u)
            .all(|(a, b)| a == b || a.starts_with(['{', ':', '*']) || b.starts_with('{'))
}

fn join_path(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        return path.to_string();
    }
    if path == "/" || path.is_empty() {
        return prefix.to_string();
    }
    format!("{}{}", prefix.trim_end_matches('/'), path)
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

/// The ways down to one clap enum: (the top's name when one binary holds several command lines, the
/// subcommand names on the way)
type ClapPaths = Vec<(Option<String>, Vec<String>)>;

/// Top-level `#[derive(Parser)]` entries holding an enum: `(top name when one pkg has several
/// named Parsers, Parser about)`.
type TopParsers = Vec<(Option<String>, Option<String>)>;

/// The clap derive subcommand tree: which enums hang under which variant, and every path from the
/// top of a command line (a `#[derive(Parser)]` type) down to each enum.
struct ClapTree {
    enum_of: HashMap<*const crate::syntax::Variant, (String, String)>,
    /// enum → every path down to it. A flattened variant adds no name
    paths: HashMap<(String, String), ClapPaths>,
    /// top-level subcommand enum → the `#[derive(Parser)]` types directly holding it
    top_parsers: HashMap<(String, String), TopParsers>,
    /// variants that hold subcommands of their own
    groups: HashSet<*const crate::syntax::Variant>,
}

impl ClapTree {
    fn tops(&self, v: &crate::syntax::Variant) -> Option<&ClapPaths> {
        self.paths.get(self.enum_of.get(&std::ptr::from_ref(v))?)
    }
}

/// Paths from a top down to an enum are capped per enum (an enum reused under many parents).
const CLAP_PATHS_MAX: usize = 64;

fn clap_tree(
    variants: &HashMap<(String, String), Vec<&crate::syntax::Variant>>,
    types: &HashMap<(String, String), &crate::syntax::ClapType>,
) -> ClapTree {
    type Key = (String, String);
    // a type name written in `pkg`: that package's, or the only one of that name elsewhere
    fn resolve<V>(map: &HashMap<Key, V>, pkg: &str, name: &str) -> Option<Key> {
        let own = (pkg.to_string(), name.to_string());
        if map.contains_key(&own) {
            return Some(own);
        }
        let mut other = map.keys().filter(|(_, n)| n == name);
        match (other.next(), other.next()) {
            (Some(k), None) => Some(k.clone()),
            _ => None,
        }
    }
    // the subcommand enums a type brings: itself, or what an `Args` struct holds
    fn enums(
        variants: &HashMap<Key, Vec<&crate::syntax::Variant>>,
        types: &HashMap<Key, &crate::syntax::ClapType>,
        pkg: &str,
        name: &str,
        depth: usize,
    ) -> Vec<Key> {
        if let Some(k) = resolve(variants, pkg, name) {
            return vec![k];
        }
        let Some(k) = resolve(types, pkg, name).filter(|_| depth < 4) else {
            return Vec::new();
        };
        let t = types[&k];
        t.subs
            .iter()
            .chain(&t.flats)
            .flat_map(|s| enums(variants, types, &k.0, s, depth + 1))
            .collect()
    }
    let mut enum_of = HashMap::new();
    let mut groups = HashSet::new();
    let mut children: HashMap<Key, Vec<(Option<String>, Key)>> = HashMap::new();
    for (key, list) in variants {
        for v in list {
            enum_of.insert(std::ptr::from_ref(*v), key.clone());
            for t in &v.holds {
                for e in enums(variants, types, &key.0, t, 0) {
                    if !v.flatten {
                        groups.insert(std::ptr::from_ref(*v));
                    }
                    children
                        .entry(key.clone())
                        .or_default()
                        .push(((!v.flatten).then(|| v.name.clone()), e));
                }
            }
        }
    }
    // the tops: `Parser` enums and what `Parser` structs hold. When one package has several
    // with their own names (`atlassian` and `confluence`, picked by argv[0]), each path starts with
    // that name; otherwise with the binary the matching code is in
    let mut tops: Vec<(&Key, &crate::syntax::ClapType)> = types
        .iter()
        .filter(|(_, t)| t.parser)
        .map(|(k, t)| (k, *t))
        .collect();
    tops.sort_by(|a, b| a.0.cmp(b.0));
    let mut names: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (k, t) in &tops {
        if let Some(n) = &t.cmd_name {
            names.entry(k.0.as_str()).or_default().insert(n.as_str());
        }
    }
    let mut paths: HashMap<Key, ClapPaths> = HashMap::new();
    let mut top_parsers: HashMap<Key, TopParsers> = HashMap::new();
    fn walk(
        children: &HashMap<Key, Vec<(Option<String>, Key)>>,
        paths: &mut HashMap<Key, ClapPaths>,
        key: &Key,
        top: &Option<String>,
        words: &mut Vec<String>,
        stack: &mut Vec<Key>,
    ) {
        let here = paths.entry(key.clone()).or_default();
        if here.len() >= CLAP_PATHS_MAX {
            return;
        }
        here.push((top.clone(), words.clone()));
        stack.push(key.clone());
        for (name, child) in children.get(key).into_iter().flatten() {
            if stack.contains(child) {
                continue;
            }
            words.extend(name.iter().cloned());
            walk(children, paths, child, top, words, stack);
            words.truncate(words.len() - usize::from(name.is_some()));
        }
        stack.pop();
    }
    for (k, t) in tops {
        let top = t
            .cmd_name
            .clone()
            .filter(|_| names.get(k.0.as_str()).is_some_and(|n| n.len() > 1));
        let starts = if t.is_enum {
            variants
                .contains_key(k)
                .then(|| k.clone())
                .into_iter()
                .collect()
        } else {
            t.subs
                .iter()
                .chain(&t.flats)
                .flat_map(|s| enums(variants, types, &k.0, s, 0))
                .collect::<Vec<_>>()
        };
        for s in starts {
            let entry = (top.clone(), t.about.clone());
            let list = top_parsers.entry(s.clone()).or_default();
            if !list.contains(&entry) {
                list.push(entry);
            }
            walk(
                &children,
                &mut paths,
                &s,
                &top,
                &mut Vec::new(),
                &mut Vec::new(),
            );
        }
    }
    ClapTree {
        enum_of,
        paths,
        top_parsers,
        groups,
    }
}

/// The functions two or more arms of one `match` call: steps the subcommands share (saving the
/// configuration, refreshing a cache), not what one of them hands its work to.
fn shared_calls(ctx: &Ctx, doc: usize, match_at: Pos) -> HashSet<usize> {
    let Some(syn) = &ctx.syntax[doc] else {
        return HashSet::new();
    };
    let mut seen: HashMap<usize, usize> = HashMap::new();
    for a in syn.arms.iter().filter(|a| a.match_at == match_at) {
        let fns: HashSet<usize> = ctx
            .functions_in(doc, a.body)
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        for i in fns {
            *seen.entry(i).or_default() += 1;
        }
    }
    seen.into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(i, _)| i)
        .collect()
}

/// Where an arm's value comes from: the `let` lines the value's names were bound by, followed back
/// through the `let` lines that only show other names ([`ArmStmt::shows`]:
/// `let payload = json!({… "id": id …}); Ok(payload)` with `let id = executed.as_ref().map(…)`).
#[derive(Default)]
struct Flow {
    /// `let` lines whose own call (not a shared step) produced a name the value uses
    calls: Vec<usize>,
    /// a `let` the value uses computes it with repository calls that are not its own call
    /// (`let page = if offline { cached(…) } else { fetch(…) }`)
    choice: bool,
    /// the value uses a `let` name at all
    lets: bool,
}

/// [`Flow`] of the names statement `from` of an arm uses.
fn value_flow(
    ctx: &Ctx,
    doc: usize,
    stmts: &[crate::syntax::ArmStmt],
    fns: &[Option<usize>],
    shared: &HashSet<usize>,
    from: usize,
) -> Flow {
    use crate::syntax::StmtKind;
    let mut out = Flow::default();
    let mut seen = HashSet::new();
    let mut todo: Vec<(usize, &str)> = stmts[from]
        .uses
        .iter()
        .map(|u| (from, u.as_str()))
        .collect();
    while let Some((at, n)) = todo.pop() {
        // the last `let` before the statement that binds the name
        let Some(k) = (0..at)
            .rev()
            .find(|&k| matches!(&stmts[k].kind, StmtKind::Let(m) if m.iter().any(|x| x == n)))
        else {
            continue;
        };
        if !seen.insert(k) {
            continue;
        }
        out.lets = true;
        match fns[k] {
            Some(f) if !shared.contains(&f) => out.calls.push(k),
            Some(_) => {}
            None => {
                if ctx
                    .functions_in(doc, stmts[k].range)
                    .iter()
                    .any(|(_, i)| !shared.contains(i))
                {
                    out.choice = true;
                } else if stmts[k].shows {
                    todo.extend(stmts[k].uses.iter().map(|u| (k, u.as_str())));
                }
            }
        }
    }
    out
}

/// The function an arm whose body is a block of several statements hands its work to
/// (docs/BUILD-GUIDE.md 2.2), or none when the arm does the work in place. A statement's function
/// is the first repository function among the names it calls ([`ArmStmt::heads`]).
///
/// What other arms of the same `match` call too (`cfg.save()?;`, a filter every query reads) is a
/// shared step, never the handler unless it is the last expression.
///
/// 1. The arm's value: the last expression when it calls one. When the last expression calls
///    repository functions inside it that are not shared steps (`if s { a(&x) } else { b(&x) }`):
///    in place. Else the call the value comes from ([`value_flow`]):
///    `let page = c.move_page(&id)?; refresh(&id); (json!({"page": page}), …)`, and through
///    `let` lines that only show names
///    (`let executed = c.transition(&key)?; let payload = json!({… executed …}); Ok(payload)`).
///    A call whose arguments use another such call's result formats it
///    (`let path = normalize(&downloaded.path)`) and drops out. A `let` the value uses that
///    chooses among calls (`let page = if offline { … } else { … }`): in place. Several calls of
///    different functions: in place.
/// 2. Else a statement whose value is dropped (`add_site(&mut cfg, args)?;`, the call in
///    `if let Err(e) = c.assign(&key).await { … }`).
/// 3. Else a `let` (`let st = daemon::start(cfg).await?;` before printing `st`), only when the
///    arm calls no other repository function anywhere in its body, and only when the value uses
///    no `let` name (`Ok(Self::Search(SearchRequest { query, filter, … }))` is built in place).
///
/// Where several are left, the only one that receives what the pattern bound (`args`, `id`, or a
/// `let` name made from them); none or several of those: in place. When 1 or 2 found the handler
/// and another statement returns a value of its own made with repository calls that are not shared
/// steps (`if dry_run { let p = c.preview(…)?; return Ok(p); }`), the arm chooses between them: in
/// place.
fn block_handler(
    ctx: &Ctx,
    doc: usize,
    a: &crate::syntax::Arm,
    shared: &HashSet<usize>,
) -> Option<usize> {
    use crate::syntax::StmtKind;
    let stmts = &a.stmts;
    let fns: Vec<Option<usize>> = stmts
        .iter()
        .map(|s| {
            s.heads.iter().find_map(|&at| {
                ctx.symbol_at(doc, at)
                    .and_then(|sym| ctx.resolve(sym, doc, at))
                    .filter(|&i| ctx.is_graph(i))
            })
        })
        .collect();
    let mut carried: HashSet<&str> = a.binds.iter().map(String::as_str).collect();
    let mut receives = Vec::with_capacity(stmts.len());
    for s in stmts {
        let r = s.uses.iter().any(|u| carried.contains(u.as_str()));
        if r && let StmtKind::Let(names) = &s.kind {
            carried.extend(names.iter().map(String::as_str));
        }
        receives.push(r);
    }
    let pick = |ks: Vec<usize>| -> Option<usize> {
        if let [k] = ks.as_slice() {
            return fns[*k];
        }
        match ks
            .into_iter()
            .filter(|&k| receives[k])
            .collect::<Vec<_>>()
            .as_slice()
        {
            [k] => fns[*k],
            _ => None,
        }
    };
    let last = stmts.len().checked_sub(1)?;
    // another statement returns a value of its own made with calls that are not shared steps
    let other_exit = || {
        (0..last).any(|k| {
            stmts[k].returns
                && ctx
                    .functions_in(doc, stmts[k].range)
                    .iter()
                    .any(|(_, i)| !shared.contains(i))
        })
    };
    let mut value_lets = false;
    if stmts[last].kind == StmtKind::Value {
        if fns[last].is_some() {
            return fns[last];
        }
        // the last expression chooses among calls of its own (`if s { a(&x) } else { b(&x) }`): the
        // `let` lines prepare their arguments
        if ctx
            .functions_in(doc, stmts[last].range)
            .iter()
            .any(|(_, i)| !shared.contains(i))
        {
            return None;
        }
        let flow = value_flow(ctx, doc, stmts, &fns, shared, last);
        if flow.choice {
            return None;
        }
        // a call that formats another one's result (`normalize(&downloaded.path)`) drops out
        let ks: Vec<usize> = flow
            .calls
            .iter()
            .copied()
            .filter(|&k| {
                !value_flow(ctx, doc, stmts, &fns, shared, k)
                    .calls
                    .iter()
                    .any(|j| flow.calls.contains(j))
            })
            .collect();
        if !ks.is_empty() {
            let distinct: HashSet<Option<usize>> = ks.iter().map(|&k| fns[k]).collect();
            let h = if distinct.len() == 1 {
                fns[ks[0]]
            } else {
                pick(ks)
            };
            return h.filter(|_| !other_exit());
        }
        value_lets = flow.lets;
    }
    let ks: Vec<usize> = (0..stmts.len())
        .filter(|&k| {
            stmts[k].kind == StmtKind::Dropped && fns[k].is_some_and(|f| !shared.contains(&f))
        })
        .collect();
    if !ks.is_empty() {
        return pick(ks).filter(|_| !(value_lets && other_exit()));
    }
    // a value made of what the `let` lines hold (`Ok(Self::Search(SearchRequest { query, … }))`)
    // is built in place
    if value_lets {
        return None;
    }
    let known: HashSet<usize> = fns.iter().flatten().chain(shared).copied().collect();
    if ctx
        .functions_in(doc, a.body)
        .iter()
        .any(|(_, i)| !known.contains(i))
    {
        return None;
    }
    let ks: Vec<usize> = (0..stmts.len())
        .filter(|&k| {
            fns[k].is_some_and(|f| !shared.contains(&f))
                && matches!(stmts[k].kind, StmtKind::Let(_))
        })
        .collect();
    pick(ks)
}

/// The function a `match` arm hands the work to (the rule of [`block_handler`] for a block of
/// several statements). `None`: the arm's code is written in place. The clap and MCP adapters both
/// pick handlers this way.
/// The shared steps are given: the clap adapter takes [`shared_calls`] of the arm's own match, the
/// MCP adapter also counts the arms of the other matches on the same tool names (the argument
/// checks run before the dispatch).
pub(crate) fn arm_handler_shared(
    ctx: &Ctx,
    doc: usize,
    a: &crate::syntax::Arm,
    shared: &HashSet<usize>,
) -> Option<usize> {
    if !a.stmts.is_empty() {
        block_handler(ctx, doc, a, shared)
    } else if a.inline {
        None
    } else {
        ctx.functions_in(doc, a.body).first().map(|&(_, i)| i)
    }
}

/// A method of an impl of a generated server trait: (module, service, method, label, handler,
/// doc, where the method name is written).
type TonicImpl = (String, String, String, String, usize, usize, Pos);

/// A served gRPC method: (module, service, method, label, handler).
type Rpc = (String, String, String, String, usize);

/// What the scan of every call collects, for the stages after it.
struct Scan {
    f: Found,
    routes: Vec<Route>,
    wraps: Vec<Wrap>,
    layers: Vec<Layer>,
    sends: Vec<ChanSend>,
    recv_typed: Vec<ChanRecv>,
    receivers: Vec<usize>,
    requests: Vec<(usize, usize, Pos, String)>,
    // actix-web: (doc, range, path) of `route(path, …)` arguments and `resource(path)` chains
    leaves: Vec<(usize, Range, String)>,
    actix: Vec<ActixReg>,
    // Workspace methods that pass their message parameter to a channel field.
    send_wrappers: HashMap<usize, bool>,
    // gRPC client calls: (doc, from, at, module, service, method)
    rpc_calls: Vec<(usize, usize, Pos, String, String, String)>,
    // spawn calls: (doc, where the name is written, arguments)
    spawns: Vec<(usize, Pos, Vec<Range>)>,
    // generated servers and the type each is built over: (module, service) → types
    // (`PointsServer::new(PointsTelemetryWrapper::new(s))` → PointsTelemetryWrapper)
    servers: HashMap<(String, String), HashSet<String>>,
    // actix-web route attributes: handler → (verb, path, attribute position)
    attr_routes: HashMap<usize, AttrRoutes>,
    registered: HashSet<usize>,
}

/// A call under the scan: where it is, what it resolves to, and whether tests contain it.
struct CallCtx<'a> {
    doc: usize,
    syn: &'a crate::syntax::Syntax,
    c: &'a crate::syntax::Call,
    raw: &'a str,
    sym: &'a Symbol,
    name: &'a str,
    pkg: &'a str,
    /// routers that tests build are not the program's entry points
    in_tests: bool,
}

impl CallCtx<'_> {
    /// The string literal written inside `r`, if any.
    fn string_in(&self, r: Range) -> Option<String> {
        self.syn
            .strings
            .iter()
            .find(|(at, _)| r.contains(*at))
            .map(|(_, s)| s.clone())
    }
}

pub(crate) fn find(ctx: &Ctx, chan_origins: &crate::context::ChanOrigins) -> Found {
    let docs = ctx.ix.documents.len();
    let mut scan = Scan {
        f: Found {
            skip: HashSet::new(),
            spawn: vec![Vec::new(); docs],
            extra: Vec::new(),
            chan_sites: Vec::new(),
            commands: Vec::new(),
            cli_subcommands: Vec::new(),
            report: AdapterReport::default(),
        },
        routes: Vec::new(),
        wraps: Vec::new(),
        layers: Vec::new(),
        sends: Vec::new(),
        send_wrappers: HashMap::new(),
        recv_typed: Vec::new(),
        receivers: Vec::new(),
        requests: Vec::new(),
        leaves: Vec::new(),
        actix: Vec::new(),
        rpc_calls: Vec::new(),
        spawns: Vec::new(),
        servers: HashMap::new(),
        attr_routes: attr_route_table(ctx),
        registered: HashSet::new(),
    };
    scan_calls(ctx, &mut scan);
    spawn_wrappers(ctx, &mut scan);
    actix_routes(ctx, &mut scan);
    let route_list = http_commands(ctx, &mut scan);
    let rpcs = tonic_commands(ctx, &mut scan);
    rpc_edges(ctx, &mut scan, &rpcs);
    clap_commands(ctx, &mut scan.f);
    export_commands(ctx, &mut scan.f);
    timer_commands(ctx, &mut scan);
    channel_edges(ctx, &mut scan, chan_origins);
    client_edges(ctx, &mut scan, &route_list);
    crate::mcp::find(ctx, &mut scan.f);
    scan.f
}

/// Stage 1: the route attributes of actix-web handlers, by handler.
fn attr_route_table(ctx: &Ctx) -> HashMap<usize, AttrRoutes> {
    let mut attr_routes: HashMap<usize, AttrRoutes> = HashMap::new();
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        for r in &syn.attr_routes {
            let actix_attr = ctx
                .symbol_at(doc, r.attr_at)
                .and_then(Symbol::parse)
                .is_some_and(|s| s.package.starts_with("actix-web"));
            let Some(h) = ctx.def_at(doc, r.at).filter(|_| actix_attr) else {
                continue;
            };
            for v in &r.verbs {
                attr_routes.entry(h).or_default().push((
                    v.to_uppercase(),
                    r.path.clone(),
                    doc,
                    r.attr_at,
                ));
            }
        }
    }
    attr_routes
}

/// Stage 2: walks every call of every document and files it under the adapter that reads it
/// (axum, actix-web, tonic, spawns, channels, HTTP clients).
fn scan_calls(ctx: &Ctx, s: &mut Scan) {
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        for c in &syn.calls {
            let Some(raw) = ctx.symbol_at(doc, c.at) else {
                continue;
            };
            let Some(sym) = Symbol::parse(raw) else {
                continue;
            };
            let cs = CallCtx {
                doc,
                syn,
                c,
                raw,
                sym: &sym,
                name: sym.method().unwrap_or_default(),
                pkg: sym.package.as_str(),
                in_tests: ctx.enclosing(doc, c.at).is_some_and(|i| !ctx.is_graph(i)),
            };
            if cs.pkg == "axum" {
                if !cs.in_tests {
                    axum_call(ctx, s, &cs);
                }
                continue;
            }
            if cs.pkg == "actix-web" {
                if !cs.in_tests {
                    actix_call(ctx, s, &cs);
                }
                continue;
            }
            if tonic_server_new(s, &cs)
                || tonic_client_call(ctx, s, &cs)
                || spawn_call(ctx, s, &cs)
                || channel_send(ctx, s, &cs)
                || channel_recv(ctx, s, &cs)
            {
                continue;
            }
            client_request(ctx, s, &cs);
        }
    }
}

/// An axum call: a route, a fallback or mounted service, a nest or merge, or a layer.
fn axum_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) {
    let (doc, c) = (cs.doc, cs.c);
    match (cs.name, c.args.as_slice()) {
        ("route", [path, router]) => axum_route(ctx, s, cs, *path, *router),
        // a fallback or a mounted service (`ServeDir`) without a workspace function
        // behind it: reported, not a command
        ("fallback" | "fallback_service", [arg]) if ctx.functions_in(doc, *arg).is_empty() => {
            s.routes.push(Route {
                doc,
                verb: "FALLBACK".into(),
                path: String::new(),
                at: c.at,
                handler: None,
                reg: c.at,
            });
        }
        ("nest_service" | "route_service", [path, arg])
            if ctx.functions_in(doc, *arg).is_empty() =>
        {
            if let Some(path) = cs.string_in(*path) {
                s.routes.push(Route {
                    doc,
                    verb: "SERVICE".into(),
                    path,
                    at: c.at,
                    handler: None,
                    reg: c.at,
                });
            }
        }
        ("nest", [path, router]) => {
            if let Some(prefix) = cs.string_in(*path) {
                s.wraps.push(Wrap {
                    doc,
                    prefix,
                    arg: *router,
                });
            }
        }
        ("merge", [router]) => s.wraps.push(Wrap {
            doc,
            prefix: String::new(),
            arg: *router,
        }),
        ("layer" | "route_layer", [arg]) => {
            let middleware: Vec<usize> = passed_functions(ctx, doc, cs.syn, *arg)
                .into_iter()
                .map(|(at, i)| {
                    s.f.skip.insert((doc, at));
                    i
                })
                .collect();
            if !middleware.is_empty() {
                s.layers.push(Layer {
                    doc,
                    receiver: Range {
                        start: c.range.start,
                        end: c.at,
                    },
                    middleware,
                });
            }
        }
        _ => {}
    }
}

/// An axum `route(path, router)`: one route per verb of the method router written in it.
fn axum_route(ctx: &Ctx, s: &mut Scan, cs: &CallCtx, path: Range, router: Range) {
    let (doc, c, syn) = (cs.doc, cs.c, cs.syn);
    let Some(path) = cs.string_in(path) else {
        return;
    };
    let mut verbs = 0;
    for m in syn.calls.iter().filter(|m| router.contains(m.at)) {
        let Some(mraw) = ctx.symbol_at(doc, m.at) else {
            continue;
        };
        let verb = m.name.as_str();
        if !mraw.contains("method_routing") || !VERBS.contains(&verb) {
            continue;
        }
        verbs += 1;
        let Some(arg) = m.args.first() else { continue };
        let handler = ctx.functions_in(doc, *arg).first().copied();
        if let Some((at, _)) = handler {
            s.f.skip.insert((doc, at));
        }
        s.routes.push(Route {
            doc,
            verb: verb.to_uppercase(),
            path: path.clone(),
            at: handler.map_or(m.at, |h| h.0),
            handler: handler.map(|h| h.1),
            reg: c.at,
        });
    }
    if verbs > 0 {
        return;
    }
    axum_helper_route(ctx, s, cs, &path, router);
}

// `route("/x", get_or_post(handler))`: a workspace function that builds the
// method router gives the verbs, the route's own argument the handler
fn axum_helper_route(ctx: &Ctx, s: &mut Scan, cs: &CallCtx, path: &str, router: Range) {
    let (doc, c, syn) = (cs.doc, cs.c, cs.syn);
    for m in syn.calls.iter().filter(|m| router.contains(m.at)) {
        let Some(helper) = ctx
            .symbol_at(doc, m.at)
            .and_then(|raw| ctx.resolve(raw, doc, m.at))
            .filter(|&h| ctx.is_graph(h))
        else {
            continue;
        };
        let hv = helper_verbs(ctx, helper);
        if hv.is_empty() {
            continue;
        }
        let handler = m
            .args
            .iter()
            .find_map(|a| ctx.functions_in(doc, *a).first().copied());
        if let Some((at, _)) = handler {
            s.f.skip.insert((doc, at));
        }
        for verb in hv {
            s.routes.push(Route {
                doc,
                verb,
                path: path.to_owned(),
                at: handler.map_or(m.at, |h| h.0),
                handler: handler.map(|h| h.1),
                reg: c.at,
            });
        }
        break;
    }
}

/// An actix-web call: a scope, a resource or route, a configure or service, a wrap, or a `to`.
fn actix_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) {
    let (doc, c, name) = (cs.doc, cs.c, cs.name);
    match (name, c.args.as_slice()) {
        ("scope", [path]) => {
            if let Some(prefix) = cs.string_in(*path) {
                s.wraps.push(Wrap {
                    doc,
                    prefix,
                    arg: chain_extent(&cs.syn.calls, c),
                });
            }
        }
        ("resource", [path]) => {
            if let Some(p) = cs.string_in(*path) {
                s.leaves.push((doc, chain_extent(&cs.syn.calls, c), p));
            }
        }
        ("route", [path, route]) => {
            if let Some(p) = cs.string_in(*path) {
                s.leaves.push((doc, *route, p));
            }
        }
        ("configure" | "service", [arg]) => {
            s.wraps.push(Wrap {
                doc,
                prefix: String::new(),
                arg: *arg,
            });
            if name == "service" {
                for (at, h) in ctx.functions_in(doc, *arg) {
                    // the argument itself, not a service() further down in it
                    let nested = cs
                        .syn
                        .calls
                        .iter()
                        .any(|o| arg.contains(o.range.start) && o.range.contains(at));
                    if s.attr_routes.contains_key(&h) && !nested {
                        s.f.skip.insert((doc, at));
                        s.registered.insert(h);
                        s.actix.push(ActixReg::Attr {
                            doc,
                            at,
                            handler: h,
                        });
                    }
                }
            }
        }
        ("wrap", [arg]) => {
            let middleware: Vec<usize> = passed_functions(ctx, doc, cs.syn, *arg)
                .into_iter()
                .map(|(at, i)| {
                    s.f.skip.insert((doc, at));
                    i
                })
                .collect();
            if !middleware.is_empty() {
                // a wrap covers everything registered on the scope or app, before or after it
                s.layers.push(Layer {
                    doc,
                    receiver: chain_extent(&cs.syn.calls, c),
                    middleware,
                });
            }
        }
        ("to", [arg]) => s.actix.push(ActixReg::To {
            doc,
            at: c.at,
            root: c.range.start,
            arg: *arg,
        }),
        _ => {}
    }
}

/// A generated tonic server's constructor: records the type the server is built over.
fn tonic_server_new(s: &mut Scan, cs: &CallCtx) -> bool {
    if let Some(module) = tonic_module(cs.sym, "_server")
        && let Some((ty, _)) = cs.sym.impl_of()
        && let Some(service) = crate::symbol::short_type(ty).strip_suffix("Server")
        && TONIC_SERVER_NEW.contains(&cs.name)
    {
        if !cs.in_tests
            && let Some(t) = &cs.c.arg_type
        {
            s.servers
                .entry((module.to_string(), service.to_string()))
                .or_default()
                .insert(t.clone());
        }
        return true;
    }
    false
}

// the service methods are inherent methods of the generated client; `clone()` and
// other trait methods on it are not calls to the server
fn tonic_client_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
    if let Some(module) = tonic_module(cs.sym, "_client")
        && let Some((ty, None)) = cs.sym.impl_of()
        && let Some(service) = crate::symbol::short_type(ty).strip_suffix("Client")
        && !TONIC_CLIENT_SETUP.contains(&cs.name)
        && let Some(from) = ctx.enclosing(cs.doc, cs.c.at).filter(|&i| ctx.is_graph(i))
    {
        s.rpc_calls.push((
            cs.doc,
            from,
            cs.c.at,
            module.to_string(),
            service.to_string(),
            cs.name.to_string(),
        ));
        return true;
    }
    false
}

/// A spawn call: its arguments are registered, not called, where it is written.
fn spawn_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
    if cs.pkg == "std" && cs.raw.contains("thread/") && cs.name == "spawn_scoped" {
        let deferred: Vec<Range> = deferred_spawn_range(ctx, cs.doc, cs.syn, cs.c, 1)
            .into_iter()
            .collect();
        s.f.spawn[cs.doc].extend(deferred.iter().copied());
        s.spawns.push((cs.doc, cs.c.at, deferred));
        return true;
    }
    if SPAWN_CRATES.contains(&cs.pkg)
        && SPAWN_NAMES.contains(&cs.name)
        && !cs.raw.contains("process/")
    {
        // std threads take FnOnce. A factory or argument expression is evaluated
        // on the submitting thread before its returned closure can run.
        let deferred = if cs.pkg == "std" && cs.raw.contains("thread/") {
            (0..cs.c.args.len())
                .filter_map(|i| deferred_spawn_range(ctx, cs.doc, cs.syn, cs.c, i))
                .collect()
        } else {
            cs.c.args.clone()
        };
        s.f.spawn[cs.doc].extend(deferred.iter().copied());
        s.spawns.push((cs.doc, cs.c.at, deferred));
        return true;
    }
    false
}

/// The SCIP local symbol written at `at` in `doc`.
fn local_sym_at<'a>(ctx: &'a Ctx, doc: usize, at: Pos) -> Option<&'a str> {
    let occ = &ctx.ix.documents[doc].local_occ;
    let i = occ.partition_point(|(q, _, _)| *q < at);
    occ.get(i)
        .filter(|(q, _, _)| *q == at)
        .map(|(_, s, _)| &**s)
}

fn is_catch_unwind(raw: &str, sym: &Symbol) -> bool {
    matches!(sym.package.as_str(), "std" | "core")
        && raw.contains("panic/")
        && sym.method() == Some("catch_unwind")
}

fn is_assert_unwind_safe(raw: &str, sym: &Symbol) -> bool {
    matches!(sym.package.as_str(), "std" | "core") && raw.contains("AssertUnwindSafe")
}

fn is_box_new(raw: &str, sym: &Symbol) -> bool {
    matches!(sym.package.as_str(), "alloc" | "std")
        && raw.contains("Box")
        && sym.method() == Some("new")
}

/// Unwraps transparent wrapper calls (`Box::new`, and optionally `AssertUnwindSafe`) around a
/// local variable reference.
fn unwrap_task_local(
    ctx: &Ctx,
    doc: usize,
    shape: &crate::syntax::Shape,
    allow_unwind_safe: bool,
) -> Option<Pos> {
    use crate::syntax::Shape;
    match shape.without_try() {
        Shape::Local(pos) => Some(*pos),
        Shape::CallPath(wrap_at, Some(inner)) => {
            let raw = ctx.symbol_at(doc, *wrap_at)?;
            let sym = Symbol::parse(raw)?;
            if is_box_new(raw, &sym) || (allow_unwind_safe && is_assert_unwind_safe(raw, &sym)) {
                unwrap_task_local(ctx, doc, inner, allow_unwind_safe)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Maps a callee's `FnSig::inputs` parameter index to the argument index in `call.args`.
fn call_arg_index(method: bool, callee_has_self: bool, param_idx: usize) -> Option<usize> {
    if method {
        (callee_has_self && param_idx > 0).then(|| param_idx - 1)
    } else {
        Some(param_idx)
    }
}

/// For an argument passed to a spawn wrapper's task parameter, returns the deferred source range
/// that runs on the spawned thread: the body of a closure/`async` block (directly or inside
/// `Box::new`), or a bare function-item path passed as a value. Expressions evaluated before the
/// call (e.g. `make_task(prep())`) return `None`.
fn deferred_spawn_range(
    ctx: &Ctx,
    doc: usize,
    syn: &crate::syntax::Syntax,
    c: &crate::syntax::Call,
    arg_idx: usize,
) -> Option<Range> {
    use crate::syntax::Shape;
    let lookup = |call_at: Pos, idx: usize| -> Option<Range> {
        let i = syn
            .deferred_args
            .partition_point(|&(at, k, _)| (at, k) < (call_at, idx));
        syn.deferred_args
            .get(i)
            .filter(|&&(at, k, _)| at == call_at && k == idx)
            .map(|&(_, _, r)| r)
    };
    if let Some(body) = lookup(c.at, arg_idx) {
        return Some(body);
    }
    match c.shapes.get(arg_idx)?.without_try() {
        Shape::CallPath(inner_at, _) => {
            let raw = ctx.symbol_at(doc, *inner_at)?;
            let sym = Symbol::parse(raw)?;
            is_box_new(raw, &sym)
                .then(|| lookup(*inner_at, 0))
                .flatten()
        }
        Shape::Local(p) | Shape::Named(p) => {
            let raw = ctx.symbol_at(doc, *p)?;
            let f = ctx.resolve(raw, doc, *p)?;
            ctx.is_graph(f)
                .then(|| c.args.get(arg_idx).copied())
                .flatten()
        }
        _ => None,
    }
}

/// Stage 2b: identifies workspace wrapper functions that execute one of their callable parameters
/// inside a spawned thread/task (directly, via `catch_unwind` / `AssertUnwindSafe`, or by
/// forwarding to another spawn wrapper) and marks only the corresponding deferred task argument at
/// each call site as a `spawn` boundary.
fn spawn_wrappers(ctx: &Ctx, s: &mut Scan) {
    if s.spawns.is_empty() {
        return;
    }

    struct FnParams<'a> {
        func: usize,
        doc: usize,
        range: Range,
        param_map: HashMap<&'a str, usize>,
    }

    let mut fn_params: Vec<FnParams<'_>> = Vec::new();
    let mut has_self_map: HashMap<usize, bool> = HashMap::new();
    for f in 0..ctx.def_count() {
        if !ctx.is_graph(f) {
            continue;
        }
        let doc = ctx.doc_of(f);
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let fn_at = ctx.fn_at(f);
        let Some(sig) = syn.fn_sigs.iter().find(|sig| sig.at == fn_at) else {
            continue;
        };
        let has_self = sig.inputs.first().is_some_and(|i| i.is_self);
        has_self_map.insert(f, has_self);
        let mut param_map: HashMap<&str, usize> = HashMap::new();
        for (idx, input) in sig.inputs.iter().enumerate() {
            if input.is_self {
                continue;
            }
            if let Some(at) = input.at
                && let Some(sym) = local_sym_at(ctx, doc, at)
            {
                param_map.insert(sym, idx);
            }
        }
        if param_map.is_empty() {
            continue;
        }
        let range = ctx.range(f);
        // Propagate simple local aliases (`let work = task;`, `let g = AssertUnwindSafe(task);`).
        let mut alias_changed = true;
        while alias_changed {
            alias_changed = false;
            for &(lhs, rhs, wrap) in &syn.local_aliases {
                if !range.contains(lhs) {
                    continue;
                }
                if let Some(wrap_at) = wrap {
                    let allowed = ctx
                        .symbol_at(doc, wrap_at)
                        .and_then(|raw| Symbol::parse(raw).map(|sym| (raw, sym)))
                        .is_some_and(|(raw, sym)| {
                            is_assert_unwind_safe(raw, &sym) || is_box_new(raw, &sym)
                        });
                    if !allowed {
                        continue;
                    }
                }
                if let Some(&p_idx) = local_sym_at(ctx, doc, rhs).and_then(|r| param_map.get(r))
                    && let Some(lhs_sym) = local_sym_at(ctx, doc, lhs)
                    && !param_map.contains_key(lhs_sym)
                {
                    param_map.insert(lhs_sym, p_idx);
                    alias_changed = true;
                }
            }
        }
        fn_params.push(FnParams {
            func: f,
            doc,
            range,
            param_map,
        });
    }

    let direct_spawns: HashSet<(usize, Pos)> = s.spawns.iter().map(|&(d, at, _)| (d, at)).collect();
    let mut wrappers: HashMap<usize, Vec<usize>> = HashMap::new();

    for _ in 0..8 {
        let mut changed = false;
        for fp in &fn_params {
            let Some(syn) = &ctx.syntax[fp.doc] else {
                continue;
            };
            let active_spawns: Vec<Range> = s.f.spawn[fp.doc]
                .iter()
                .copied()
                .filter(|r| fp.range.contains(r.start))
                .collect();
            let mut found_params: Vec<usize> = Vec::new();
            let mut mark = |p_idx: usize| {
                if !found_params.contains(&p_idx) {
                    found_params.push(p_idx);
                }
            };

            let start = syn.calls.partition_point(|c| c.at < fp.range.start);
            for c in syn.calls[start..]
                .iter()
                .take_while(|c| fp.range.contains(c.at))
            {
                // 1. Direct spawn API taking the parameter as its task argument (`spawn(task)`).
                if direct_spawns.contains(&(fp.doc, c.at)) {
                    for shape in &c.shapes {
                        if let Some(pos) = unwrap_task_local(ctx, fp.doc, shape, false)
                            && let Some(&p_idx) =
                                local_sym_at(ctx, fp.doc, pos).and_then(|ls| fp.param_map.get(ls))
                        {
                            mark(p_idx);
                        }
                    }
                    continue;
                }

                let in_spawn = active_spawns.iter().any(|r| r.contains(c.at));
                if in_spawn {
                    // 2. Direct invocation of the task parameter inside a spawned body (`task()`).
                    if !c.method
                        && c.qual.is_none()
                        && ctx.symbol_at(fp.doc, c.at).is_none()
                        && let Some(&p_idx) =
                            local_sym_at(ctx, fp.doc, c.at).and_then(|ls| fp.param_map.get(ls))
                    {
                        mark(p_idx);
                        continue;
                    }
                    // 3. `std::panic::catch_unwind(task)` or `catch_unwind(AssertUnwindSafe(task))`.
                    if let Some(raw) = ctx.symbol_at(fp.doc, c.at)
                        && let Some(sym) = Symbol::parse(raw)
                        && is_catch_unwind(raw, &sym)
                        && let Some(shape) = c.shapes.first()
                        && let Some(pos) = unwrap_task_local(ctx, fp.doc, shape, true)
                        && let Some(&p_idx) =
                            local_sym_at(ctx, fp.doc, pos).and_then(|ls| fp.param_map.get(ls))
                    {
                        mark(p_idx);
                        continue;
                    }
                }

                // 4. Forwarding the task parameter to an already-known spawn wrapper.
                if let Some(raw) = ctx.symbol_at(fp.doc, c.at)
                    && let Some(callee) = ctx.resolve(raw, fp.doc, c.at)
                    && let Some(callee_params) = wrappers.get(&callee)
                {
                    let callee_has_self = has_self_map.get(&callee).copied().unwrap_or(false);
                    for &cp in callee_params {
                        if let Some(arg_idx) = call_arg_index(c.method, callee_has_self, cp)
                            && let Some(shape) = c.shapes.get(arg_idx)
                            && let Some(pos) = unwrap_task_local(ctx, fp.doc, shape, false)
                            && let Some(&p_idx) =
                                local_sym_at(ctx, fp.doc, pos).and_then(|ls| fp.param_map.get(ls))
                        {
                            mark(p_idx);
                        }
                    }
                }
            }

            // 5. Awaiting a future parameter inside a spawned async body (`fut.await`).
            if !active_spawns.is_empty() {
                for &at in &syn.local_awaits {
                    if fp.range.contains(at)
                        && active_spawns.iter().any(|r| r.contains(at))
                        && let Some(&p_idx) =
                            local_sym_at(ctx, fp.doc, at).and_then(|ls| fp.param_map.get(ls))
                    {
                        mark(p_idx);
                    }
                }
            }

            if !found_params.is_empty() {
                let entry = wrappers.entry(fp.func).or_default();
                for p_idx in found_params {
                    if !entry.contains(&p_idx) {
                        entry.push(p_idx);
                        changed = true;
                    }
                }
                entry.sort_unstable();
            }
        }

        if wrappers.is_empty() {
            break;
        }

        // Apply discovered wrappers to every call site in the workspace.
        for doc in 0..ctx.ix.documents.len() {
            let Some(syn) = &ctx.syntax[doc] else {
                continue;
            };
            for c in &syn.calls {
                if s.f.skip.contains(&(doc, c.at)) {
                    continue;
                }
                let Some(callee) = ctx
                    .symbol_at(doc, c.at)
                    .and_then(|raw| ctx.resolve(raw, doc, c.at))
                else {
                    continue;
                };
                let Some(callee_params) = wrappers.get(&callee) else {
                    continue;
                };
                let callee_has_self = has_self_map.get(&callee).copied().unwrap_or(false);
                for &cp in callee_params {
                    let Some(arg_idx) = call_arg_index(c.method, callee_has_self, cp) else {
                        continue;
                    };
                    if let Some(body) = deferred_spawn_range(ctx, doc, syn, c, arg_idx)
                        && !s.f.spawn[doc].contains(&body)
                    {
                        s.f.spawn[doc].push(body);
                        s.spawns.push((doc, c.at, vec![body]));
                        changed = true;
                    }
                }
            }
        }

        if !changed {
            break;
        }
    }
}

/// Does this workspace method forward its sole message parameter to a channel on `self`?
fn forwards_channel_send(ctx: &Ctx, callee: usize) -> bool {
    let doc = ctx.doc_of(callee);
    let Some(syn) = &ctx.syntax[doc] else {
        return false;
    };
    let Some(sig) = syn.fn_sig_at(ctx.defs[callee].at) else {
        return false;
    };
    let [receiver, message] = sig.inputs.as_slice() else {
        return false;
    };
    // Only substitute the receiver's first type argument when the wrapper really forwards it.
    let Some(owner) = syn.impls.iter().find(|i| i.range.contains(sig.at)) else {
        return false;
    };
    let crate::syntax::TyRaw::Path { args, .. } = &owner.self_ty else {
        return false;
    };
    if !matches!((args.as_slice(), &message.ty),
        ([crate::syntax::TyRaw::Path { name: arg, .. }], crate::syntax::TyRaw::Path { name, .. }) if arg == name)
    {
        return false;
    }
    let Some(param) = message.at.and_then(|at| local_sym_at(ctx, doc, at)) else {
        return false;
    };
    let range = ctx.range(callee);
    let first = syn.calls.partition_point(|c| c.at < range.start);
    receiver.is_self
        && syn.calls[first..]
            .iter()
            .take_while(|c| range.contains(c.at))
            .any(|c| {
                let Some(crate::syntax::Shape::Local(at)) = c.shapes.first() else {
                    return false;
                };
                SEND_NAMES.contains(&c.name.as_str())
                    && local_sym_at(ctx, doc, *at) == Some(param)
                    && !syn
                        .callable
                        .closures
                        .iter()
                        .any(|cl| cl.body.contains(c.at))
                    && c.recv
                        .as_ref()
                        .is_some_and(|r| shape_is_self_field(ctx, doc, r))
                    && ctx.symbol_at(doc, c.at).is_some_and(|raw| {
                        Symbol::parse(raw).is_some_and(|sym| is_channel(raw, &sym))
                    })
            })
}

/// A channel send: noted with the type of the message it sends.
fn channel_send(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
    let (doc, c, name) = (cs.doc, cs.c, cs.name);
    if SEND_NAMES.contains(&name)
        && (is_channel(cs.raw, cs.sym)
            || (c.method
                && ctx.resolve(cs.raw, doc, c.at).is_some_and(|callee| {
                    *s.send_wrappers
                        .entry(callee)
                        .or_insert_with(|| forwards_channel_send(ctx, callee))
                })))
    {
        if let Some(from) = ctx.enclosing(doc, c.at).filter(|&i| ctx.is_graph(i)) {
            match send_msg_type(ctx, doc, c) {
                Some(MsgType::Named {
                    name,
                    symbol,
                    field_sym,
                }) => s.sends.push(ChanSend {
                    doc,
                    from,
                    at: c.at,
                    name,
                    exact: symbol,
                    field_sym,
                    recv_shape: c.recv.clone(),
                }),
                Some(MsgType::Signal) => s.f.report.signal_channels += 1,
                None => s.f.report.unknown_messages += 1,
            }
        }
        return true;
    }
    false
}

/// A channel receive: noted with the type of the message it receives, or as an untyped receiver.
fn channel_recv(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
    let (doc, c) = (cs.doc, cs.c);
    if is_channel_recv(cs.raw, cs.sym, cs.name) {
        if let Some(g) = ctx.enclosing(doc, c.at).filter(|&i| ctx.is_graph(i)) {
            match recv_msg_type(ctx, doc, c) {
                RecvType::Named { name, field_sym } => {
                    s.recv_typed.push(ChanRecv {
                        doc,
                        func: g,
                        name,
                        field_sym,
                        recv_shape: c.recv.clone(),
                    });
                }
                RecvType::Ignored => {}
                RecvType::Unknown => s.receivers.push(g),
            }
        }
        return true;
    }
    false
}

/// An HTTP client call: noted with the function that makes the request.
fn client_request(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) {
    if CLIENT_CRATES.contains(&cs.pkg)
        && VERBS[..6].contains(&cs.name)
        && let Some(from) = ctx.enclosing(cs.doc, cs.c.at).filter(|&i| ctx.is_graph(i))
    {
        s.requests
            .push((cs.doc, from, cs.c.at, cs.name.to_uppercase()));
    }
}

/// Stage 3: gives each actix-web `.to(handler)` its path and verb, and keeps the routes of
/// attribute handlers that no `service()` registers.
fn actix_routes(ctx: &Ctx, s: &mut Scan) {
    let Scan {
        f,
        routes,
        leaves,
        actix,
        attr_routes,
        registered,
        ..
    } = s;
    // actix-web: each `.to(handler)` takes its path from the `route` or `resource` around it and
    // its verb from the `web::get()` its chain starts with
    for reg in std::mem::take(actix) {
        match reg {
            ActixReg::To {
                doc,
                at: to,
                root,
                arg,
            } => {
                let Some(syn) = &ctx.syntax[doc] else {
                    continue;
                };
                let verb = syn
                    .calls
                    .iter()
                    .filter(|v| v.range.start == root && VERBS[..6].contains(&v.name.as_str()))
                    .find(|v| {
                        ctx.symbol_at(doc, v.at)
                            .is_some_and(|raw| raw.ends_with(&format!("web/{}().", v.name)))
                    })
                    .map_or_else(|| "ANY".to_string(), |v| v.name.to_uppercase());
                let Some((_, _, path)) = leaves
                    .iter()
                    .filter(|(d, r, _)| *d == doc && r.contains(to))
                    .max_by_key(|(_, r, _)| r.start)
                else {
                    continue;
                };
                let handler = ctx.functions_in(doc, arg).first().copied();
                if let Some((at, _)) = handler {
                    f.skip.insert((doc, at));
                }
                let at = handler.map_or(to, |h| h.0);
                routes.push(Route {
                    doc,
                    verb,
                    path: path.clone(),
                    at,
                    handler: handler.map(|h| h.1),
                    reg: at,
                });
            }
            ActixReg::Attr { doc, at, handler } => {
                for (verb, path, _, _) in &attr_routes[&handler] {
                    routes.push(Route {
                        doc,
                        verb: verb.clone(),
                        path: path.clone(),
                        at,
                        handler: Some(handler),
                        reg: at,
                    });
                }
            }
        }
    }
    // a function with a route attribute that no service() in the index registers: keep the route
    // as the attribute writes it, without a prefix
    let mut unregistered: Vec<(&usize, &AttrRoutes)> = attr_routes
        .iter()
        .filter(|(h, _)| !registered.contains(*h))
        .collect();
    unregistered.sort_by_key(|(_, v)| v.first().map(|x| (x.2, x.3)));
    for (&handler, list) in unregistered {
        for (verb, path, doc, attr_at) in list {
            routes.push(Route {
                doc: *doc,
                verb: verb.clone(),
                path: path.clone(),
                at: *attr_at,
                handler: Some(handler),
                reg: *attr_at,
            });
        }
    }
}

/// The functions that build the nested routers around a router written at `at`, innermost first.
fn wrap_chain(ctx: &Ctx, wraps: &[Wrap], doc: usize, at: Pos) -> Vec<(usize, Pos)> {
    let mut out = vec![(doc, at)];
    let (mut d, mut p) = (doc, at);
    for _ in 0..8 {
        let Some(func) = ctx.enclosing(d, p) else {
            break;
        };
        let parent = wraps.iter().find_map(|w| {
            ctx.functions_in(w.doc, w.arg)
                .into_iter()
                .find(|&(_, i)| i == func)
                .map(|(pos, _)| (w.doc, pos))
        });
        let Some((d2, p2)) = parent else { break };
        if out.contains(&(d2, p2)) {
            break;
        }
        out.push((d2, p2));
        (d, p) = (d2, p2);
    }
    out
}

/// Stage 4: turns each route into an HTTP command with the prefixes of the nests around it, and
/// adds the edges of the middleware layered over it. Returns (verb, label, handler) per command.
fn http_commands(ctx: &Ctx, s: &mut Scan) -> Vec<(String, String, usize)> {
    let Scan {
        f,
        routes,
        wraps,
        layers,
        ..
    } = s;
    let mut route_list: Vec<(String, String, usize)> = Vec::new();
    for r in routes.iter() {
        let ch = wrap_chain(ctx, wraps, r.doc, r.at);
        let mut prefix = String::new();
        for &(d, p) in ch.iter().rev() {
            let mut ws: Vec<&Wrap> = wraps
                .iter()
                .filter(|w| w.doc == d && w.arg.contains(p))
                .collect();
            ws.sort_by_key(|w| w.arg.start);
            for w in ws {
                prefix = join_path(&prefix, &w.prefix);
            }
        }
        let label = join_path(&prefix, &r.path);
        let file = &ctx.ix.documents[r.doc].path;
        let Some(handler) = r.handler else {
            let label = if label.is_empty() && r.verb != "FALLBACK" {
                "\"\"".to_string()
            } else {
                label
            };
            let words: Vec<String> = [r.verb.clone(), label, format!("{file}:{}", r.reg.line + 1)]
                .into_iter()
                .filter(|w| !w.is_empty())
                .collect();
            f.report.inline_handlers.push(words.join(" "));
            continue;
        };
        let mut mws: Vec<usize> = Vec::new();
        for &(d, p) in &ch {
            for l in layers
                .iter()
                .filter(|l| l.doc == d && l.receiver.contains(p))
            {
                for &m in &l.middleware {
                    if !mws.contains(&m) && m != handler {
                        mws.push(m);
                    }
                }
            }
        }
        for m in mws {
            f.extra.push((
                handler,
                Site {
                    to: m,
                    kind: EdgeKind::Mw,
                    cond: None,
                    via: None,
                    inferred: false,
                    site: None,
                },
            ));
        }
        f.commands.push(Command {
            id: format!("{} {label}", r.verb),
            group: "HTTP API".into(),
            verb: r.verb.clone(),
            label: label.clone(),
            root: ctx.ids[handler].clone(),
            desc: ctx.summary(handler),
            reg: Some(format!("{file}:{}", r.reg.line + 1)),
        });
        route_list.push((r.verb.clone(), label, handler));
        f.report.routes += 1;
    }
    route_list
}

/// The methods of impls of a generated server trait that take a tonic::Request.
fn tonic_impls(ctx: &Ctx) -> Vec<TonicImpl> {
    let mut impls: Vec<TonicImpl> = Vec::new();
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        for ti in &syn.trait_impls {
            let Some(tr) = ctx.symbol_at(doc, ti.trait_at).and_then(Symbol::parse) else {
                continue;
            };
            let (Some(module), Some(Desc::Type(service))) =
                (tonic_module(&tr, "_server"), tr.descriptors.last())
            else {
                continue;
            };
            for (at, method, sig) in &ti.methods {
                let Some(i) = ctx.def_at(doc, *at) else {
                    continue;
                };
                let refs = &ctx.ix.documents[doc].refs;
                let from = refs.partition_point(|r| r.at < sig.start);
                let tonic_request = refs[from..]
                    .iter()
                    .take_while(|r| sig.contains(r.at))
                    .filter_map(|r| Symbol::parse(&r.symbol))
                    .any(|s| {
                        s.package == "tonic"
                            && s.descriptors.last() == Some(&Desc::Type("Request".into()))
                    });
                if !tonic_request {
                    continue;
                }
                let label = format!("{service}.{}", camel(method));
                impls.push((
                    module.to_string(),
                    service.clone(),
                    method.clone(),
                    label,
                    i,
                    doc,
                    *at,
                ));
            }
        }
    }
    impls
}

/// Stage 5: a command per gRPC method served, keeping the impl the server is built over when a
/// service has several. Returns the served methods.
fn tonic_commands(ctx: &Ctx, s: &mut Scan) -> Vec<Rpc> {
    let impls = tonic_impls(ctx);
    let Scan { f, servers, .. } = s;
    let mut rpcs: Vec<Rpc> = Vec::new();
    // A service with several impls (a wrapper that adds telemetry around the real one): the one
    // the server is built over is what tonic calls. Without such a constructor, all are kept and
    // the first one in file order wins as before
    let self_type = |i: usize| ctx.display(i).rsplit_once("::").map(|(t, _)| t.to_string());
    let over = |module: &str, service: &str| -> Option<&HashSet<String>> {
        let types = servers.get(&(module.to_string(), service.to_string()))?;
        impls
            .iter()
            .any(|(m, s, _, _, i, _, _)| {
                m == module && s == service && self_type(*i).is_some_and(|t| types.contains(&t))
            })
            .then_some(types)
    };
    for (module, service, method, label, i, doc, at) in &impls {
        if over(module, service)
            .is_some_and(|types| !self_type(*i).is_some_and(|t| types.contains(&t)))
        {
            continue;
        }
        let file = &ctx.ix.documents[*doc].path;
        f.commands.push(Command {
            id: format!("gRPC {label}"),
            group: "gRPC".into(),
            verb: "gRPC".into(),
            label: label.clone(),
            root: ctx.ids[*i].clone(),
            desc: ctx.summary(*i),
            reg: Some(format!("{file}:{}", at.line + 1)),
        });
        rpcs.push((
            module.clone(),
            service.clone(),
            method.clone(),
            label.clone(),
            *i,
        ));
        f.report.rpcs += 1;
    }
    rpcs
}

/// Stage 6: an edge from each gRPC client call to the method it calls.
fn rpc_edges(ctx: &Ctx, s: &mut Scan, rpcs: &[Rpc]) {
    let Scan { f, rpc_calls, .. } = s;
    for (doc, from, at, module, service, method) in std::mem::take(rpc_calls) {
        let hits: Vec<&Rpc> = rpcs
            .iter()
            .filter(|(m, s, n, _, _)| *m == module && *s == service && *n == method)
            .collect();
        // a call on another client type of that name is not ours to judge
        let known = rpcs.iter().any(|(m, s, ..)| *m == module && *s == service);
        if hits.is_empty() && known {
            f.report.unmatched_requests.push(format!(
                "gRPC {service}.{} ({}:{})",
                camel(&method),
                ctx.ix.documents[doc].path,
                at.line + 1
            ));
        }
        for (_, _, _, label, handler) in hits {
            let cond = ctx.cond_at(doc, at, from);
            f.extra.push((
                from,
                Site {
                    to: *handler,
                    kind: EdgeKind::Net,
                    cond,
                    via: Some(format!("gRPC {label} ⇢")),
                    inferred: true,
                    site: None,
                },
            ));
        }
    }
}

/// Subcommand variants, clap types and about texts of every package, keyed by (package, name).
struct ClapTables<'s> {
    variants: HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    types: HashMap<(String, String), &'s crate::syntax::ClapType>,
    abouts: HashMap<(String, String), String>,
}

/// What an arm of a `match` picks: (doc, arm, words after the binary, description, the variant
/// it picks) for each alternative of an arm that picks a subcommand.
struct Pick<'s> {
    doc: usize,
    arm: &'s crate::syntax::Arm,
    words: Vec<String>,
    desc: Option<String>,
    last: Option<*const crate::syntax::Variant>,
    /// the builder command it names (crate::clap_builder)
    node: Option<usize>,
}

/// // per arm that picks a subcommand: its alternatives; a flattened variant
/// // (`#[command(flatten)]`) adds no name
struct Alt<'v> {
    names: Vec<String>,
    desc: Option<String>,
    picked: Vec<&'v crate::syntax::Variant>,
}

/// An arm that picks subcommands, with its alternatives.
type NamedArm<'s> = (&'s crate::syntax::Arm, Vec<Alt<'s>>);

/// What one document's arms are read against.
struct ArmEnv<'s, 'e> {
    ctx: &'s Ctx<'s>,
    tree: &'e ClapTree,
    /// (document, arm start) of every builder dispatch, which the derive adapter leaves alone
    builder_arms: &'e HashSet<(usize, Pos)>,
    doc: usize,
    bin: String,
}

/// Stage 7a: the clap types, variants and about texts of every document.
fn clap_tables<'s>(ctx: &'s Ctx<'s>) -> ClapTables<'s> {
    let mut variants: HashMap<(String, String), Vec<&crate::syntax::Variant>> = HashMap::new();
    let mut clap_types: HashMap<(String, String), &crate::syntax::ClapType> = HashMap::new();
    let mut abouts: HashMap<(String, String), String> = HashMap::new();
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let pkg = ctx
            .ws
            .package_of(&ctx.ix.documents[doc].path)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        for v in &syn.variants {
            variants
                .entry((pkg.clone(), v.enum_name.clone()))
                .or_default()
                .push(v);
        }
        for t in &syn.clap_types {
            clap_types.entry((pkg.clone(), t.name.clone())).or_insert(t);
        }
        for (n, a) in &syn.abouts {
            abouts
                .entry((pkg.clone(), n.clone()))
                .or_insert_with(|| a.clone());
        }
    }
    ClapTables {
        variants,
        types: clap_types,
        abouts,
    }
}

/// The variant a pattern path names, looked up in the package that owns its enum.
fn variant_lookup<'s>(
    ctx: &Ctx,
    variants: &HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    doc: usize,
    pkg: &str,
    p: &crate::syntax::PatPath,
) -> Option<&'s crate::syntax::Variant> {
    let [.., e, v] = p.segs.as_slice() else {
        return None;
    };
    // the enum may be in another package (`uv-cli` for `uv`): the index says which
    let owner = ctx
        .symbol_at(doc, p.at)
        .and_then(Symbol::parse)
        .map(|s| s.package);
    let list = owner
        .as_deref()
        .and_then(|o| variants.get(&(o.to_string(), e.clone())))
        .or_else(|| variants.get(&(pkg.to_string(), e.clone())))?;
    list.iter().find(|x| &x.ident == v).copied()
}

/// Stage 7b: the arms of one document that pick subcommands (not builder dispatches, not tests),
/// without those that only match again on what an outer arm picked.
fn named_arms<'s>(
    env: &ArmEnv<'s, '_>,
    variants: &HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    syn: &'s crate::syntax::Syntax,
    pkg: &str,
) -> Vec<NamedArm<'s>> {
    let (ctx, doc, builder_arms) = (env.ctx, env.doc, env.builder_arms);
    let mut named: Vec<NamedArm> = Vec::new();
    for a in &syn.arms {
        // matches in test code check what the parser gives; they run nothing
        if ctx
            .enclosing(doc, a.range.start)
            .is_some_and(|i| !ctx.is_graph(i))
        {
            continue;
        }
        // a builder dispatch: crate::clap_builder names it
        if builder_arms.contains(&(doc, a.range.start)) {
            continue;
        }
        let alts: Vec<Alt> = a
            .alts
            .iter()
            .filter_map(|alt| {
                let picked: Vec<&crate::syntax::Variant> = alt
                    .iter()
                    .filter_map(|p| variant_lookup(ctx, variants, doc, pkg, p))
                    .collect();
                let desc = picked.last()?.doc.clone();
                let names = picked
                    .iter()
                    .filter(|v| !v.flatten)
                    .map(|v| v.name.clone())
                    .collect();
                Some(Alt {
                    names,
                    desc,
                    picked,
                })
            })
            .collect();
        if !alts.is_empty() {
            named.push((a, alts));
        }
    }
    // an arm inside another that matches again on what the outer one picked
    // (`v @ (Cmd::A(_) | Cmd::B(_)) => match v { Cmd::A(x) => … }`) picks nothing new
    let again: Vec<bool> = named
        .iter()
        .map(|(a, alts)| {
            let Some(first) = alts.iter().find_map(|x| x.picked.first()) else {
                return false;
            };
            named.iter().any(|(o, oalts)| {
                o.body.contains(a.range.start)
                    && o.range.start != a.range.start
                    && oalts
                        .iter()
                        .flat_map(|x| &x.picked)
                        .any(|v| std::ptr::eq(*v, *first))
            })
        })
        .collect();
    let mut again = again.into_iter();
    named.retain(|_| !again.next().unwrap_or(false));
    named
}

/// Stage 7c: the commands the arms pick, one per path from the top of the command line.
fn derive_picks<'s>(env: &ArmEnv<'s, '_>, named: &[NamedArm<'s>], picks: &mut Vec<Pick<'s>>) {
    let (tree, doc, bin) = (env.tree, env.doc, &env.bin);
    for (a, alts) in named {
        // the arm that holds further subcommands is not a command of its own
        if named
            .iter()
            .any(|(o, _)| a.body.contains(o.range.start) && o.range.start != a.range.start)
        {
            continue;
        }
        let mut parents: Vec<&(&crate::syntax::Arm, _)> = named
            .iter()
            .filter(|(o, _)| o.body.contains(a.range.start) && o.range.start != a.range.start)
            .collect();
        parents.sort_by_key(|(o, _)| o.range.start);
        // the names the enclosing arms pick, and the first variant they pick: where the path
        // from the top of the command line starts (none when an enclosing arm is a builder's)
        let mut outer: Vec<String> = Vec::new();
        let mut head: Option<Option<&crate::syntax::Variant>> = None;
        for (_, oalts) in parents {
            outer.extend(oalts[0].names.iter().cloned());
            head.get_or_insert(oalts[0].picked.first().copied());
        }
        for Alt {
            names,
            desc,
            picked,
        } in alts
        {
            if names.is_empty() {
                // only a flattened variant: its subcommands are matched elsewhere
                continue;
            }
            // a subcommand that holds subcommands of its own (`daemon` in `daemon run`) is a
            // group: the arm hands its subcommand on
            if picked
                .last()
                .is_some_and(|v| tree.groups.contains(&std::ptr::from_ref(*v)))
            {
                continue;
            }
            let mut tail = outer.clone();
            tail.extend(names.iter().cloned());
            // every path from a `Parser` down to the enum (one per parent when an enum is
            // used under several); without one, the binary and the names the arms give
            let tops = head
                .unwrap_or_else(|| picked.first().copied())
                .and_then(|v| tree.tops(v))
                .filter(|p| !p.is_empty());
            let lists: Vec<Vec<String>> = match tops {
                Some(tops) => {
                    let mut lists: Vec<Vec<String>> = Vec::new();
                    for (top, path) in tops {
                        let mut words = vec![top.clone().unwrap_or_else(|| bin.clone())];
                        words.extend(path.iter().cloned());
                        words.extend(tail.iter().cloned());
                        if !lists.contains(&words) {
                            lists.push(words);
                        }
                    }
                    lists
                }
                None => {
                    let mut words = vec![bin.clone()];
                    words.extend(tail);
                    vec![words]
                }
            };
            for words in lists {
                picks.push(Pick {
                    doc,
                    arm: a,
                    words,
                    desc: desc.clone(),
                    last: picked.last().map(|v| std::ptr::from_ref(*v)),
                    node: None,
                });
            }
        }
    }
}

/// // `None => …` in a match whose sibling `Some(…)` arms pick a top-level `Subcommand` enum:
/// // running the CLI without a subcommand (E1). Skip empty/no-op `None` arms with no calls to
/// // workspace functions (`None => {}`, `None => Ok(())`).
fn none_picks<'s>(
    env: &ArmEnv<'s, '_>,
    syn: &'s crate::syntax::Syntax,
    named: &[NamedArm<'s>],
    picks: &mut Vec<Pick<'s>>,
) {
    let (ctx, tree, doc, bin) = (env.ctx, env.tree, env.doc, &env.bin);
    let builder_arms = env.builder_arms;
    for a in &syn.arms {
        if !a.pat_none
            || ctx
                .enclosing(doc, a.range.start)
                .is_some_and(|i| !ctx.is_graph(i))
            || builder_arms.contains(&(doc, a.range.start))
            || named
                .iter()
                .any(|(o, _)| o.body.contains(a.range.start) && o.range.start != a.range.start)
        {
            continue;
        }
        let mut parsers: Vec<(Option<String>, Option<String>)> = Vec::new();
        for (o, oalts) in named {
            if o.match_at != a.match_at || !o.pat_some {
                continue;
            }
            for alt in oalts {
                let Some(first) = alt.picked.first() else {
                    continue;
                };
                let Some(enum_key) = tree.enum_of.get(&std::ptr::from_ref(*first)) else {
                    continue;
                };
                for entry in tree.top_parsers.get(enum_key).into_iter().flatten() {
                    if !parsers.contains(entry) {
                        parsers.push(entry.clone());
                    }
                }
            }
        }
        if parsers.is_empty() || ctx.functions_in(doc, a.body).is_empty() {
            continue;
        }
        for (top, about) in parsers {
            picks.push(Pick {
                doc,
                arm: a,
                words: vec![top.unwrap_or_else(|| bin.clone())],
                desc: about,
                last: None,
                node: None,
            });
        }
    }
}

/// Stage 7d: every pick of the derive adapter, document by document.
fn clap_picks<'s>(
    ctx: &'s Ctx<'s>,
    variants: &HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    tree: &ClapTree,
    builder_arms: &HashSet<(usize, Pos)>,
) -> Vec<Pick<'s>> {
    let mut picks: Vec<Pick> = Vec::new();
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let file = &ctx.ix.documents[doc].path;
        let pkg = ctx
            .ws
            .package_of(file)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let env = ArmEnv {
            ctx,
            tree,
            builder_arms,
            doc,
            bin: bin_of(ctx, file),
        };
        let named = named_arms(&env, variants, syn, &pkg);
        derive_picks(&env, &named, &mut picks);
        none_picks(&env, syn, &named, &mut picks);
    }
    picks
}

/// // a subcommand that has subcommands of its own (`uv pip` for `uv pip install`) is not a
/// // command: an arm that picks only it reads its arguments. Length 1 is a top-level `None` arm
/// // (the binary itself without a subcommand), not a subcommand group.
/// The same subcommand picked in several matches (one that reads an option, one that runs it)
/// keeps the match that picks the most subcommands.
fn best_picks(picks: &[Pick]) -> Vec<usize> {
    let groups: HashSet<&[String]> = picks
        .iter()
        .flat_map(|p| (2..p.words.len()).map(|n| &p.words[..n]))
        .collect();
    let mut per_match: HashMap<(usize, Pos), usize> = HashMap::new();
    for p in picks {
        *per_match.entry((p.doc, p.arm.match_at)).or_default() += 1;
    }
    type Key<'k> = (
        &'k [String],
        Option<*const crate::syntax::Variant>,
        Option<usize>,
    );
    let mut best: HashMap<Key, usize> = HashMap::new();
    for (k, p) in picks.iter().enumerate() {
        if groups.contains(p.words.as_slice()) {
            continue;
        }
        let size = per_match[&(p.doc, p.arm.match_at)];
        best.entry((p.words.as_slice(), p.last, p.node))
            .and_modify(|b| {
                let q = &picks[*b];
                if size > per_match[&(q.doc, q.arm.match_at)] {
                    *b = k;
                }
            })
            .or_insert(k);
    }
    let mut kept: Vec<usize> = best.into_values().collect();
    kept.sort_unstable();
    kept
}

/// Stage 7f: a name for each kept pick. Two subcommands that get the same name are both kept: the
/// later ones get ` #2`, ` #3` and the report lists them.
fn name_picks(ctx: &Ctx, f: &mut Found, picks: &[Pick], kept: &[usize]) -> HashMap<usize, String> {
    let mut ids: HashMap<usize, String> = HashMap::new();
    let mut same: Vec<(&[String], Vec<usize>)> = Vec::new();
    for &k in kept {
        let words = picks[k].words.as_slice();
        let n = match same.iter_mut().find(|(w, _)| *w == words) {
            Some((_, ks)) => {
                ks.push(k);
                ks.len()
            }
            None => {
                same.push((words, vec![k]));
                1
            }
        };
        let label = words.join(" ");
        ids.insert(
            k,
            if n == 1 {
                label
            } else {
                format!("{label} #{n}")
            },
        );
    }
    for (words, ks) in &same {
        if ks.len() > 1 {
            let at: Vec<String> = ks
                .iter()
                .map(|&k| {
                    let p = &picks[k];
                    format!(
                        "{}:{}",
                        ctx.ix.documents[p.doc].path,
                        p.arm.range.start.line + 1
                    )
                })
                .collect();
            f.report
                .command_collisions
                .push(format!("{} {}", words.join(" "), at.join(" ")));
        }
    }
    ids
}

/// Stage 7g: a CLI command per named pick, rooted at the function its arm hands the work to.
fn cli_commands(ctx: &Ctx, f: &mut Found, picks: &[Pick], ids: &HashMap<usize, String>) {
    let mut shared: HashMap<(usize, Pos), HashSet<usize>> = HashMap::new();
    for (k, p) in picks.iter().enumerate() {
        let Some(id) = ids.get(&k) else {
            continue;
        };
        let (a, doc) = (p.arm, p.doc);
        let file = &ctx.ix.documents[doc].path;
        let label = p.words.join(" ");
        // the function the arm hands the work to
        let first = if !a.stmts.is_empty() {
            let shared = shared
                .entry((doc, a.match_at))
                .or_insert_with(|| shared_calls(ctx, doc, a.match_at));
            block_handler(ctx, doc, a, shared)
        } else if a.inline {
            None
        } else {
            ctx.functions_in(doc, a.body).first().map(|&(_, i)| i)
        };
        let Some(root) = first else {
            f.report
                .inline_handlers
                .push(format!("{id} {file}:{}", a.range.start.line + 1));
            continue;
        };
        if p.words.len() >= 2 {
            f.cli_subcommands.push(CliSubcommand {
                dispatch_fn: ctx.enclosing(doc, a.range.start),
                subcommand: p.words[1..].to_vec(),
                root,
                label: label.clone(),
            });
        }
        f.commands.push(Command {
            id: id.clone(),
            group: "CLI".into(),
            verb: "CLI".into(),
            label,
            root: ctx.ids[root].clone(),
            desc: p.desc.clone().or_else(|| ctx.summary(root)),
            reg: Some(format!("{file}:{}", a.range.start.line + 1)),
        });
        f.report.subcommands += 1;
    }
}

/// Resolve containment by type symbol so module-qualified and imported names share an identity.
fn clap_parser_sites(ctx: &Ctx, f: &mut Found) {
    let mut children = HashMap::<&str, Vec<&str>>::new();
    let mut callbacks = HashMap::<&str, Vec<usize>>::new();
    let documents = ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(i, s)| Some((i, s.as_ref()?)));
    for (doc, syn) in documents.clone() {
        if syn.clap_fields.is_empty() {
            continue;
        }
        let owners: HashMap<_, _> = ctx.ix.documents[doc]
            .defs
            .iter()
            .filter(|d| ctx.ix.kind(&d.symbol) == crate::index::Kind::Type)
            .map(|d| (d.at, d.symbol.as_ref()))
            .collect();
        let symbol_at = |&at: &Pos| ctx.symbol_at(doc, at);
        for fields in &syn.clap_fields {
            let Some(&owner) = owners.get(&fields.owner) else {
                continue;
            };
            let nested = fields.children.iter().filter_map(symbol_at);
            children.entry(owner).or_default().extend(nested);
            for &(key, path) in &fields.parsers {
                if let Some(api) = ctx.symbol_at(doc, key).and_then(Symbol::parse)
                    && matches!(api.package.as_str(), "clap" | "clap_builder")
                    && api.impl_of() == Some(("Arg", None))
                    && api.method() == Some("value_parser")
                    && let Some(symbol) = ctx.symbol_at(doc, path)
                    && let Some(to) = ctx.resolve(symbol, doc, path)
                {
                    callbacks.entry(owner).or_default().push(to);
                }
            }
        }
    }
    if callbacks.is_empty() {
        return;
    }
    for (doc, syn) in documents {
        for call in &syn.calls {
            if !matches!(
                call.name.as_str(),
                "parse" | "parse_from" | "try_parse" | "try_parse_from"
            ) {
                continue;
            }
            if let Some(qual) = &call.qual
                && let Some(api) = ctx.symbol_at(doc, call.at).and_then(Symbol::parse)
                && matches!(api.package.as_str(), "clap" | "clap_builder")
                && api.owner_type() == Some("Parser")
                && api.method() == Some(call.name.as_str())
                && let Some(from) = ctx.enclosing(doc, call.at)
            {
                let at = match &qual.qself {
                    Some(crate::syntax::TyRaw::Path { at, .. }) => *at,
                    _ => qual.at,
                };
                let mut pending: Vec<_> = ctx.symbol_at(doc, at).into_iter().collect();
                let mut seen = HashSet::new();
                let mut targets = std::collections::BTreeSet::new();
                while let Some(owner) = pending.pop() {
                    if seen.insert(owner) {
                        pending.extend(children.get(owner).into_iter().flatten().copied());
                        targets.extend(callbacks.get(owner).into_iter().flatten().copied());
                    }
                }
                for to in targets {
                    let site = Site {
                        to,
                        kind: EdgeKind::Call,
                        cond: ctx.cond_at(doc, call.at, from),
                        via: Some("clap value_parser".into()),
                        inferred: true,
                        site: None,
                    };
                    f.extra.push((from, site));
                }
            }
        }
    }
}

/// Stage 7: clap subcommand matches (builder) and Subcommand enum variants (derive).
fn clap_commands(ctx: &Ctx, f: &mut Found) {
    clap_parser_sites(ctx, f);
    let tables = clap_tables(ctx);
    let tree = clap_tree(&tables.variants, &tables.types);
    let builder = crate::clap_builder::find(ctx, &tables.abouts);
    let mut picks = clap_picks(ctx, &tables.variants, &tree, &builder.arms);
    picks.extend(builder.picks.into_iter().map(|p| Pick {
        doc: p.doc,
        arm: p.arm,
        words: p.words,
        desc: p.desc,
        last: None,
        node: p.node,
    }));
    let kept = best_picks(&picks);
    let ids = name_picks(ctx, f, &picks, &kept);
    cli_commands(ctx, f, &picks, &ids);
}

/// Stage 8: FFI exports.
fn export_commands(ctx: &Ctx, f: &mut Found) {
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let file = &ctx.ix.documents[doc].path;
        for e in &syn.exports {
            let Some(i) = ctx.def_at(doc, e.at) else {
                continue;
            };
            f.commands.push(Command {
                id: format!("{} {}", e.verb, e.label),
                group: "FFI".into(),
                verb: e.verb.into(),
                label: e.label.clone(),
                root: ctx.ids[i].clone(),
                desc: ctx.summary(i),
                reg: Some(format!("{file}:{}", e.at.line + 1)),
            });
            f.report.exports += 1;
        }
    }
}

/// Stage 9: periodic jobs: a spawned function whose own loop waits on an interval's tick or a
/// sleep.
fn timer_commands(ctx: &Ctx, s: &mut Scan) {
    let Scan { f, spawns, .. } = s;
    let mut timers: HashSet<usize> = HashSet::new();
    for (doc, at, args) in spawns.iter() {
        if !ctx.enclosing(*doc, *at).is_some_and(|i| ctx.is_graph(i)) {
            continue;
        }
        let file = &ctx.ix.documents[*doc].path;
        for arg in args {
            for (_, root) in ctx.functions_in(*doc, *arg) {
                let Some(period) = timer_period(ctx, root) else {
                    continue;
                };
                if !timers.insert(root) {
                    continue;
                }
                let name = ctx.display(root);
                f.commands.push(Command {
                    id: format!("TIMER {}", ctx.ids[root]),
                    group: "내부 트리거".into(),
                    verb: "TIMER".into(),
                    label: match period {
                        Some(ms) => format!("{name} ({})", period_label(ms)),
                        None => name,
                    },
                    root: ctx.ids[root].clone(),
                    desc: ctx.summary(root),
                    reg: Some(format!("{file}:{}", at.line + 1)),
                });
                f.report.timers += 1;
            }
            // a loop written in the spawned closure itself has no function to start from
            let inline = ctx.syntax[*doc].as_ref().is_some_and(|s| {
                s.loops
                    .iter()
                    .any(|l| arg.contains(l.start) && loop_wait(ctx, *doc, *l).is_some())
            });
            if inline {
                f.report
                    .inline_handlers
                    .push(format!("TIMER {file}:{}", at.line + 1));
            }
        }
    }
}

/// Whether `sh` accesses a channel handle stored in a field of `self` (e.g. `self.rx.try_recv()`).
fn shape_is_self_field(ctx: &Ctx, doc: usize, mut sh: &crate::syntax::Shape) -> bool {
    loop {
        match sh.without_try() {
            crate::syntax::Shape::Ref(inner)
            | crate::syntax::Shape::Deref(inner)
            | crate::syntax::Shape::Cast(inner, _) => sh = inner,
            crate::syntax::Shape::MethodCall(recv, name, _)
                if matches!(
                    name.as_str(),
                    "as_ref"
                        | "as_mut"
                        | "deref"
                        | "deref_mut"
                        | "lock"
                        | "read"
                        | "write"
                        | "unwrap"
                        | "expect"
                        | "borrow"
                        | "borrow_mut"
                ) =>
            {
                sh = recv;
            }
            crate::syntax::Shape::Field(base, _) => {
                let mut b = base.without_try();
                while let crate::syntax::Shape::Ref(i) | crate::syntax::Shape::Deref(i) = b {
                    b = i.without_try();
                }
                let crate::syntax::Shape::Local(pos) = b else {
                    return false;
                };
                let d = &ctx.ix.documents[doc];
                let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                return d
                    .local_occ
                    .get(i)
                    .filter(|(q, _, _)| q == pos)
                    .and_then(|(_, sym, _)| d.local_info.get(sym))
                    .is_some_and(|info| info.kind == crate::index::LocalKind::SelfParam);
            }
            _ => return false,
        }
    }
}

/// Stage 10: a send of T reaches the functions that receive a channel of T. Returns the
/// receivers by message type together with each receiver's channel creation origin(s) and whether
/// every matching receive site reads a field of `self`.
fn receivers_by_type(
    ctx: &Ctx,
    chan_types: &ChanTypes,
    chan_origins: &crate::context::ChanOrigins,
    recv_typed: Vec<ChanRecv>,
    mut receivers: Vec<usize>,
) -> HashMap<String, Vec<(usize, crate::context::OriginVal, bool)>> {
    use crate::context::OriginVal;
    let re = regex::Regex::new(r"(?:Receiver|Sender|channel)\s*(?:::)?<\s*(?:[\w]+::)*(\w+)")
        .expect("pattern");
    let mut by_type: HashMap<String, HashMap<usize, (OriginVal, bool)>> = HashMap::new();
    let merge = |map: &mut HashMap<String, HashMap<usize, (OriginVal, bool)>>,
                 key: String,
                 func: usize,
                 orig: OriginVal,
                 on_self: bool| {
        let (entry, all_self) = map
            .entry(key)
            .or_default()
            .entry(func)
            .or_insert((OriginVal::Empty, true));
        *all_self &= on_self;
        match (entry, orig) {
            (_, OriginVal::Empty) | (OriginVal::Top, _) => {}
            (e, OriginVal::Top) => *e = OriginVal::Top,
            (e @ OriginVal::Empty, OriginVal::Exact(s)) => *e = OriginVal::Exact(s),
            (OriginVal::Exact(a), OriginVal::Exact(b)) => a.extend(b),
        }
    };
    for r in recv_typed {
        let key = chan_types.key(
            ctx,
            &r.name,
            r.doc,
            Some(ctx.range(r.func)),
            r.field_sym.as_deref(),
        );
        let on_self = r
            .recv_shape
            .as_ref()
            .is_some_and(|sh| shape_is_self_field(ctx, r.doc, sh));
        let orig = r.recv_shape.as_ref().map_or(OriginVal::Top, |sh| {
            chan_origins.eval_expr(ctx, r.doc, Some(r.func), sh)
        });
        merge(&mut by_type, key, r.func, orig, on_self);
    }
    receivers.sort_unstable();
    receivers.dedup();
    for g in receivers {
        let doc = ctx.doc_of(g);
        let types: HashSet<String> = re
            .captures_iter(ctx.code(g))
            .map(|c| c[1].to_string())
            .filter(|t| is_matchable_msg_name(t))
            .collect();
        for t in types {
            let key = chan_types.key(ctx, &t, doc, Some(ctx.range(g)), None);
            merge(&mut by_type, key, g, OriginVal::Top, false);
        }
    }
    by_type
        .into_iter()
        .map(|(k, map)| {
            let mut v: Vec<(usize, OriginVal, bool)> = map
                .into_iter()
                .map(|(g, (orig, on_self))| (g, orig, on_self))
                .collect();
            v.sort_unstable_by_key(|(g, _, _)| *g);
            (k, v)
        })
        .collect()
}

/// // channels: a send of T reaches the functions that receive a channel of T. Receiver message
/// // types come from SCIP signatures first; the text regex is only a fallback when SCIP had none.
/// // Types are matched by SCIP type symbol when resolved so unrelated private types with the same
/// // short name (`Item`, `Command`, `Job`) do not collide across modules.
/// // When both sender and receiver resolve to disjoint known channel creation sites, the edge is
/// // excluded; unclear origins conservatively keep the type-based inferred candidate.
fn channel_edges(ctx: &Ctx, scan: &mut Scan, chan_origins: &crate::context::ChanOrigins) {
    let Scan {
        f,
        sends,
        recv_typed,
        receivers,
        ..
    } = scan;
    if sends.is_empty() {
        return;
    }
    let chan_types = ChanTypes::new(ctx);
    let by_type = receivers_by_type(
        ctx,
        &chan_types,
        chan_origins,
        std::mem::take(recv_typed),
        std::mem::take(receivers),
    );
    for s in std::mem::take(sends) {
        let key = s.exact.unwrap_or_else(|| {
            chan_types.key(
                ctx,
                &s.name,
                s.doc,
                Some(ctx.range(s.from)),
                s.field_sym.as_deref(),
            )
        });
        let send_orig = s
            .recv_shape
            .as_ref()
            .map_or(crate::context::OriginVal::Top, |sh| {
                chan_origins.eval_expr(ctx, s.doc, Some(s.from), sh)
            });
        for (g, recv_orig, recv_on_self) in by_type.get(&key).into_iter().flatten() {
            let g = *g;
            if g != s.from && send_orig.matches(recv_orig) {
                let cond = ctx.cond_at(s.doc, s.at, s.from);
                f.chan_sites.push(crate::context::ChanEdgeSite {
                    from: s.from,
                    to: g,
                    doc: s.doc,
                    at: s.at,
                    recv_origins: recv_orig.clone(),
                    recv_on_self: *recv_on_self,
                });
                f.extra.push((
                    s.from,
                    Site {
                        to: g,
                        kind: EdgeKind::Chan,
                        cond,
                        via: Some(format!("{} 채널 ⇢", s.name)),
                        inferred: true,
                        site: None,
                    },
                ));
            }
        }
    }
}

/// Stage 11: HTTP clients: URL strings in the requesting function matched against the routes.
fn client_edges(ctx: &Ctx, scan: &mut Scan, route_list: &[(String, String, usize)]) {
    let Scan { f, requests, .. } = scan;
    for (doc, from, at, verb) in std::mem::take(requests) {
        let r = ctx.range(from);
        let mut urls: Vec<String> = Vec::new();
        let mut external: Vec<String> = Vec::new();
        if let Some(s) = &ctx.syntax[doc] {
            for (_, raw) in s.strings.iter().filter(|(p, _)| r.contains(*p)) {
                match classify_url(raw) {
                    Some(UrlKind::Local(u)) => urls.push(u),
                    Some(UrlKind::External(u)) => external.push(u),
                    None => {}
                }
            }
        }
        let hits: Vec<&(String, String, usize)> = route_list
            .iter()
            .filter(|(v, label, _)| {
                (v == &verb || v == "ANY") && urls.iter().any(|u| route_matches(label, u))
            })
            .collect();
        if hits.is_empty() {
            let file = &ctx.ix.documents[doc].path;
            let line = at.line + 1;
            if !external.is_empty() {
                f.report
                    .external_requests
                    .push(format!("{verb} {} ({file}:{line})", external.join(" ")));
            } else if urls.is_empty() {
                f.report
                    .unknown_url_requests
                    .push(format!("{verb} ({file}:{line})"));
            } else {
                f.report
                    .unmatched_requests
                    .push(format!("{verb} {} ({file}:{line})", urls.join(" ")));
            }
        }
        for (v, label, handler) in hits {
            let cond = ctx.cond_at(doc, at, from);
            f.extra.push((
                from,
                Site {
                    to: *handler,
                    kind: EdgeKind::Net,
                    cond,
                    via: Some(format!("{v} {label} ⇢")),
                    inferred: true,
                    site: None,
                },
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_routes() {
        assert_eq!(url_path("{server}/v1/items").as_deref(), Some("/v1/items"));
        assert_eq!(
            url_path("http://127.0.0.1:3000/v1/items/{id}?x=1").as_deref(),
            Some("/v1/items/{id}")
        );
        assert_eq!(url_path("items/x"), None);
        assert!(route_matches("/v1/items/{id}", "/v1/items/{id}"));
        assert!(route_matches("/v1/items/:id", "/v1/items/42"));
        assert!(!route_matches("/v1/items", "/v1/items/{id}"));
        assert_eq!(join_path("/v1", "/items"), "/v1/items");
        assert_eq!(join_path("/v1", "/"), "/v1");
        assert_eq!(
            classify_url("https://api.github.com/repos/a/b?per_page=1"),
            Some(UrlKind::External("https://api.github.com/repos/a/b".into()))
        );
        assert_eq!(
            classify_url("https://api.github.com"),
            Some(UrlKind::External("https://api.github.com".into()))
        );
        assert_eq!(
            classify_url("http://127.0.0.1:3000/v1/items/{id}?x=1"),
            Some(UrlKind::Local("/v1/items/{id}".into()))
        );
        assert_eq!(
            classify_url("http://localhost:8080/api/health"),
            Some(UrlKind::Local("/api/health".into()))
        );
        assert_eq!(
            classify_url("http://[::1]:8080/api/health"),
            Some(UrlKind::Local("/api/health".into()))
        );
        assert_eq!(
            classify_url("http://{host}/v1/items"),
            Some(UrlKind::Local("/v1/items".into()))
        );
        assert_eq!(
            classify_url("{server}/v1/items"),
            Some(UrlKind::Local("/v1/items".into()))
        );
        assert_eq!(classify_url("See https://api.github.com/docs"), None);
    }

    #[test]
    fn periods() {
        assert_eq!(period_label(600_000), "10분");
        assert_eq!(period_label(30_000), "30초");
        assert_eq!(period_label(90_000), "90초");
        assert_eq!(period_label(7_200_000), "2시간");
        assert_eq!(period_label(86_400_000), "1일");
        assert_eq!(period_label(500), "500ms");
    }

    #[test]
    fn proto_names() {
        assert_eq!(camel("get_stock"), "GetStock");
        assert_eq!(camel("reserve"), "Reserve");
        let s = Symbol::parse(
            "rust-analyzer cargo svc-proto 0.1.0 inventory/inventory_client/impl#[`InventoryClient<T>`]get_stock().",
        )
        .expect("symbol");
        assert_eq!(tonic_module(&s, "_client"), Some("inventory"));
        assert_eq!(tonic_module(&s, "_server"), None);
    }

    #[test]
    fn channel_signatures_and_watch_receiver() {
        let rx_sym = "rust-analyzer cargo tokio 1.53.3 sync/watch/impl#[`Receiver<T>`]changed().";
        let rx_parsed = Symbol::parse(rx_sym).expect("rx sym");
        assert!(is_watch_receiver(rx_sym, &rx_parsed));
        assert!(is_channel_recv(rx_sym, &rx_parsed, "changed"));
        assert!(is_channel_recv(rx_sym, &rx_parsed, "wait_for"));
        assert!(is_channel_recv(rx_sym, &rx_parsed, "borrow"));
        assert!(is_channel_recv(rx_sym, &rx_parsed, "borrow_and_update"));

        let tx_sym = "rust-analyzer cargo tokio 1.53.3 sync/watch/impl#[`Sender<T>`]borrow().";
        let tx_parsed = Symbol::parse(tx_sym).expect("tx sym");
        assert!(!is_watch_receiver(tx_sym, &tx_parsed));
        assert!(!is_channel_recv(tx_sym, &tx_parsed, "borrow"));

        let cell_sym = "rust-analyzer cargo core 1.99.1 cell/impl#[`RefCell<T>`]borrow().";
        let cell_parsed = Symbol::parse(cell_sym).expect("cell sym");
        assert!(!is_channel_recv(cell_sym, &cell_parsed, "borrow"));

        let ty = parse_sig_type("let mut events_rx: UnboundedReceiver<CoreEvent>").expect("sig");
        assert_eq!(
            chan_arg_from_ty(&ty).and_then(msg_type_from_ty),
            Some(MsgType::Named {
                name: "CoreEvent".into(),
                symbol: None,
                field_sym: None,
            })
        );
        let field = parse_sig_type("rx: mpsc::UnboundedReceiver<ReaderMsg>").expect("field");
        assert_eq!(
            chan_arg_from_ty(&field).and_then(msg_type_from_ty),
            Some(MsgType::Named {
                name: "ReaderMsg".into(),
                symbol: None,
                field_sym: None,
            })
        );
        let unit = parse_sig_type("shutdown_rx: broadcast::Receiver<()>").expect("unit");
        assert_eq!(
            chan_arg_from_ty(&unit).and_then(msg_type_from_ty),
            Some(MsgType::Signal)
        );
        let prim = parse_sig_type("cancel: &mut watch::Receiver<bool>").expect("prim");
        assert_eq!(chan_arg_from_ty(&prim).and_then(msg_type_from_ty), None);
        let local = parse_sig_type("target: FocusTarget").expect("local");
        assert_eq!(
            msg_type_from_ty(&local),
            Some(MsgType::Named {
                name: "FocusTarget".into(),
                symbol: None,
                field_sym: None,
            })
        );
    }
}
