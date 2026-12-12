use crate::Ctx;
use crate::index::Range;
use crate::symbol::{Desc, Symbol};
use std::collections::HashMap;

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
pub(super) const SEND_NAMES: [&str; 5] = [
    "send",
    "try_send",
    "blocking_send",
    "send_async",
    "send_timeout",
];
pub(super) const RECV_NAMES: [&str; 5] = [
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
pub(crate) fn is_channel(raw: &str, sym: &Symbol) -> bool {
    CHAN_CRATES.contains(&sym.package.as_str()) && CHAN_PATHS.iter().any(|p| raw.contains(p))
}

/// Whether the SCIP symbol is a method on `tokio::sync::watch::Receiver`.
pub(super) fn is_watch_receiver(raw: &str, sym: &Symbol) -> bool {
    sym.package == "tokio"
        && raw.contains("watch/")
        && sym
            .impl_of()
            .is_some_and(|(ty, _)| crate::symbol::short_type(ty) == "Receiver")
}

pub(super) fn is_channel_recv(raw: &str, sym: &Symbol, name: &str) -> bool {
    (is_channel(raw, sym) && RECV_NAMES.contains(&name))
        || (is_watch_receiver(raw, sym) && WATCH_RECV_NAMES.contains(&name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MsgType {
    /// `()` unit signal channel
    Signal,
    /// Named message type (e.g. `CoreEvent`, `FocusTarget`), with its SCIP type symbol if known
    Named {
        name: String,
        symbol: Option<String>,
        field_sym: Option<String>,
    },
}

/// Outcome of reading a channel receiver's message type from SCIP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RecvType {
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
pub(super) struct ChanTypes<'a> {
    field_def: HashMap<&'a str, (usize, Range)>,
    ws_types: HashMap<String, Vec<&'a str>>,
}

impl<'a> ChanTypes<'a> {
    pub(super) fn new(ctx: &Ctx<'a>) -> Self {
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

    pub(super) fn key(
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
pub(super) fn parse_sig_type(sig: &str) -> Option<crate::syntax::TyRaw> {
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
pub(super) fn chan_arg_from_ty(mut ty: &crate::syntax::TyRaw) -> Option<&crate::syntax::TyRaw> {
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

pub(super) fn is_matchable_msg_name(name: &str) -> bool {
    name.len() > 1
        && name.chars().next().is_some_and(char::is_uppercase)
        && !GENERIC_MSG_TYPES.contains(&name)
}

pub(super) fn msg_type_from_ty(mut ty: &crate::syntax::TyRaw) -> Option<MsgType> {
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
pub(super) fn send_msg_type(ctx: &Ctx, doc: usize, c: &crate::syntax::Call) -> Option<MsgType> {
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
pub(super) fn recv_msg_type(ctx: &Ctx, doc: usize, c: &crate::syntax::Call) -> RecvType {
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
