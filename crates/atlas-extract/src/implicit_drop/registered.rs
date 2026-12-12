//! Inferred edges for external trait-object coercions in stable MIR.

use super::{
    AnalysisStats, DropIndex, MirFnHeader, OwnedTy, ParsedMirFn, ParsedUnit, TypeId,
    innermost_impl, parse_copy_or_move_local, parse_mir_type_base_and_args,
};
use crate::index::Sym;
use crate::symbol::{Desc, Symbol};
use crate::syntax::TyRaw;
use crate::{Ctx, EdgeKind, Site, trait_name};

const VIA: &str = "unsize as ";
type Sites = Vec<(usize, Site)>;

fn pointee(ty: &str) -> Option<&str> {
    ty.strip_prefix('&')
        .map(|ty| ty.strip_prefix("mut ").unwrap_or(ty))
        .or_else(|| ty.strip_prefix("*const "))
        .or_else(|| ty.strip_prefix("*mut "))
}

fn unsized_types<'a>(f: &'a ParsedMirFn, stmt: &'a str) -> Option<(&'a str, String)> {
    let (expr, _) = stmt.split_once(" (PointerCoercion(Unsize,")?;
    let (_, cast) = expr.split_once(" = ")?;
    let (operand, mut dest) = cast.rsplit_once(" as ")?;
    let mut source = operand_type(f, operand)?;

    // Follow corresponding pointer layers. Only the concrete type erased by the
    // object counts, so e.g. &Option<T> -> &dyn Debug does not identify T.
    while !dest.starts_with("dyn ") {
        if let (Some(from), Some(to)) = (pointee(source), pointee(dest)) {
            (source, dest) = (from, to);
            continue;
        }
        let (from_path, from_args) = parse_mir_type_base_and_args(source)?;
        let (to_path, to_args) = parse_mir_type_base_and_args(dest)?;
        if from_path != to_path
            || !matches!(
                from_path.segments.last()?.as_str(),
                "Box" | "Arc" | "Rc" | "Pin"
            )
        {
            return None;
        }
        (source, dest) = (from_args.first()?, to_args.first()?);
    }
    let object = syn::parse_str::<syn::TypeTraitObject>(dest).ok()?;
    let syn::TypeParamBound::Trait(bound) = object.bounds.first()? else {
        return None;
    };
    let trait_path = bound
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    Some((source, trait_path))
}

fn operand_type<'a>(f: &'a ParsedMirFn, operand: &'a str) -> Option<&'a str> {
    Some(if let Some(local) = parse_copy_or_move_local(operand) {
        f.locals
            .get(&local)
            .or_else(|| {
                f.params
                    .iter()
                    .find(|(id, _)| *id == local)
                    .map(|(_, ty)| ty)
            })?
            .as_str()
    } else {
        let place = operand
            .strip_prefix("move (")
            .or_else(|| operand.strip_prefix("copy ("))?;
        place.strip_suffix(')')?.rsplit_once(": ")?.1
    })
}

struct Method<'a> {
    owner: (usize, usize),
    block: (usize, usize),
    ty: &'a str,
    trait_: Symbol,
    to: usize,
}

fn manual_method<'a>(
    ctx: &Ctx<'a>,
    index: &DropIndex<'_>,
    owner: (usize, usize),
    f: &ParsedMirFn,
) -> Option<Method<'a>> {
    let MirFnHeader::ImplMethod { .. } = &f.header else {
        return None;
    };
    let to = f.caller?;
    let def = &ctx.defs[to];
    let written_trait = def.sym.impl_of()?.1?;
    let (block, im) = innermost_impl(ctx, def.doc, def.at)?;
    let (name, at) = im.trait_.as_ref()?;
    let trait_ = Symbol::parse(ctx.symbol_at(def.doc, *at)?)?;
    if trait_name(written_trait) != name
        || index.members.contains(&trait_.package)
        || !ctx.syntax[def.doc]
            .as_ref()?
            .fn_sigs
            .iter()
            .any(|sig| sig.at == def.at)
    {
        return None;
    }
    let TyRaw::Path {
        at, qself: false, ..
    } = im.self_ty
    else {
        return None;
    };
    let ty = ctx.symbol_at(def.doc, at)?;
    index
        .members
        .contains(&Symbol::parse(ty)?.package)
        .then_some(Method {
            owner,
            block: (def.doc, block),
            ty,
            trait_,
            to,
        })
}

fn source_type(
    index: &DropIndex<'_>,
    target: (usize, usize),
    from: usize,
    raw: &str,
    stats: &mut AnalysisStats,
) -> Option<Sym> {
    let (path, _) = parse_mir_type_base_and_args(raw)?;
    if let [name] = path.segments.as_slice() {
        let def = &index.defs[from];
        if index.ctx.syntax[def.doc]
            .as_ref()?
            .generics
            .iter()
            .any(|g| g.range.contains(def.at) && g.params.iter().any(|(param, _)| param == name))
        {
            return None;
        }
        // Stable MIR can print a bare name even for a module type. Count all
        // visible type identities, not just the types with known manual impls.
        let mut types = index
            .type_by_path
            .iter()
            .filter(|((_, path), _)| path.rsplit("::").next() == Some(name.as_str()))
            .flat_map(|((pkg, _), entries)| {
                entries.iter().filter_map(move |(ti, id)| {
                    let visible = ti.is_some_and(|ti| index.impl_visible(target, (*pkg, ti)))
                        || (ti.is_none() && *pkg == target.0);
                    (visible && id.local_scope.is_none_or(|scope| scope == from)).then_some(id)
                })
            });
        let first = types.next()?;
        return types.all(|other| first == other).then(|| first.sym.clone());
    }
    if path
        .segments
        .first()
        .is_some_and(|part| matches!(part.as_str(), "core" | "alloc" | "std"))
    {
        return None;
    }
    let OwnedTy::Workspace {
        tid: TypeId { sym, .. },
        ..
    } = index.resolve_mir_owned_type(target.0, target.1, raw, 0, false, stats)?
    else {
        return None;
    };
    Some(sym)
}

fn rustc_host() -> Option<&'static str> {
    static HOST: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        let out = std::process::Command::new("rustc")
            .arg("-vV")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        std::str::from_utf8(&out.stdout)
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .map(|h| h.trim().to_string())
    })
    .as_deref()
}

/// MIR spells the defining library target even when Cargo gives the dependency another alias.
fn dependency_roots(
    (root, req): (&std::path::Path, &crate::workspace::FeatureRequest),
) -> Option<std::collections::HashSet<(String, String)>> {
    let locked = root.join("Cargo.lock").is_file();
    let host = rustc_host();
    let run = |offline: bool| {
        let mut cmd = std::process::Command::new("cargo");
        cmd.current_dir(root)
            .args(["metadata", "--format-version=1"])
            .args(offline.then_some("--offline"))
            .args(locked.then_some("--locked"))
            .args(req.all_features.then_some("--all-features"))
            .args(req.no_default_features.then_some("--no-default-features"));
        if let Some(host) = host {
            cmd.args(["--filter-platform", host]);
        }
        if !req.features.is_empty() {
            cmd.arg("--features").arg(req.features.join(","));
        }
        cmd.output().ok().filter(|o| o.status.success())
    };
    let out = run(true).or_else(|| run(false))?;
    let metadata = crate::Workspace::from_metadata(std::str::from_utf8(&out.stdout).ok()?).ok()?;
    let mut roots = std::collections::HashSet::new();
    for pkg in metadata.packages {
        for target in pkg.targets {
            let is_lib = target
                .kind
                .iter()
                .any(|k| crate::LIB_KINDS.contains(&k.as_str()));
            if is_lib {
                roots.insert((pkg.name.clone(), target.name.replace('-', "_")));
            }
        }
    }
    Some(roots)
}

fn matches_trait(principal: &str, trait_: &Symbol, renamed: impl FnOnce(&str) -> bool) -> bool {
    let Some((root, path)) = principal.split_once("::") else {
        return false;
    };
    let std = |p| matches!(p, "core" | "alloc" | "std");
    let std_reexport = std(root) && std(trait_.package.as_str());
    let name = trait_.crate_path();
    let path_matches = name == path
        || (!path.contains("::") && name.rsplit("::").next() == Some(path))
        || (std_reexport
            && matches!(trait_.descriptors.last(), Some(Desc::Type(ty)) if path.rsplit("::").next() == Some(ty))
            && name.split("::").next() == path.split("::").next());
    path_matches && (std_reexport || root == trait_.package.replace('-', "_") || renamed(root))
}

pub(super) fn mir_edges(ctx: &Ctx<'_>, index: &DropIndex<'_>, units: &[ParsedUnit]) -> Sites {
    let mut stats = AnalysisStats::default();
    let methods: Vec<_> = units
        .iter()
        .filter_map(|(target, _, fns)| Some(((*target)?, fns)))
        .flat_map(|(target, fns)| fns.iter().map(move |f| (target, f)))
        .filter_map(|(target, f)| manual_method(ctx, index, target, f))
        .collect();
    if methods.is_empty() {
        return Vec::new();
    }
    let aliases = std::cell::LazyCell::new(|| {
        ctx.compiler_workspace
            .and_then(dependency_roots)
            .unwrap_or_default()
    });
    let mut out = Vec::new();
    for (target, _, fns) in units {
        let Some(target) = *target else { continue };
        for f in fns {
            let mut coercions = f
                .blocks
                .values()
                .flat_map(|block| &block.stmts)
                .filter_map(|stmt| unsized_types(f, stmt))
                .peekable();
            if coercions.peek().is_none() {
                continue;
            }
            let Some(from) = f.caller else {
                continue;
            };
            for (raw, trait_path) in coercions {
                let Some(ty) = source_type(index, target, from, raw, &mut stats) else {
                    continue;
                };
                append_methods(
                    index,
                    target,
                    from,
                    &methods,
                    |package, root| aliases.contains(&(package, root)),
                    (&ty, &trait_path),
                    &mut out,
                );
            }
        }
    }
    out.sort_unstable_by_key(|(from, site)| (*from, site.to));
    out.dedup_by_key(|(from, site)| (*from, site.to));
    out
}

fn append_methods(
    index: &DropIndex,
    target: (usize, usize),
    from: usize,
    methods: &[Method],
    is_alias: impl Fn(String, String) -> bool,
    (ty, trait_path): (&Sym, &str),
    out: &mut Sites,
) {
    let mut matching = methods.iter().filter(|m| {
        m.ty == ty.as_ref()
            && index.impl_visible(target, m.owner)
            && matches_trait(trait_path, &m.trait_, |root| {
                is_alias(m.trait_.package.clone(), root.into())
            })
    });
    let Some(first) = matching.next() else {
        return;
    };
    if matching.clone().any(|other| other.block != first.block) {
        return;
    }
    for m in std::iter::once(first).chain(matching) {
        if from != m.to {
            out.push((
                from,
                Site {
                    to: m.to,
                    kind: EdgeKind::Dyn,
                    cond: None,
                    via: Some(format!("{VIA}{}", m.trait_.path())),
                    inferred: true,
                    site: None,
                },
            ));
        }
    }
}

pub(crate) fn separate(sites: Sites) -> (Sites, Sites) {
    sites
        .into_iter()
        .partition(|(_, site)| !site.via.as_deref().is_some_and(|via| via.starts_with(VIA)))
}

pub(crate) fn append(sites: Sites, outgoing: &mut [Vec<Site>]) {
    for (from, site) in sites {
        if !outgoing[from].iter().any(|other| other.to == site.to) {
            outgoing[from].push(site);
        }
    }
}
