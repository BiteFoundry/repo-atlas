use super::scan::{CallCtx, Scan};
use crate::index::Pos;
use crate::symbol::{Desc, Symbol};
use crate::{Ctx, Site};
use atlas_model::schema::{Command, EdgeKind};
use std::collections::HashSet;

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

/// Constructors of a generated server that take the service implementation.
const TONIC_SERVER_NEW: [&str; 2] = ["new", "with_interceptor"];

/// `get_stock` → `GetStock`, the method's name in the .proto file.
pub(super) fn camel(name: &str) -> String {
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
pub(super) fn tonic_module<'a>(sym: &'a Symbol, suffix: &str) -> Option<&'a str> {
    sym.module()?.strip_suffix(suffix).filter(|s| !s.is_empty())
}

/// A method of an impl of a generated server trait: (module, service, method, label, handler,
/// doc, where the method name is written).
type TonicImpl = (String, String, String, String, usize, usize, Pos);

/// A served gRPC method: (module, service, method, label, handler).
type Rpc = (String, String, String, String, usize);

/// A generated tonic server's constructor: records the type the server is built over.
pub(super) fn tonic_server_new(s: &mut Scan, cs: &CallCtx) -> bool {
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
pub(super) fn tonic_client_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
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
pub(super) fn tonic_commands(ctx: &Ctx, s: &mut Scan) -> Vec<Rpc> {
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
pub(super) fn rpc_edges(ctx: &Ctx, s: &mut Scan, rpcs: &[Rpc]) {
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
