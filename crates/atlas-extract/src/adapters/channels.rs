use super::channel_types::{
    ChanTypes, MsgType, RecvType, SEND_NAMES, is_channel, is_channel_recv, is_matchable_msg_name,
    recv_msg_type, send_msg_type,
};
use super::scan::{CallCtx, Scan};
use super::spawn::local_sym_at;
use crate::index::Pos;
use crate::symbol::Symbol;
use crate::{Ctx, Site};
use atlas_model::schema::EdgeKind;
use std::collections::{HashMap, HashSet};

pub(super) struct ChanSend {
    doc: usize,
    from: usize,
    at: Pos,
    name: String,
    exact: Option<String>,
    field_sym: Option<String>,
    recv_shape: Option<crate::syntax::Shape>,
}

pub(super) struct ChanRecv {
    doc: usize,
    func: usize,
    name: String,
    field_sym: Option<String>,
    recv_shape: Option<crate::syntax::Shape>,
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
pub(super) fn channel_send(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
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
pub(super) fn channel_recv(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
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

/// channels: a send of T reaches the functions that receive a channel of T. Receiver message
/// types come from SCIP signatures first; the text regex is only a fallback when SCIP had none.
/// Types are matched by SCIP type symbol when resolved so unrelated private types with the same
/// short name (`Item`, `Command`, `Job`) do not collide across modules.
/// When both sender and receiver resolve to disjoint known channel creation sites, the edge is
/// excluded; unclear origins conservatively keep the type-based inferred candidate.
pub(super) fn channel_edges(
    ctx: &Ctx,
    scan: &mut Scan,
    chan_origins: &crate::context::ChanOrigins,
) {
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
