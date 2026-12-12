use super::channels::{ChanRecv, ChanSend, channel_edges, channel_recv, channel_send};
use super::commands::{clap_commands, export_commands};
use super::http::{
    ActixReg, AttrRoutes, Layer, Route, Wrap, actix_call, actix_routes, attr_route_table,
    axum_call, client_edges, client_request, http_commands,
};
use super::rpc::{rpc_edges, tonic_client_call, tonic_commands, tonic_server_new};
use super::spawn::{spawn_call, spawn_wrappers};
use super::wait::timer_commands;
use super::{AdapterReport, Found};
use crate::Ctx;
use crate::index::{Pos, Range};
use crate::symbol::Symbol;
use std::collections::{HashMap, HashSet};

/// What the scan of every call collects, for the stages after it.
pub(super) struct Scan {
    pub(super) f: Found,
    pub(super) routes: Vec<Route>,
    pub(super) wraps: Vec<Wrap>,
    pub(super) layers: Vec<Layer>,
    pub(super) sends: Vec<ChanSend>,
    pub(super) recv_typed: Vec<ChanRecv>,
    pub(super) receivers: Vec<usize>,
    pub(super) requests: Vec<(usize, usize, Pos, String)>,
    // actix-web: (doc, range, path) of `route(path, …)` arguments and `resource(path)` chains
    pub(super) leaves: Vec<(usize, Range, String)>,
    pub(super) actix: Vec<ActixReg>,
    // Workspace methods that pass their message parameter to a channel field.
    pub(super) send_wrappers: HashMap<usize, bool>,
    // gRPC client calls: (doc, from, at, module, service, method)
    pub(super) rpc_calls: Vec<(usize, usize, Pos, String, String, String)>,
    // spawn calls: (doc, where the name is written, arguments)
    pub(super) spawns: Vec<(usize, Pos, Vec<Range>)>,
    // generated servers and the type each is built over: (module, service) → types
    // (`PointsServer::new(PointsTelemetryWrapper::new(s))` → PointsTelemetryWrapper)
    pub(super) servers: HashMap<(String, String), HashSet<String>>,
    // actix-web route attributes: handler → (verb, path, attribute position)
    pub(super) attr_routes: HashMap<usize, AttrRoutes>,
    pub(super) registered: HashSet<usize>,
}

/// A call under the scan: where it is, what it resolves to, and whether tests contain it.
pub(super) struct CallCtx<'a> {
    pub(super) doc: usize,
    pub(super) syn: &'a crate::syntax::Syntax,
    pub(super) c: &'a crate::syntax::Call,
    pub(super) raw: &'a str,
    pub(super) sym: &'a Symbol,
    pub(super) name: &'a str,
    pub(super) pkg: &'a str,
    /// routers that tests build are not the program's entry points
    pub(super) in_tests: bool,
}

impl CallCtx<'_> {
    /// The string literal written inside `r`, if any.
    pub(super) fn string_in(&self, r: Range) -> Option<String> {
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
