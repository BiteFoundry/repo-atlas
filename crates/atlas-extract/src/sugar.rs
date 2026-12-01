//! Compiler-observed calls through a concrete workspace implementation of a standard trait.
use super::{
    AnalysisStats, DropIndex, MirFnHeader, MirUnit, ParsedMirFn, ParsedUnit, TypeId,
    innermost_impl, mir_base, mir_pos_to_scip, parse_impl_span, parse_mir_functions_as,
    parse_mir_type_base_and_args, split_last_mir_segment, split_mir_call,
};
use crate::callable::{ClosureExecution, ExecEvidence};
use crate::index::{Kind, Pos, Range};
use crate::workspace::DepKind;
use crate::{Ctx, EdgeKind, LIB_KINDS, Site};
use std::collections::{HashMap, HashSet};

type Target = (usize, usize);
type Implementations<'a> = HashMap<(usize, Receiver<'a>), Vec<(Target, usize, &'a str)>>;
type CrateReexports = HashSet<(Target, Target)>;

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

// Rustc can print the defining crate's name after the facade, even when the
// public extern crate declaration has an alias used by all source references.
pub(super) fn crate_reexports(ctx: &Ctx) -> CrateReexports {
    let mut routes = CrateReexports::new();
    for (di, doc) in ctx.ix.documents.iter().enumerate() {
        let Some(facade) = ctx.target_of_doc(di) else {
            continue;
        };
        let package = &ctx.ws.packages[facade.0];
        let root = &package.targets[facade.1];
        let Some(deps) = package.deps.as_ref() else {
            continue;
        };
        if deps.is_empty() || root.src_path != doc.path {
            continue;
        }
        let Some(file) = ctx.texts[di]
            .as_deref()
            .and_then(|text| syn::parse_file(text).ok())
        else {
            continue;
        };
        for item in file.items {
            let syn::Item::ExternCrate(export) = item else {
                continue;
            };
            if !matches!(export.vis, syn::Visibility::Public(_)) {
                continue;
            }
            for (pkg, origin) in ctx.ws.packages.iter().enumerate() {
                if !deps.contains(&origin.name) {
                    continue;
                }
                for (ti, lib) in origin.targets.iter().enumerate() {
                    if lib.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str()))
                        && package.dep_edges.as_ref().map_or_else(
                            || export.ident == lib.name.replace('-', "_"),
                            |edges| {
                                edges.iter().any(|edge| {
                                    edge.kind == DepKind::Normal
                                        && edge.package == origin.name
                                        && export.ident
                                            == edge
                                                .rename
                                                .as_ref()
                                                .unwrap_or(&lib.name)
                                                .replace('-', "_")
                                })
                            },
                        )
                    {
                        routes.insert((facade, (pkg, ti)));
                    }
                }
            }
        }
    }
    routes
}

fn resolve_receiver<'a>(
    ctx: &Ctx,
    index: &'a DropIndex<'_>,
    reexports: &CrateReexports,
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
            let name = pkg_info.targets[owner_target].name.replace('-', "_");
            let explicit = path.split_once("::").is_some_and(|(prefix, rest)| {
                let rest = if prefix == name {
                    rest
                } else {
                    let Some((origin, tail)) = rest.split_once("::") else {
                        return false;
                    };
                    let caller = &ctx.ws.packages[target.0];
                    if origin != name
                        || !index.crate_ident_to_lib.get(prefix).is_some_and(|facades| {
                            facades.iter().any(|&facade| {
                                (facade == target
                                    || caller.deps.as_ref().is_some_and(|deps| {
                                        deps.contains(&ctx.ws.packages[facade.0].name)
                                    }))
                                    && reexports.contains(&(facade, (*pkg, owner_target)))
                            })
                        })
                    {
                        return false;
                    }
                    tail
                };
                rest == item_path
                    || (!rest.contains("::") && Some(rest) == item_path.rsplit("::").next())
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

/// Count indexed standard references in this body's source scope, including macro
/// arguments. A nested closure has a separate MIR body and its own references.
fn to_string_references(ctx: &Ctx, owner: usize, scope: Range) -> usize {
    let d = &ctx.defs[owner];
    let Some(syn) = &ctx.syntax[d.doc] else {
        return 0;
    };
    ctx.ix.documents[d.doc]
        .refs
        .iter()
        .filter(|r| {
            scope.contains(r.at)
                && r.symbol.split(' ').nth(2) == Some("alloc")
                && (r.symbol.ends_with(" string/impl#[T][ToString]to_string().")
                    || r.symbol.ends_with(" string/ToString#to_string()."))
                && ctx.enclosing(d.doc, r.at) == Some(owner)
                && !syn.callable.closures.iter().any(|closure| {
                    closure.range != scope
                        && scope.contains(closure.at)
                        && closure.range.contains(r.at)
                })
        })
        .map(|r| r.at)
        .collect::<HashSet<_>>()
        .len()
}

fn closure_position(ctx: &Ctx, owner: usize, f: &ParsedMirFn<usize>) -> Option<Pos> {
    let (_, receiver) = f.params.first()?;
    let (kind, span) = receiver.split_once('{')?.1.split_once('@')?;
    if !matches!(
        kind,
        "closure" | "async closure" | "async closure body" | "async block"
    ) {
        return None;
    }
    let span = parse_impl_span(span.split_once('}')?.0)?;
    let doc = ctx.defs[owner].doc;
    let path = &ctx.ix.documents[doc].path;
    if span.file != *path
        && !span
            .file
            .strip_suffix(path)
            .is_some_and(|p| p.ends_with('/'))
    {
        return None;
    }
    Some(mir_pos_to_scip(
        ctx.texts[doc].as_deref(),
        span.start_line,
        span.start_col,
    ))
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
    raw_units: &[MirUnit],
    exec: &ExecEvidence,
) -> Vec<(usize, Site)> {
    let mut stats = AnalysisStats::default();
    let mut impls = Implementations::new();
    let reexports = crate_reexports(ctx);
    for (target, _, fns) in units {
        let Some(target) = *target else { continue };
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
            let Some(receiver) = resolve_receiver(ctx, index, &reexports, target, to, raw) else {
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
    for ((target, _, fns), unit) in units.iter().zip(raw_units) {
        let Some(target) = *target else { continue };
        let mapped: Vec<_> = fns
            .iter()
            .map(|f| (index.resolve_caller(target.0, target.1, f, &mut stats), f))
            .collect();
        let owners = mapped
            .iter()
            .filter_map(|&(from, f)| {
                Some((
                    &f.header,
                    from.or_else(|| mir_base::caller(index, target, f))?,
                ))
            })
            .collect();
        let closures = parse_mir_functions_as(&unit.text, |head| {
            let (_, name) = split_last_mir_segment(head)?;
            if !name.starts_with("{closure#") {
                return None;
            }
            mir_base::body_owner(ctx, &owners, head)
        });
        let functions = mapped.into_iter().filter_map(|(from, f)| {
            let from = from?;
            Some((from, &f.blocks, Some(ctx.defs[from].range)))
        });
        let closures = closures.iter().filter_map(|f| {
            let from = f.header;
            let at = closure_position(ctx, from, f);
            if at.is_some_and(|at| exec.closure_execution(from, at) == ClosureExecution::Discarded)
            {
                return None;
            }
            let scope = at.and_then(|at| {
                ctx.syntax[ctx.defs[from].doc]
                    .as_ref()?
                    .callable
                    .closures
                    .iter()
                    .filter(|closure| closure.range.contains(at))
                    .max_by_key(|closure| closure.at)
                    .map(|closure| closure.range)
            });
            Some((from, &f.blocks, scope))
        });
        for (from, blocks, scope) in functions.chain(closures) {
            let mut calls: Vec<_> = blocks
                .values()
                .filter_map(|blk| Some((blk.id, split_call(blk.terminator.as_deref()?)?)))
                .collect();
            if calls.is_empty() {
                continue;
            }
            calls.sort_unstable_by_key(|(id, _)| *id);
            let display_calls = calls
                .iter()
                .filter(|(_, (id, _, _))| BRIDGES[*id].call == "to_string")
                .count();
            let short_display = display_calls > 0
                && scope
                    .is_some_and(|scope| to_string_references(ctx, from, scope) == display_calls);
            for (_, (id, raw, path)) in calls {
                let bridge = &BRIDGES[id];
                if path == bridge.trait_name
                    && (conflicts.contains(&(ctx.defs[from].sym.package.as_str(), path))
                        || (bridge.call == "to_string" && !short_display))
                {
                    continue;
                }
                let Some(receiver) = resolve_receiver(ctx, index, &reexports, target, from, raw)
                else {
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
