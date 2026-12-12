//! Conversions through standard-library forwarding calls in MIR.
use crate::implicit_drop::{
    DropIndex, MirBasicBlock, MirFnHeader, ParsedMirFn, ParsedUnit, call_condition, innermost_impl,
    split_top_level_commas,
};
use crate::{Ctx, EdgeKind, Site};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conversion<'a> {
    From(&'a str, &'a str),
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

fn mir_call<'a>(
    ctx: &Ctx,
    from: usize,
    block: &MirBasicBlock<'a>,
) -> Option<(Conversion<'a>, bool)> {
    let (call, _) = block.terminator?.rsplit_once(" -> ")?;
    if !call.contains(" = <") {
        return None;
    }
    let callee = block.call_before(call)?.1.callee;
    let (types, method) = callee.strip_prefix('<')?.rsplit_once(">::")?;
    let (receiver, trait_ty) = types.split_once(" as ")?;
    match method {
        "into" => {
            let args = type_args(
                trait_ty,
                &["Into", "std::convert::Into", "core::convert::Into"],
            )?;
            let [dst] = args.as_slice() else { return None };
            if trait_ty.starts_with("Into<") && !is_standard_into(ctx, from) {
                return None;
            }
            Some((Conversion::From(receiver, dst), true))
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
            .then_some((Conversion::From(src, dst), false))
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
        _ => return None,
    };
    is_concrete(ctx, index, key).then_some(key)
}

fn is_standard_into(ctx: &Ctx, from: usize) -> bool {
    let d = &ctx.defs[from];
    let Some(syn) = &ctx.syntax[d.doc] else {
        return false;
    };
    syn.calls.iter().any(|call| {
        call.name == "into"
            && d.range.contains(call.at)
            && ctx.enclosing(d.doc, call.at) == Some(from)
            && ctx.symbol_at(d.doc, call.at).is_some_and(|sym| {
                sym.split(' ').nth(2) == Some("core")
                    && sym.ends_with(" convert/impl#[T][`Into<U>`]into().")
            })
    })
}

type Target = (usize, usize);
type CompiledImpl<'a> = (Target, Conversion<'a>, usize);

fn conversion_impls<'a>(ctx: &Ctx, units: &'a [ParsedUnit]) -> Vec<CompiledImpl<'a>> {
    let mut impls = Vec::new();
    for (target, _, fns) in units {
        let Some((pkg, target_idx)) = *target else {
            continue;
        };
        for f in fns {
            let MirFnHeader::ImplMethod { method, .. } = &f.header else {
                continue;
            };
            if method == "from"
                && let Some(to) = f.caller
                && let Some(key) = compiled_impl(ctx, to, f)
            {
                impls.push(((pkg, target_idx), key, to));
            }
        }
    }
    impls
}

fn concrete_target(
    ctx: &Ctx,
    index: &DropIndex<'_>,
    impls: &[CompiledImpl<'_>],
    target: Target,
    from: usize,
    key: Conversion<'_>,
) -> Option<usize> {
    if !is_concrete(ctx, from, key) {
        return None;
    }
    let mut candidates = impls
        .iter()
        .filter(|&&(owner, k, _)| {
            k == key
                && index.impl_visible(target, owner)
                && (owner == target
                    || match key {
                        Conversion::From(src, dst) => {
                            !index.mir_type_ambiguous(target, src)
                                && !index.mir_type_ambiguous(target, dst)
                        }
                    })
        })
        .map(|&(_, _, to)| to);

    let to = candidates.next()?;
    (from != to && !candidates.any(|other| other != to)).then_some(to)
}

/// Match the compiler's resolved conversion types to active manual implementations.
pub(crate) fn mir_edges(
    ctx: &Ctx,
    index: &DropIndex<'_>,
    units: &[ParsedUnit],
) -> Vec<(usize, Site)> {
    let impls = conversion_impls(ctx, units);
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
            let Some(from) = f.caller else {
                continue;
            };
            let mut calls: Vec<_> = f
                .blocks
                .values()
                .filter_map(|b| Some((b, mir_call(ctx, from, b)?)))
                .collect();
            if calls.is_empty() {
                continue;
            }
            calls.sort_unstable_by_key(|(block, _)| block.id);
            for (block, (key, via_into)) in calls {
                let Some(to) = concrete_target(ctx, index, &impls, (pkg, target_idx), from, key)
                else {
                    continue;
                };
                let Conversion::From(_, dst) = key;
                let via = via_into.then(|| format!("into(From) {dst}"));
                out.push((
                    from,
                    Site {
                        to,
                        kind: EdgeKind::Call,
                        cond: call_condition(ctx, from, block),
                        via,
                        inferred: true,
                        site: None,
                    },
                ));
            }
        }
    }
    out
}
