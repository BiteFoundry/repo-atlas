use super::scan::{CallCtx, Scan};
use crate::index::{Pos, Range};
use crate::symbol::Symbol;
use crate::{Ctx, Site};
use atlas_model::schema::{Command, EdgeKind};
use std::collections::HashMap;

const VERBS: [&str; 8] = [
    "get", "post", "put", "delete", "patch", "head", "options", "any",
];
const CLIENT_CRATES: [&str; 4] = ["reqwest", "ureq", "surf", "isahc"];

pub(super) struct Route {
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

pub(super) struct Wrap {
    doc: usize,
    /// `nest`, actix-web `scope`: the prefix; `merge`, `configure`, `service`: ""
    prefix: String,
    /// the nested router expression
    arg: Range,
}

pub(super) struct Layer {
    doc: usize,
    /// the router expression the layer wraps
    receiver: Range,
    middleware: Vec<usize>,
}

/// A function's route attributes: (verb, path, document, where the attribute is written).
pub(super) type AttrRoutes = Vec<(String, String, usize, Pos)>;

/// One actix-web registration, read after every call of the file is known.
pub(super) enum ActixReg {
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

/// What a URL string literal in an HTTP client function points to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum UrlKind {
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

pub(super) fn classify_url(s: &str) -> Option<UrlKind> {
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

/// The path part of a URL as written in code: `{server}/v1/items` → `/v1/items`.
pub(super) fn url_path(s: &str) -> Option<String> {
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

pub(super) fn route_matches(route: &str, url: &str) -> bool {
    let r: Vec<&str> = route.trim_end_matches('/').split('/').collect();
    let u: Vec<&str> = url.trim_end_matches('/').split('/').collect();
    r.len() == u.len()
        && r.iter()
            .zip(&u)
            .all(|(a, b)| a == b || a.starts_with(['{', ':', '*']) || b.starts_with('{'))
}

pub(super) fn join_path(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        return path.to_string();
    }
    if path == "/" || path.is_empty() {
        return prefix.to_string();
    }
    format!("{}{}", prefix.trim_end_matches('/'), path)
}

/// Stage 1: the route attributes of actix-web handlers, by handler.
pub(super) fn attr_route_table(ctx: &Ctx) -> HashMap<usize, AttrRoutes> {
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

/// An axum call: a route, a fallback or mounted service, a nest or merge, or a layer.
pub(super) fn axum_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) {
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

fn register_service(ctx: &Ctx, s: &mut Scan, cs: &CallCtx, arg: Range) {
    let doc = cs.doc;
    for (at, h) in ctx.functions_in(doc, arg) {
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

/// An actix-web call: a scope, a resource or route, a configure or service, a wrap, or a `to`.
pub(super) fn actix_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) {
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
                register_service(ctx, s, cs, *arg);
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

/// An HTTP client call: noted with the function that makes the request.
pub(super) fn client_request(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) {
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
pub(super) fn actix_routes(ctx: &Ctx, s: &mut Scan) {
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
pub(super) fn http_commands(ctx: &Ctx, s: &mut Scan) -> Vec<(String, String, usize)> {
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

/// Stage 11: HTTP clients: URL strings in the requesting function matched against the routes.
pub(super) fn client_edges(ctx: &Ctx, scan: &mut Scan, route_list: &[(String, String, usize)]) {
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
