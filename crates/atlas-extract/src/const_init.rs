//! Calls through `const` and `static` initializers (D1).
//!
//! A function that reads a workspace `const` or `static` holding function pointers or calling
//! helpers in its initializer reaches those functions indirectly (`call`, `conf: inferred`,
//! `via: "const NAME"` or `"static NAME"`). Chained references between constants are traversed
//! with a visited set so cycles terminate. Unused constants produce no edges.
use crate::index::{Kind, Pos, Range};
use crate::symbol::Symbol;
use crate::{Ctx, Def, EdgeKind, Role, Site, is_const_or_static_sig, shared_dirs};
use std::collections::{HashMap, HashSet, VecDeque};

struct ConstDef<'a> {
    doc: usize,
    at: Pos,
    init: Range,
    label: String,
    _symbol: &'a str,
}

fn is_static_sig(sig: &str) -> bool {
    let before_eq = sig.split('=').next().unwrap_or(sig);
    let no_path = before_eq.replace("::", " ");
    let head = no_path.split(':').next().unwrap_or(&no_path);
    head.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == "static")
}

/// Resolves a workspace `const`/`static` symbol from `doc`, preferring the same target/directory
/// when multiple targets in a package share the same SCIP symbol.
fn resolve_const(
    ctx: &Ctx,
    consts: &[ConstDef],
    by_symbol: &HashMap<&str, Vec<usize>>,
    symbol: &str,
    doc: usize,
) -> Option<usize> {
    let all = by_symbol.get(symbol)?;
    if all.len() == 1 {
        return Some(all[0]);
    }
    let here = &ctx.ix.documents[doc].path;
    let here_target = ctx.target_of_doc(doc);
    all.iter().copied().max_by_key(|&i| {
        let c = &consts[i];
        (
            c.doc == doc,
            here_target.is_some() && ctx.target_of_doc(c.doc) == here_target,
            shared_dirs(&ctx.ix.documents[c.doc].path, here),
            std::cmp::Reverse(i),
        )
    })
}

/// Edges from functions reading a workspace `const` or `static` to functions referenced in its
/// initializer (directly or transitively through other `const`/`static` items).
pub(crate) fn edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
) -> Vec<(usize, Site)> {
    let ix = ctx.ix;
    let mut consts: Vec<ConstDef> = Vec::new();
    let mut by_symbol: HashMap<&str, Vec<usize>> = HashMap::new();

    for (di, d) in ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let syn = ctx.syntax[di].as_ref();
        let text = ctx.text(di);
        let lines: Option<Vec<&str>> = text.map(|t| t.lines().collect());
        for def in &d.defs {
            let kind = ix.kind(&def.symbol);
            if kind.is_function()
                || matches!(
                    kind,
                    Kind::Field | Kind::Type | Kind::Trait | Kind::Module | Kind::Variant
                )
            {
                continue;
            }
            let Some(sym) = Symbol::parse(&def.symbol) else {
                continue;
            };
            if !members.contains(sym.package.as_str()) {
                continue;
            }
            let (init, is_static) =
                if let Some(ci) = syn.and_then(|s| s.consts.iter().find(|c| c.at == def.at)) {
                    (ci.init, ci.is_static)
                } else {
                    let sig = ix.symbols.get(&def.symbol).and_then(|i| i.sig.as_deref());
                    let line = lines
                        .as_ref()
                        .and_then(|ls| ls.get(def.at.line as usize).copied());
                    let looks_const_or_static = kind.is_const_or_static()
                        || (def.symbol.ends_with('.')
                            && !def.symbol.ends_with(").")
                            && (sig.is_some_and(is_const_or_static_sig)
                                || line.is_some_and(is_const_or_static_sig)));
                    if !looks_const_or_static || def.range.start >= def.range.end {
                        continue;
                    }
                    let is_static = kind == Kind::Static
                        || sig.is_some_and(is_static_sig)
                        || line.is_some_and(is_static_sig);
                    (def.range, is_static)
                };
            let name = sym.crate_path();
            if name.is_empty() {
                continue;
            }
            let label = if is_static {
                format!("static {name}")
            } else {
                format!("const {name}")
            };
            let idx = consts.len();
            consts.push(ConstDef {
                doc: di,
                at: def.at,
                init,
                label,
                _symbol: &def.symbol,
            });
            by_symbol.entry(&*def.symbol).or_default().push(idx);
        }
    }

    if consts.is_empty() {
        return Vec::new();
    }

    let mut fn_refs: Vec<Vec<usize>> = vec![Vec::new(); consts.len()];
    let mut const_refs: Vec<Vec<usize>> = vec![Vec::new(); consts.len()];
    let mut any_fn_ref = false;

    for (ci, c) in consts.iter().enumerate() {
        let owner_fn = ctx.enclosing(c.doc, c.at);
        let refs = &ix.documents[c.doc].refs;
        let start = refs.partition_point(|r| r.at < c.init.start);
        for r in refs[start..].iter().take_while(|r| c.init.contains(r.at)) {
            if r.at == c.at {
                continue;
            }
            // References inside a nested `fn` declared inside the initializer belong to that `fn`.
            if ctx.enclosing(c.doc, r.at) != owner_fn {
                continue;
            }
            if let Some(to) = ctx.resolve(&r.symbol, c.doc, r.at) {
                if defs[to].role != Role::Test && !fn_refs[ci].contains(&to) {
                    fn_refs[ci].push(to);
                    any_fn_ref = true;
                }
            } else if let Some(other) = resolve_const(ctx, &consts, &by_symbol, &r.symbol, c.doc)
                && other != ci
                && !const_refs[ci].contains(&other)
            {
                const_refs[ci].push(other);
            }
        }
    }

    if !any_fn_ref {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (di, d) in ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            let Some(start_const) = resolve_const(ctx, &consts, &by_symbol, &r.symbol, di) else {
                continue;
            };
            let Some(from) = ctx.enclosing(di, r.at) else {
                continue;
            };
            if skip.contains(&(di, r.at)) {
                continue;
            }
            let cond = ctx.cond_at(di, r.at, from);
            let mut visited: HashSet<usize> = HashSet::from([start_const]);
            let mut emitted: HashSet<usize> = HashSet::new();
            let mut queue: VecDeque<(usize, String)> =
                VecDeque::from([(start_const, consts[start_const].label.clone())]);

            while let Some((cid, via)) = queue.pop_front() {
                for &to in &fn_refs[cid] {
                    if to != from && emitted.insert(to) {
                        out.push((
                            from,
                            Site {
                                to,
                                kind: EdgeKind::Call,
                                cond: cond.clone(),
                                via: Some(via.clone()),
                                inferred: true,
                            },
                        ));
                    }
                }
                for &next in &const_refs[cid] {
                    if visited.insert(next) {
                        queue.push_back((next, format!("{via} → {}", consts[next].label)));
                    }
                }
            }
        }
    }
    out
}
