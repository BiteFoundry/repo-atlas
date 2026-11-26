//! `?` converts the error of the call it is applied to with `From` (BUILD-GUIDE 2.1). The SCIP
//! index has no reference for that call, so the `from` a workspace `impl From<E0> for E` defines
//! is never reached. It is tied here by types only: the call's function is a workspace function
//! declared `-> Result<_, E0>`, the function the `?` is in (not a closure or `async` block) is
//! declared `-> Result<_, E>`, and `E0`, `E` and the two types of the `impl` are the same
//! symbols in the index. Error types with type arguments, aliases of `Result` and `Box<E>` are
//! left out.
use crate::Ctx;
use crate::index::Pos;
use crate::syntax::TyRaw;
use std::collections::HashMap;

/// The symbol of a path type written without type arguments (`Error`, `uv_tool::Error`).
fn path_symbol<'a>(ctx: &Ctx<'a>, doc: usize, t: &TyRaw) -> Option<&'a str> {
    match t {
        TyRaw::Path {
            at,
            args,
            qself: false,
            ..
        } if args.is_empty() => ctx.symbol_at(doc, *at),
        _ => None,
    }
}

/// The error type's symbol of a function declared `-> Result<T, E>` (std's `Result`).
fn error_of<'a>(ctx: &Ctx<'a>, f: usize) -> Option<&'a str> {
    let d = &ctx.defs[f];
    let sig = ctx.syntax[d.doc]
        .as_ref()?
        .fn_sigs
        .iter()
        .find(|s| s.at == d.at)?;
    let TyRaw::Path { at, args, .. } = sig.output.as_ref()? else {
        return None;
    };
    let [_, e] = args.as_slice() else {
        return None;
    };
    ctx.symbol_at(d.doc, *at)
        .filter(|s| s.contains(" result/Result#"))?;
    path_symbol(ctx, d.doc, e)
}

/// (function the `?` is in, the `from` it reaches, document, where the `?` is).
pub(crate) fn try_edges(ctx: &Ctx, skip_doc: &[bool]) -> Vec<(usize, usize, usize, Pos)> {
    // workspace `impl From<A> for B`: (A, B) → its `from`
    let mut froms: HashMap<(&str, &str), usize> = HashMap::new();
    for (di, s) in ctx.syntax.iter().enumerate() {
        let Some(s) = s else { continue };
        for im in &s.impls {
            let Some((name, tat)) = &im.trait_ else {
                continue;
            };
            let core_from = ctx
                .symbol_at(di, *tat)
                .is_some_and(|x| x.contains(" convert/From#"));
            let [src] = im.trait_args.as_slice() else {
                continue;
            };
            if name != "From" || !core_from {
                continue;
            }
            let (Some(a), Some(b)) = (path_symbol(ctx, di, src), path_symbol(ctx, di, &im.self_ty))
            else {
                continue;
            };
            let f = ctx.per_doc[di].iter().copied().find(|&i| {
                im.range.contains(ctx.defs[i].at) && ctx.defs[i].sym.method() == Some("from")
            });
            if let Some(f) = f {
                froms.insert((a, b), f);
            }
        }
    }
    let mut out = Vec::new();
    if froms.is_empty() {
        return out;
    }
    for (di, s) in ctx.syntax.iter().enumerate() {
        let Some(s) = s.as_ref().filter(|_| !skip_doc[di]) else {
            continue;
        };
        for t in s.tries.iter().filter(|t| !t.nested) {
            let Some(from) = ctx.enclosing(di, t.at) else {
                continue;
            };
            let Some(callee) = ctx
                .symbol_at(di, t.call_at)
                .and_then(|sym| ctx.resolve(sym, di, t.call_at))
            else {
                continue;
            };
            let (Some(e), Some(e0)) = (error_of(ctx, from), error_of(ctx, callee)) else {
                continue;
            };
            if e != e0
                && let Some(&f) = froms.get(&(e0, e))
            {
                out.push((from, f, di, t.at));
            }
        }
    }
    out
}
