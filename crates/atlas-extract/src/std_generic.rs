//! Inferred edges for standard Default APIs and concrete standard-trait instantiations.
use super::{
    AnalysisStats, DropIndex, MirFnHeader, MirUnit, ParsedMirFn, ParsedUnit, TypeId,
    find_param_parens, innermost_impl, parse_fn_header, parse_mir_type_base_and_args,
    split_last_mir_segment, split_mir_call, strip_mir_turbofish,
};
use crate::syntax::TyRaw;
use crate::{Ctx, EdgeKind, Site};
use std::collections::HashMap;

type Target = (usize, usize);

#[derive(PartialEq, Eq)]
enum Type {
    Primitive(&'static str),
    Parameter(String),
    Nominal(TypeId, Vec<Type>),
}

fn primitive(name: &str) -> Option<Type> {
    [
        "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32",
        "i64", "i128", "isize", "f32", "f64", "()",
    ]
    .into_iter()
    .find(|&p| p == name)
    .map(Type::Primitive)
}

fn unique<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

fn mir_type(index: &DropIndex, target: Target, raw: &str) -> Option<Type> {
    if let Some(ty) = primitive(raw) {
        return Some(ty);
    }
    let (path, args) = parse_mir_type_base_and_args(raw)?;
    let name = path.segments.join("::");
    let external = name
        .split_once("::")
        .and_then(|(head, tail)| Some((index.crate_ident_to_lib.get(head)?, tail)));
    let candidates = index
        .type_by_path
        .iter()
        .filter_map(|((pkg, path), entries)| {
            let matches_path = (*pkg == target.0 && path == &name)
                || (name == path.rsplit("::").next()?)
                || external.is_some_and(|(libs, tail)| {
                    path == tail && libs.iter().any(|&(p, _)| p == *pkg)
                });
            matches_path.then_some((*pkg, entries))
        });
    let tid = unique(candidates.flat_map(|(pkg, entries)| {
        entries.iter().filter_map(move |(t, tid)| {
            let visible = t.map_or_else(
                || {
                    pkg == target.0
                        || index.reachable_pkgs[target.0]
                            .as_ref()
                            .is_some_and(|p| p.contains(&pkg))
                },
                |t| index.impl_visible(target, (pkg, t)),
            );
            visible.then_some(tid)
        })
    }))?;
    let args = args
        .into_iter()
        .filter(|a| !a.starts_with('\''))
        .map(|a| mir_type(index, target, a))
        .collect::<Option<_>>()?;
    Some(Type::Nominal(tid.clone(), args))
}

fn source_type(ctx: &Ctx, doc: usize, ty: &TyRaw, params: &[String]) -> Option<Type> {
    let TyRaw::Path {
        name,
        args,
        at,
        segs,
        qself: false,
        ..
    } = ty
    else {
        return None;
    };
    if *segs == 1 && args.is_empty() {
        if params.contains(name) {
            return Some(Type::Parameter(name.clone()));
        }
        if let Some(ty) = primitive(name) {
            return Some(ty);
        }
    }
    let sym = ctx.symbol_at(doc, *at)?;
    if ctx.ix.kind(sym) != crate::index::Kind::Type {
        return None;
    }
    let tid = TypeId {
        sym: sym.into(),
        local_scope: None,
    };
    let args = args
        .iter()
        .map(|arg| source_type(ctx, doc, arg, params))
        .collect::<Option<_>>()?;
    Some(Type::Nominal(tid, args))
}

fn standard_symbol(raw: &str) -> Option<(&str, &str)> {
    let pkg = raw.split(' ').nth(2)?;
    matches!(pkg, "core" | "alloc" | "std").then_some((pkg, raw.splitn(5, ' ').nth(4)?))
}

fn source_calls<'a>(
    ctx: &Ctx<'a>,
    from: usize,
) -> impl Iterator<Item = (crate::index::Pos, &'a str)> {
    let def = &ctx.defs[from];
    ctx.syntax[def.doc]
        .iter()
        .flat_map(|syn| {
            let start = syn.calls.partition_point(|call| call.at < def.range.start);
            syn.calls[start..]
                .iter()
                .take_while(|call| def.range.contains(call.at))
        })
        .filter_map(move |call| {
            if ctx.enclosing(def.doc, call.at) != Some(from) {
                return None;
            }
            Some((call.at, ctx.symbol_at(def.doc, call.at)?))
        })
}

fn is_generic(ctx: &Ctx, from: usize, ty: &str) -> bool {
    let def = &ctx.defs[from];
    ctx.syntax[def.doc].as_ref().is_some_and(|syn| {
        syn.generics
            .iter()
            .filter(|g| g.range.contains(def.at))
            .any(|g| {
                ty.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|p| {
                        g.params.iter().any(|(name, _)| p == name)
                            || g.const_params.iter().any(|name| p == name)
                    })
            })
    })
}

fn callee(line: &str) -> Option<&str> {
    let (call, _) = line.split_once(" -> [")?;
    split_mir_call(call).map(|(_, callee, _)| callee)
}

fn calls(f: &ParsedMirFn) -> impl Iterator<Item = &str> {
    f.blocks
        .values()
        .filter_map(|b| callee(b.terminator.as_deref()?))
}

#[derive(Clone, Copy)]
enum DefaultApi {
    Option,
    Result,
    Entry,
    Take,
}

impl DefaultApi {
    fn from_mir(callee: &str) -> Option<(Self, &str)> {
        let (path, args) = strip_mir_turbofish(callee);
        if matches!(path, "std::mem::take" | "core::mem::take" | "take") {
            return Some((Self::Take, *args?.first()?));
        }
        let (owner, method) = split_last_mir_segment(callee)?;
        let (owner, args) = strip_mir_turbofish(owner);
        let args = args?;
        match (owner, method) {
            ("Option" | "std::option::Option" | "core::option::Option", "unwrap_or_default") => {
                Some((Self::Option, *args.first()?))
            }
            ("Result" | "std::result::Result" | "core::result::Result", "unwrap_or_default") => {
                Some((Self::Result, *args.first()?))
            }
            (
                "Entry"
                | "std::collections::hash_map::Entry"
                | "std::collections::btree_map::Entry"
                | "alloc::collections::btree::map::entry::Entry",
                "or_default",
            ) => Some((
                Self::Entry,
                args.into_iter().filter(|a| !a.starts_with('\'')).nth(1)?,
            )),
            _ => None,
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Option | Self::Result => "unwrap_or_default",
            Self::Entry => "or_default",
            Self::Take => "take",
        }
    }

    fn matches(self, raw: &str) -> bool {
        let Some((pkg, path)) = standard_symbol(raw) else {
            return false;
        };
        match self {
            Self::Option => {
                pkg == "core"
                    && path.starts_with("option/impl#[")
                    && path.ends_with("]unwrap_or_default().")
            }
            Self::Result => {
                pkg == "core"
                    && path.starts_with("result/impl#[")
                    && path.ends_with("]unwrap_or_default().")
            }
            Self::Entry => {
                ((pkg == "std" && path.starts_with("collections/hash/map/impl#["))
                    || (pkg == "alloc" && path.starts_with("collections/btree/map/entry/impl#[")))
                    && path.ends_with("]or_default().")
            }
            Self::Take => (pkg, path) == ("core", "mem/take()."),
        }
    }
}

struct Impl<'a> {
    ty: Type,
    trait_: &'a str,
    args: Vec<Type>,
    method: &'a str,
}

impl Impl<'_> {
    fn applies(&self, ty: &Type, args: &[Type]) -> bool {
        fn matches<'a>(
            pattern: &'a Type,
            actual: &'a Type,
            bindings: &mut HashMap<&'a str, &'a Type>,
        ) -> bool {
            match (pattern, actual) {
                (Type::Parameter(name), _) => *bindings.entry(name).or_insert(actual) == actual,
                (Type::Nominal(p, ps), Type::Nominal(a, args)) => {
                    p == a
                        && ps.len() == args.len()
                        && ps.iter().zip(args).all(|(p, a)| matches(p, a, bindings))
                }
                _ => pattern == actual,
            }
        }
        let mut bindings = HashMap::new();
        self.args.len() == args.len()
            && matches(&self.ty, ty, &mut bindings)
            && self
                .args
                .iter()
                .zip(args)
                .all(|(p, a)| matches(p, a, &mut bindings))
    }
}

fn manual_impl<'a>(ctx: &Ctx<'a>, to: usize) -> Option<Impl<'a>> {
    let d = &ctx.defs[to];
    let (_, Some(_)) = d.sym.impl_of()? else {
        return None;
    };
    let (_, im) = innermost_impl(ctx, d.doc, d.at)?;
    let (_, at) = im.trait_.as_ref()?;
    let trait_ = ctx.symbol_at(d.doc, *at)?;
    standard_symbol(trait_)?;
    let params: Vec<_> = ctx.syntax[d.doc]
        .as_ref()?
        .generics
        .iter()
        .filter(|g| g.range == im.range)
        .flat_map(|g| g.params.iter().map(|(p, _)| p.clone()))
        .collect();
    let ty = source_type(ctx, d.doc, &im.self_ty, &params)?;
    let args = im
        .trait_args
        .iter()
        .map(|arg| source_type(ctx, d.doc, arg, &params))
        .collect::<Option<_>>()?;
    Some(Impl {
        ty,
        trait_,
        args,
        method: d.sym.method()?,
    })
}

struct Bound<'a> {
    param: usize,
    arity: usize,
    trait_: &'a str,
    method: &'a str,
    args: Vec<Type>,
}

fn bound<'a>(
    ctx: &Ctx<'a>,
    index: &DropIndex,
    target: Target,
    from: usize,
    callee: &'a str,
) -> Option<Bound<'a>> {
    let (head, _) = strip_mir_turbofish(callee);
    let (types, method) = head.strip_prefix('<')?.rsplit_once(">::")?;
    let (param, trait_ty) = types.split_once(" as ")?;
    let def = &ctx.defs[from];
    let syn = ctx.syntax[def.doc].as_ref()?;
    let sig = syn.fn_sigs.iter().find(|s| s.at == def.at)?;
    let param = sig.generics.iter().position(|(p, _)| p == param)?;
    let (path, args) = parse_mir_type_base_and_args(trait_ty)?;
    let trait_name = path.segments.last()?;
    let trait_ = unique(source_calls(ctx, from).filter_map(|(_, raw)| {
        let owner = raw.strip_suffix("().")?.strip_suffix(method)?;
        let (_, scip_owner) = standard_symbol(owner)?;
        (scip_owner.rsplit('/').next()?.strip_suffix('#')? == trait_name).then_some(owner)
    }))?;
    if args.iter().any(|arg| is_generic(ctx, from, arg)) {
        return None;
    }
    let args = args
        .into_iter()
        .filter(|a| !a.starts_with('\''))
        .map(|a| mir_type(index, target, a))
        .collect::<Option<_>>()?;
    Some(Bound {
        param,
        arity: sig.generics.len(),
        trait_,
        method,
        args,
    })
}

fn inferred(to: usize, kind: EdgeKind, via: String) -> Site {
    Site {
        to,
        kind,
        cond: None,
        via: Some(via),
        inferred: true,
    }
}

/// MIR can name an instance from inside a closure even though closures have no graph node.
/// Use the enclosing named body's SCIP calls to identify the workspace callee.
fn instances(text: &str) -> impl Iterator<Item = (MirFnHeader, &str, Vec<&str>)> {
    let mut parent = None;
    text.lines().filter_map(move |line| {
        if line.starts_with("fn ") {
            parent = find_param_parens(line).and_then(|(open, _)| {
                let head = line.get(3..open)?;
                parse_fn_header(head.split("::{closure#").next()?)
            });
            return None;
        }
        if line.starts_with('}') {
            parent = None;
        }
        let parent = parent.as_ref()?;
        if !line.contains("::<") {
            return None;
        }
        let (path, args) = strip_mir_turbofish(callee(line)?);
        if path
            .split_once("::")
            .is_some_and(|(head, _)| matches!(head, "std" | "core" | "alloc"))
        {
            return None;
        }
        path.split("::")
            .all(|segment| {
                !segment.is_empty() && segment.chars().all(|c| c.is_alphanumeric() || c == '_')
            })
            .then_some((parent.clone(), path, args?))
    })
}

pub(super) fn mir_edges(
    ctx: &Ctx,
    index: &DropIndex,
    units: &[ParsedUnit],
    mir: &[MirUnit],
) -> Vec<(usize, Site)> {
    let declared: HashMap<_, _> = (0..ctx.defs.len())
        .filter(|&i| ctx.is_graph(i))
        .filter_map(|i| Some((i, manual_impl(ctx, i)?)))
        .collect();
    let methods: std::collections::HashSet<_> = declared.values().map(|im| im.method).collect();
    let mut stats = AnalysisStats::default();
    let mut compiled = Vec::new();
    let mut bounds: HashMap<_, Vec<_>> = HashMap::new();
    let mut defaults = Vec::new();
    for (target, _, fns) in units {
        let Some(target) = *target else { continue };
        for f in fns {
            if let MirFnHeader::ImplMethod { method, .. } = &f.header
                && methods.contains(method.as_str())
                && let Some(to) = index.resolve_caller(target.0, target.1, f, &mut stats)
                && let Some(im) = declared.get(&to)
            {
                compiled.push((target, to, im));
            }
            let supported: Vec<_> = calls(f).filter_map(DefaultApi::from_mir).collect();
            let has_ufcs = calls(f).any(|c| c.starts_with('<') && c.contains(" as "));
            if supported.is_empty() && !has_ufcs {
                continue;
            }
            let Some(from) = index.resolve_caller(target.0, target.1, f, &mut stats) else {
                continue;
            };
            for (api, raw) in supported {
                if !is_generic(ctx, from, raw)
                    && source_calls(ctx, from).any(|(_, s)| api.matches(s))
                    && let Some(ty @ Type::Nominal(..)) = mir_type(index, target, raw)
                {
                    defaults.push((target, from, api, raw, ty));
                }
            }
            for b in calls(f).filter_map(|call| bound(ctx, index, target, from, call)) {
                bounds.entry((target, from)).or_default().push(b);
            }
        }
    }

    let mut out = Vec::new();
    for (target, from, api, raw, ty) in defaults {
        let matches = compiled.iter().filter_map(|&(owner, to, im)| {
            (index.impl_visible(target, owner)
                && im.applies(&ty, &[])
                && im.method == "default"
                && standard_symbol(im.trait_) == Some(("core", "default/Default#")))
            .then_some(to)
        });
        if let Some(to) = unique(matches) {
            out.push((
                from,
                inferred(
                    to,
                    EdgeKind::Call,
                    format!("{}(Default) {raw}", api.method()),
                ),
            ));
        }
    }
    if !bounds.is_empty() {
        for ((target, _, fns), unit) in units.iter().zip(mir) {
            let Some(target) = *target else { continue };
            for (header, path, args) in instances(&unit.text) {
                let name = path.rsplit("::").next().expect("validated MIR path");
                if !bounds
                    .keys()
                    .any(|&(_, f)| ctx.defs[f].sym.method() == Some(name))
                {
                    continue;
                }
                let Some(body) = fns.iter().find(|f| f.header == header) else {
                    continue;
                };
                let Some(caller) = index.resolve_caller(target.0, target.1, body, &mut stats)
                else {
                    continue;
                };
                let doc = ctx.defs[caller].doc;
                let callee = unique(source_calls(ctx, caller).filter_map(|(at, raw)| {
                    let to = ctx.resolve(raw, doc, at)?;
                    let sym = &ctx.defs[to].sym;
                    let matches_path = path == name || {
                        let crate_path = sym.crate_path();
                        crate_path == path
                            || crate_path
                                .strip_suffix(path)
                                .is_some_and(|p| p.ends_with("::"))
                            || path.strip_suffix(&crate_path).is_some_and(|p| {
                                p.strip_suffix("::")
                                    .is_some_and(|p| p == sym.package.replace('-', "_"))
                            })
                    };
                    (sym.method() == Some(name) && matches_path).then_some(to)
                }));
                let Some(from) = callee else { continue };
                let args: Vec<_> = args.into_iter().filter(|a| !a.starts_with('\'')).collect();
                for (&(owner, function), sites) in &bounds {
                    if function != from || !index.impl_visible(target, owner) {
                        continue;
                    }
                    for b in sites {
                        if args.len() != b.arity || is_generic(ctx, caller, args[b.param]) {
                            continue;
                        }
                        let Some(ty @ Type::Nominal(..)) = mir_type(index, target, args[b.param])
                        else {
                            continue;
                        };
                        let matches = compiled.iter().filter_map(|&(owner, to, im)| {
                            (index.impl_visible(target, owner)
                                && im.trait_ == b.trait_
                                && im.applies(&ty, &b.args)
                                && im.method == b.method)
                                .then_some(to)
                        });
                        if let Some(to) = unique(matches) {
                            let name = b
                                .trait_
                                .rsplit('/')
                                .next()
                                .unwrap_or("")
                                .trim_end_matches('#');
                            out.push((
                                from,
                                inferred(
                                    to,
                                    EdgeKind::Dyn,
                                    format!("std bound({name}) {}", args[b.param]),
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
    out.sort_unstable_by(|(af, a), (bf, b)| (af, a.to, &a.via).cmp(&(bf, b.to, &b.via)));
    out
}

pub(crate) fn is_generic_site(site: &Site) -> bool {
    site.via.as_deref().is_some_and(|v| {
        v.starts_with("unwrap_or_default(Default) ")
            || v.starts_with("or_default(Default) ")
            || v.starts_with("take(Default) ")
            || v.starts_with("std bound(")
    })
}

pub(crate) fn append_sites(out: &mut [Vec<Site>], pending: Vec<(usize, Site)>) {
    for (from, site) in pending {
        if from != site.to && !out[from].iter().any(|existing| existing.to == site.to) {
            out[from].push(site);
        }
    }
}
