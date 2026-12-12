use super::*;

pub(super) fn append_generic_bounds(
    index: &DropIndex,
    (lookup, target): (&CalleeLookup, Target),
    (from, body, block): (usize, &ParsedMirFn, u32),
    generic: usize,
    sig: &crate::syntax::FnSig,
    args: &[&str],
    sites: &mut Vec<(usize, u32, Site)>,
) {
    let args: Vec<_> = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with('\''))
        .collect();
    for (site, (_, call)) in body
        .blocks
        .values()
        .filter_map(|b| Some((b, b.assigned_call()?)))
    {
        let Some((owner, method)) = split_last_mir_segment(call.base) else {
            continue;
        };
        let Some((param, trait_)) = qualified(owner) else {
            continue;
        };
        if !matches!(
            trait_.split_once("::").map(|(root, _)| root),
            Some("std" | "core" | "alloc")
        ) {
            continue;
        }
        // Implicit coercions already use the direct MIR path. A generic bound
        // edge requires a method call written in the generic function.
        if named_call_in_span(index.ctx, generic, site, method).is_none() {
            continue;
        }
        let Some(actual) = sig
            .generics
            .iter()
            .position(|(name, _)| name == param)
            .and_then(|i| args.get(i))
        else {
            continue;
        };
        let printed = format!("<{actual} as {trait_}>::{method}");
        if let Some(to) = resolve(
            index,
            lookup,
            target,
            from,
            CalleePath::printed(&printed),
            call.args.len(),
            false,
        ) {
            sites.push((
                generic,
                block,
                Site {
                    to,
                    kind: EdgeKind::Dyn,
                    cond: None,
                    via: Some(format!("std bound({}) {actual}", crate::trait_name(trait_))),
                    inferred: true,
                    site: None,
                },
            ));
        }
    }
}
