//! `?` converts the error of the call it is applied to with `From` (BUILD-GUIDE 2.1). The SCIP
//! index has no reference for that call, so the `from` a workspace `impl From<E0> for E` defines
//! is never reached. It is tied here by types only: the call's function is a workspace function
//! declared `-> Result<_, E0>`, the function the `?` is in (not a closure or `async` block) is
//! declared `-> Result<_, E>`, and `E0`, `E` and the two types of the `impl` are the same
//! symbols in the index. Error types with type arguments, aliases of `Result` and `Box<E>` are
//! left out.
use crate::implicit_drop::{
    AnalysisStats, DropIndex, MirFnHeader, ParsedMirFn, ParsedUnit, innermost_impl, split_mir_call,
    split_top_level_commas,
};
use crate::index::Pos;
use crate::syntax::TyRaw;
use crate::{Ctx, EdgeKind, Site};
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conversion<'a> {
    From(&'a str, &'a str),
    Display(&'a str),
}

fn type_args<'a>(ty: &'a str, paths: &[&str]) -> Option<Vec<&'a str>> {
    let (path, args) = ty.split_once('<')?;
    let args = args.strip_suffix('>')?;
    paths.contains(&path).then(|| split_top_level_commas(args))
}

fn result_args(ty: &str) -> Option<(&str, &str)> {
    let args = type_args(
        ty,
        &["Result", "std::result::Result", "core::result::Result"],
    )?;
    match args.as_slice() {
        [ok, err] => Some((ok, err)),
        _ => None,
    }
}

fn mir_call(term: &str) -> Option<(Conversion<'_>, Option<&str>)> {
    let (call, _) = term.rsplit_once(" -> ")?;
    if !call.contains(" = <") {
        return None;
    }
    let (_, callee, _) = split_mir_call(call)?;
    let (types, method) = callee.strip_prefix('<')?.rsplit_once(">::")?;
    let (receiver, trait_ty) = types.split_once(" as ")?;
    match method {
        "into" => {
            let args = type_args(
                trait_ty,
                &["Into", "std::convert::Into", "core::convert::Into"],
            )?;
            let [dst] = args.as_slice() else { return None };
            Some((Conversion::From(receiver, dst), Some(method)))
        }
        "to_string"
            if matches!(
                trait_ty,
                "ToString" | "std::string::ToString" | "alloc::string::ToString"
            ) =>
        {
            Some((Conversion::Display(receiver), Some(method)))
        }
        "from_residual" => {
            let args = type_args(
                trait_ty,
                &[
                    "FromResidual",
                    "std::ops::FromResidual",
                    "core::ops::try_trait::FromResidual",
                ],
            )?;
            let [residual] = args.as_slice() else {
                return None;
            };
            let (never, src) = result_args(residual)?;
            let (_, dst) = result_args(receiver)?;
            matches!(
                never,
                "Infallible" | "std::convert::Infallible" | "core::convert::Infallible"
            )
            .then_some((Conversion::From(src, dst), None))
        }
        _ => None,
    }
}

fn is_concrete(ctx: &Ctx, index: usize, key: Conversion<'_>) -> bool {
    let def = &ctx.defs[index];
    let Some(syn) = &ctx.syntax[def.doc] else {
        return false;
    };
    let types = match key {
        Conversion::From(src, dst) if src != dst => [src, dst],
        Conversion::Display(ty) => [ty, ""],
        _ => return false,
    };
    let generic = |name: &str| {
        syn.generics.iter().any(|owner| {
            owner.range.contains(def.at)
                && (owner.params.iter().any(|(p, _)| p == name)
                    || owner.const_params.iter().any(|p| p == name))
        })
    };
    !types
        .iter()
        .flat_map(|ty| ty.split(|c: char| !c.is_alphanumeric() && c != '_'))
        .any(|name| name == "Self" || (!name.is_empty() && generic(name)))
}

fn compiled_impl<'a>(ctx: &Ctx, index: usize, f: &'a ParsedMirFn) -> Option<Conversion<'a>> {
    let d = &ctx.defs[index];
    let (_, im) = innermost_impl(ctx, d.doc, d.at)?;
    let (_, at) = im.trait_.as_ref()?;
    let trait_symbol = ctx.symbol_at(d.doc, *at)?;
    let (_, receiver) = f.params.first()?;
    let key = match (
        trait_symbol.split(' ').nth(2)?,
        trait_symbol.rsplit_once(' ')?.1,
        d.sym.method()?,
    ) {
        ("core", "convert/From#", "from") => Conversion::From(receiver, f.return_ty.as_deref()?),
        ("core", "fmt/Display#", "fmt") => Conversion::Display(receiver.strip_prefix('&')?),
        _ => return None,
    };
    is_concrete(ctx, index, key).then_some(key)
}

fn is_standard_call(ctx: &Ctx, from: usize, method: &str) -> bool {
    let d = &ctx.defs[from];
    let Some(syn) = &ctx.syntax[d.doc] else {
        return false;
    };
    syn.calls.iter().any(|call| {
        call.name == method
            && d.range.contains(call.at)
            && ctx.enclosing(d.doc, call.at) == Some(from)
            && ctx.symbol_at(d.doc, call.at).is_some_and(|sym| {
                let package = sym.split(' ').nth(2);
                match method {
                    "into" => {
                        package == Some("core")
                            && sym.ends_with(" convert/impl#[T][`Into<U>`]into().")
                    }
                    "to_string" => {
                        package == Some("alloc")
                            && sym.ends_with(" string/impl#[T][ToString]to_string().")
                    }
                    _ => false,
                }
            })
    })
}

/// Match the compiler's resolved conversion types to active manual implementations.
pub(crate) fn mir_edges(
    ctx: &Ctx,
    index: &DropIndex<'_>,
    units: &[ParsedUnit],
) -> Vec<(usize, Site)> {
    let mut stats = AnalysisStats::default();
    let mut impls = Vec::new();
    for (target, _, fns) in units {
        let Some((pkg, target_idx)) = *target else {
            continue;
        };
        for f in fns {
            let MirFnHeader::ImplMethod { method, .. } = &f.header else {
                continue;
            };
            if matches!(method.as_str(), "from" | "fmt")
                && let Some(to) = index.resolve_caller(pkg, target_idx, f, &mut stats)
                && let Some(key) = compiled_impl(ctx, to, f)
            {
                impls.push(((pkg, target_idx), key, to));
            }
        }
    }
    let mut out = Vec::new();
    for (target, _, fns) in units {
        let Some((pkg, target_idx)) = *target else {
            continue;
        };
        if !impls
            .iter()
            .any(|&(owner, _, _)| index.impl_visible((pkg, target_idx), owner))
        {
            continue;
        }
        for f in fns {
            let mut calls: Vec<_> = f
                .blocks
                .values()
                .filter_map(|b| Some((b.id, mir_call(b.terminator.as_deref()?)?)))
                .collect();
            if calls.is_empty() {
                continue;
            }
            calls.sort_unstable_by_key(|&(id, _)| id);
            let Some(from) = index.resolve_caller(pkg, target_idx, f, &mut stats) else {
                continue;
            };
            for (_, (key, method)) in calls {
                if !is_concrete(ctx, from, key)
                    || method.is_some_and(|m| !is_standard_call(ctx, from, m))
                {
                    continue;
                }
                let mut candidates = impls
                    .iter()
                    .filter(|&&(owner, k, _)| {
                        let target = (pkg, target_idx);
                        k == key
                            && index.impl_visible(target, owner)
                            && (owner == target
                                || match key {
                                    Conversion::From(src, dst) => {
                                        !index.mir_type_ambiguous(target, src)
                                            && !index.mir_type_ambiguous(target, dst)
                                    }
                                    Conversion::Display(ty) => {
                                        !index.mir_type_ambiguous(target, ty)
                                    }
                                })
                    })
                    .map(|&(_, _, to)| to);
                let Some(to) = candidates.next() else {
                    continue;
                };
                if from == to || candidates.any(|other| other != to) {
                    continue;
                }
                let via = match (method, key) {
                    (Some("into"), Conversion::From(_, dst)) => Some(format!("into(From) {dst}")),
                    (_, Conversion::Display(ty)) => Some(format!("to_string(Display) {ty}")),
                    _ => None,
                };
                out.push((
                    from,
                    Site {
                        to,
                        kind: EdgeKind::Call,
                        cond: None,
                        via,
                        inferred: true,
                    },
                ));
            }
        }
    }
    out
}
