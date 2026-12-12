//! Calls through `const` and `static` initializers (D1).
//!
//! A function that reads a workspace `const` or `static` holding function pointers or calling
//! helpers in its initializer reaches those functions indirectly (`call`, `conf: inferred`,
//! `via: "const NAME"` or `"static NAME"`). Chained references between constants are traversed
//! with a visited set so cycles terminate. Unused constants — including function-local `const`
//! and `static` declarations and aliases — produce no edges.
use crate::index::{Kind, Pos, Range};
use crate::symbol::Symbol;
use crate::{Ctx, Def, EdgeKind, Role, Site, is_const_or_static_sig, shared_dirs};
use std::collections::{HashMap, HashSet, VecDeque};

struct ConstDef<'a> {
    doc: usize,
    at: Pos,
    init: Range,
    /// enclosing lexical block when declared inside a block (function body, sub-block, etc.)
    scope: Option<Range>,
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

/// Resolves a workspace `const`/`static` symbol at `(doc, at)`, respecting block-local visibility
/// and shadowing (rust-analyzer gives function-local constants the same SCIP symbol as a
/// module-level constant of the same name) and preferring the same target/directory for
/// module-level collisions.
fn resolve_const(
    ctx: &Ctx,
    consts: &[ConstDef],
    by_symbol: &HashMap<&str, Vec<usize>>,
    symbol: &str,
    doc: usize,
    at: Pos,
    exclude: Option<usize>,
) -> Option<usize> {
    let all = by_symbol.get(symbol)?;
    let visible: Vec<usize> = all
        .iter()
        .copied()
        .filter(|&i| {
            if Some(i) == exclude {
                return false;
            }
            let c = &consts[i];
            c.scope.is_none_or(|s| c.doc == doc && s.contains(at))
        })
        .collect();
    if visible.is_empty() {
        return None;
    }
    if visible.len() == 1 {
        return Some(visible[0]);
    }
    // Block-local declarations shadow outer declarations; pick the innermost enclosing block.
    let scoped: Vec<usize> = visible
        .iter()
        .copied()
        .filter(|&i| consts[i].scope.is_some())
        .collect();
    if !scoped.is_empty() {
        return scoped
            .into_iter()
            .min_by_key(|&i| (consts[i].scope.expect("checked").size(), i));
    }
    let here = &ctx.ix.documents[doc].path;
    let here_target = ctx.target_of_doc(doc);
    visible.into_iter().max_by_key(|&i| {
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
    let (consts, by_symbol) = collect_constants(ctx, defs, members, skip_doc);
    if consts.is_empty() {
        return Vec::new();
    }

    let Some(refs) = initializer_references(ctx, defs, &consts, &by_symbol) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            let Some(from) = ctx.enclosing(di, r.at) else {
                continue;
            };
            if ctx.in_local_const_init(di, r.at, from) || skip.contains(&(di, r.at)) {
                continue;
            }
            let Some(start_const) =
                resolve_const(ctx, &consts, &by_symbol, &r.symbol, di, r.at, None)
            else {
                continue;
            };

            refs.emit(
                start_const,
                from,
                ctx.cond_at(di, r.at, from),
                &consts,
                &mut out,
            );
        }
    }
    out
}

fn collect_constants<'a>(
    ctx: &Ctx<'a>,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
) -> (Vec<ConstDef<'a>>, HashMap<&'a str, Vec<usize>>) {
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

            let Some((init, is_static, scope)) =
                initializer(ctx, defs, di, def, lines.as_deref(), syn, kind)
            else {
                continue;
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
                scope,
                label,
                _symbol: &def.symbol,
            });
            by_symbol.entry(&*def.symbol).or_default().push(idx);
        }
    }

    (consts, by_symbol)
}

fn initializer(
    ctx: &Ctx<'_>,
    defs: &[Def],
    di: usize,
    def: &crate::index::Def,
    lines: Option<&[&str]>,
    syn: Option<&crate::syntax::Syntax>,
    kind: Kind,
) -> Option<(Range, bool, Option<Range>)> {
    let ix = ctx.ix;
    if let Some(ci) = syn.and_then(|s| s.consts.iter().find(|c| c.at == def.at)) {
        return Some((ci.init, ci.is_static, ci.scope));
    }
    let sig = ix.symbols.get(&def.symbol).and_then(|i| i.sig.as_deref());
    let line = lines.and_then(|ls| ls.get(def.at.line as usize).copied());
    let looks_const_or_static = kind.is_const_or_static()
        || (def.symbol.ends_with('.')
            && !def.symbol.ends_with(").")
            && (sig.is_some_and(is_const_or_static_sig)
                || line.is_some_and(is_const_or_static_sig)));
    if !looks_const_or_static || def.range.start >= def.range.end {
        return None;
    }
    let is_static =
        kind == Kind::Static || sig.is_some_and(is_static_sig) || line.is_some_and(is_static_sig);
    let scope = ctx.enclosing(di, def.at).map(|f| defs[f].range);
    Some((def.range, is_static, scope))
}

struct References {
    fn_refs: Vec<Vec<usize>>,
    const_refs: Vec<Vec<usize>>,
}

fn initializer_references(
    ctx: &Ctx,
    defs: &[Def],
    consts: &[ConstDef],
    by_symbol: &HashMap<&str, Vec<usize>>,
) -> Option<References> {
    let ix = ctx.ix;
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
            // References inside a nested `fn` or nested `const`/`static` declared inside this
            // initializer belong to that inner item, not to `c`.
            if ctx.enclosing(c.doc, r.at) != owner_fn
                || ctx.in_nested_const_init(c.doc, r.at, c.init)
            {
                continue;
            }
            if let Some(to) = ctx.resolve(&r.symbol, c.doc, r.at) {
                if defs[to].role != Role::Test && !fn_refs[ci].contains(&to) {
                    fn_refs[ci].push(to);
                    any_fn_ref = true;
                }
            } else if let Some(other) =
                resolve_const(ctx, consts, by_symbol, &r.symbol, c.doc, r.at, Some(ci))
                && !const_refs[ci].contains(&other)
            {
                const_refs[ci].push(other);
            }
        }
    }

    any_fn_ref.then_some(References {
        fn_refs,
        const_refs,
    })
}

impl References {
    fn emit(
        &self,
        start_const: usize,
        from: usize,
        cond: Option<crate::SiteCond>,
        consts: &[ConstDef],
        out: &mut Vec<(usize, Site)>,
    ) {
        let Self {
            fn_refs,
            const_refs,
        } = self;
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
                            site: None,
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
