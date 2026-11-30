//! Compiler-observed calls through a concrete workspace implementation of a standard trait.
use crate::implicit_drop::{
    AnalysisStats, DropIndex, MirFnHeader, ParsedUnit, TypeId, innermost_impl,
    parse_mir_type_base_and_args, split_mir_call,
};
use crate::index::Kind;
use crate::{Ctx, EdgeKind, LIB_KINDS, Site};
use std::collections::{HashMap, HashSet};

type Target = (usize, usize);
type Implementations<'a> = HashMap<(usize, Receiver<'a>), Vec<(Target, usize, &'a str)>>;

struct Bridge {
    call: &'static str,
    method: &'static str,
    trait_name: &'static str,
    std_path: &'static str,
    impl_symbol: &'static str,
    self_borrow: &'static str,
}

const BRIDGES: [Bridge; 5] = [
    Bridge {
        call: "next",
        method: "next",
        trait_name: "Iterator",
        std_path: "iter",
        impl_symbol: "iter/traits/iterator/Iterator#",
        self_borrow: "&mut ",
    },
    Bridge {
        call: "into_iter",
        method: "into_iter",
        trait_name: "IntoIterator",
        std_path: "iter",
        impl_symbol: "iter/traits/collect/IntoIterator#",
        self_borrow: "",
    },
    Bridge {
        call: "deref",
        method: "deref",
        trait_name: "Deref",
        std_path: "ops",
        impl_symbol: "ops/deref/Deref#",
        self_borrow: "&",
    },
    Bridge {
        call: "deref_mut",
        method: "deref_mut",
        trait_name: "DerefMut",
        std_path: "ops",
        impl_symbol: "ops/deref/DerefMut#",
        self_borrow: "&mut ",
    },
    Bridge {
        call: "to_string",
        method: "fmt",
        trait_name: "ToString",
        std_path: "string",
        impl_symbol: "fmt/Display#",
        self_borrow: "&",
    },
];

impl Bridge {
    fn qualified_trait(&self, path: &str) -> bool {
        let Some((krate, path)) = path.split_once("::") else {
            return false;
        };
        if self.call == "to_string" {
            return matches!(krate, "std" | "alloc") && path == "string::ToString";
        }
        matches!(krate, "std" | "core")
            && (path.rsplit_once("::") == Some((self.std_path, self.trait_name))
                || path
                    .split("::")
                    .eq(self.impl_symbol.trim_end_matches('#').split('/')))
    }

    fn impl_matches(&self, symbol: &str) -> bool {
        symbol.split(' ').nth(2) == Some("core")
            && symbol
                .rsplit_once(' ')
                .is_some_and(|(_, path)| path == self.impl_symbol)
    }

    fn via(&self, ty: &str) -> String {
        let name = if self.call == "to_string" {
            "Display"
        } else {
            self.trait_name
        };
        // Use the implementation's spelling, which stays consistent across calling targets.
        format!("{}({name}) {ty}", self.call)
    }
}

#[derive(PartialEq, Eq, Hash)]
struct Receiver<'a> {
    nominal: &'a TypeId,
    borrow: &'a str,
    arguments: Vec<&'a str>,
}

fn resolve_receiver<'a>(
    ctx: &Ctx,
    index: &'a DropIndex<'_>,
    target: Target,
    owner: usize,
    raw: &'a str,
) -> Option<Receiver<'a>> {
    let (borrow, raw) = if let Some(ty) = raw.strip_prefix("&mut ") {
        ("&mut ", ty)
    } else if let Some(ty) = raw.strip_prefix('&') {
        ("&", ty)
    } else {
        ("", raw)
    };
    let (ty, arguments) = parse_mir_type_base_and_args(raw)?;
    let arguments: Vec<_> = arguments
        .into_iter()
        .filter(|arg| !arg.starts_with('\''))
        .collect();
    let path = ty.segments.join("::");
    let d = &ctx.defs[owner];
    let syntax = ctx.syntax[d.doc].as_ref()?;
    if raw
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|name| {
            name == "Self"
                || syntax.generics.iter().any(|g| {
                    g.range.contains(d.at)
                        && (g.params.iter().any(|(p, _)| p == name)
                            || g.const_params.iter().any(|p| p == name))
                })
        })
    {
        return None;
    }
    let mut nominal = None;
    for ((pkg, item_path), entries) in &index.type_by_path {
        if ty.segments.last()?.as_str() != item_path.rsplit("::").next()? {
            continue;
        }
        for (target_idx, candidate) in entries {
            let pkg_info = &ctx.ws.packages[*pkg];
            let owner_target = if let Some(target_idx) = target_idx {
                *target_idx
            } else if *pkg == target.0 {
                target.1
            } else if let Some(lib) = pkg_info
                .targets
                .iter()
                .position(|t| t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())))
            {
                lib
            } else {
                continue;
            };
            if !index.impl_visible(target, (*pkg, owner_target)) || candidate.local_scope.is_some()
            {
                continue;
            }
            let name = &pkg_info.targets[owner_target].name;
            let explicit = path.split_once("::").is_some_and(|(prefix, rest)| {
                prefix == name.replace('-', "_")
                    && (rest == item_path
                        || (!rest.contains("::") && Some(rest) == item_path.rsplit("::").next()))
            });
            if !explicit && ty.segments.len() != 1 && !(*pkg == target.0 && &path == item_path) {
                continue;
            }
            if nominal.is_some_and(|other| other != candidate) {
                return None;
            }
            nominal = Some(candidate);
        }
    }
    Some(Receiver {
        nominal: nominal?,
        borrow,
        arguments,
    })
}

/// A qualified MIR trait path carries its own identity. Short names can be shared with
/// unrelated traits, including traits imported by a macro.
fn name_conflicts<'a>(ctx: &Ctx<'a>) -> HashSet<(&'a str, &'a str)> {
    ctx.ix
        .symbols
        .iter()
        .filter(|(sym, info)| {
            info.kind == Kind::Trait
                && sym
                    .split(' ')
                    .nth(2)
                    .is_some_and(|p| !matches!(p, "core" | "std" | "alloc"))
        })
        .filter_map(|(sym, _)| {
            let name = sym.strip_suffix('#')?.rsplit(['/', ' ']).next()?;
            Some((sym.split(' ').nth(2)?, name))
        })
        .collect()
}

/// A spanless MIR body can use short `ToString` when its calls have distinct indexed standard
/// references. Use all source references, including expanded macro arguments, and exclude
/// closures, whose calls are emitted in separate MIR bodies.
fn to_string_references(ctx: &Ctx, owner: usize) -> usize {
    let d = &ctx.defs[owner];
    let Some(syn) = &ctx.syntax[d.doc] else {
        return 0;
    };
    ctx.ix.documents[d.doc]
        .refs
        .iter()
        .filter(|r| {
            d.range.contains(r.at)
                && r.symbol.split(' ').nth(2) == Some("alloc")
                && (r.symbol.ends_with(" string/impl#[T][ToString]to_string().")
                    || r.symbol.ends_with(" string/ToString#to_string()."))
                && ctx.enclosing(d.doc, r.at) == Some(owner)
                && !syn
                    .callable
                    .closures
                    .iter()
                    .any(|closure| closure.range.contains(r.at))
        })
        .map(|r| r.at)
        .collect::<HashSet<_>>()
        .len()
}

fn split_call(term: &str) -> Option<(usize, &str, &str)> {
    let (call, _) = term.rsplit_once(" -> ")?;
    if !call.contains(" = <") {
        return None;
    }
    let (_, callee, _) = split_mir_call(call)?;
    let (types, method) = callee.strip_prefix('<')?.rsplit_once(">::")?;
    let (receiver, path) = types.rsplit_once(" as ")?;
    let id = BRIDGES.iter().position(|bridge| {
        bridge.call == method && (bridge.trait_name == path || bridge.qualified_trait(path))
    })?;
    Some((id, receiver, path))
}

pub(crate) fn mir_edges(
    ctx: &Ctx,
    index: &DropIndex<'_>,
    units: &[ParsedUnit],
) -> Vec<(usize, Site)> {
    let mut stats = AnalysisStats::default();
    let mut impls = Implementations::new();
    let active = units
        .iter()
        .filter_map(|(target, _, fns)| Some(((*target)?, fns)));
    for (target, fns) in active.clone() {
        for f in fns {
            let MirFnHeader::ImplMethod { method, .. } = &f.header else {
                continue;
            };
            let Some(id) = BRIDGES.iter().position(|bridge| bridge.method == method) else {
                continue;
            };
            let bridge = &BRIDGES[id];
            let Some(to) = index.resolve_caller(target.0, target.1, f, &mut stats) else {
                continue;
            };
            let d = &ctx.defs[to];
            let Some((_, im)) = innermost_impl(ctx, d.doc, d.at) else {
                continue;
            };
            if !im
                .trait_
                .as_ref()
                .and_then(|(_, at)| ctx.symbol_at(d.doc, *at))
                .is_some_and(|sym| bridge.impl_matches(sym))
            {
                continue;
            }
            let Some(raw) = f
                .params
                .first()
                .and_then(|(_, ty)| ty.strip_prefix(bridge.self_borrow))
            else {
                continue;
            };
            let Some(receiver) = resolve_receiver(ctx, index, target, to, raw) else {
                continue;
            };
            impls
                .entry((id, receiver))
                .or_default()
                .push((target, to, raw));
        }
    }
    if impls.is_empty() {
        return Vec::new();
    }
    let conflicts = name_conflicts(ctx);
    let mut out = Vec::new();
    for (target, fns) in active {
        for f in fns {
            let mut calls: Vec<_> = f
                .blocks
                .values()
                .filter_map(|blk| Some((blk.id, split_call(blk.terminator.as_deref()?)?)))
                .collect();
            if calls.is_empty() {
                continue;
            }
            calls.sort_unstable_by_key(|(id, _)| *id);
            let Some(from) = index.resolve_caller(target.0, target.1, f, &mut stats) else {
                continue;
            };
            let display_calls = calls
                .iter()
                .filter(|(_, (id, _, _))| BRIDGES[*id].call == "to_string")
                .count();
            let short_display =
                display_calls > 0 && to_string_references(ctx, from) == display_calls;
            for (_, (id, raw, path)) in calls {
                let bridge = &BRIDGES[id];
                if path == bridge.trait_name
                    && (conflicts.contains(&(ctx.defs[from].sym.package.as_str(), path))
                        || (bridge.call == "to_string" && !short_display))
                {
                    continue;
                }
                let Some(receiver) = resolve_receiver(ctx, index, target, from, raw) else {
                    continue;
                };
                let Some(candidates) = impls.get(&(id, receiver)) else {
                    continue;
                };
                let mut owned = candidates
                    .iter()
                    .copied()
                    .filter(|(imp_target, _, _)| index.impl_visible(target, *imp_target));
                let Some((_, to, display)) = owned.next() else {
                    continue;
                };
                if from != to && owned.all(|(_, other, _)| other == to) {
                    out.push((
                        from,
                        Site {
                            to,
                            kind: EdgeKind::Call,
                            cond: None,
                            via: Some(bridge.via(display)),
                            inferred: true,
                        },
                    ));
                }
            }
        }
    }
    out
}

pub(crate) fn append_sites(outgoing: &mut [Vec<Site>], extra: impl Iterator<Item = (usize, Site)>) {
    let mut inferred = Vec::new();
    for (from, site) in extra {
        if site.via.as_ref().is_some_and(|via| {
            BRIDGES.iter().any(|b| {
                via.strip_prefix(b.call)
                    .is_some_and(|rest| rest.starts_with('('))
            })
        }) {
            inferred.push((from, site));
        } else {
            outgoing[from].push(site);
        }
    }
    for (from, site) in inferred {
        if !outgoing[from].iter().any(|prior| prior.to == site.to) {
            outgoing[from].push(site);
        }
    }
}
