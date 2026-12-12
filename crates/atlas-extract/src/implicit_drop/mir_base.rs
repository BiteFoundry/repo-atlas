//! Direct calls and standard formatting forwarding calls from textual MIR.
use super::*;
use crate::callable::{ClosureExecution, ExecEvidence};
use crate::workspace::DepKind;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

type Target = (usize, usize);

struct Candidate<'a> {
    def: usize,
    owner: Target,
    arity: Option<usize>,
    path: String,
    lexical_path: Option<String>,
    self_ty: Option<String>,
    facades: Vec<(Target, String)>,
    module_end: usize,
    trait_ty: Option<String>,
    workspace_trait: Option<&'a str>,
    workspace_from_arg: bool,
    is_impl: bool,
}

pub(super) fn path_base(raw: &str) -> Option<String> {
    let (path, _) = parse_mir_type_base_and_args(mir_turbofish(raw).0)?;
    Some(path.segments.join("::"))
}

fn receiver_path(raw: &str) -> Option<String> {
    let (borrow, ty) = receiver_borrow(raw);
    path_base(ty).map(|path| format!("{borrow}{path}"))
}

fn trait_arg_key(raw: &str) -> Option<String> {
    // MIR erases lifetimes and can shorten argument paths. Keep the rest of
    // the spelling, including reference mutability and nested arguments.
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])')|'\w+\s*,?|(?:(?:r#)?\w+\s*::\s*)*(?:r#)?(\w+)|([^\s])"#)
            .unwrap()
    });
    let (_, args) = parse_mir_type_base_and_args(raw)?;
    Some(
        TOKENS
            .captures_iter(&args.join(","))
            .filter_map(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)))
            .map(|token| token.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

// Stable MIR can omit intervening modules. Compare ordered path segments and
// require the last segment to agree. Ambiguity is decided across visible definitions.
pub(super) fn matches_path(full: &str, printed: &str) -> bool {
    let mut full = full.rsplit("::");
    let mut printed = printed.rsplit("::");
    full.next() == printed.next() && printed.all(|part| full.any(|s| s == part))
}

fn matches_trait_path(full: &str, printed: &str) -> bool {
    const STD_CRATES: [&str; 3] = ["std", "core", "alloc"];
    if let (Some((full_root, full_path)), Some((printed_root, printed_path))) =
        (full.split_once("::"), printed.split_once("::"))
        && full_root != printed_root
        && STD_CRATES.contains(&full_root)
        && STD_CRATES.contains(&printed_root)
    {
        return matches_path(full_path, printed_path);
    }
    matches_path(full, printed)
}

fn unique(mut candidates: impl Iterator<Item = usize>) -> Option<usize> {
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

fn enclosing_source(ctx: &Ctx, i: usize) -> Option<usize> {
    let d = &ctx.defs[i];
    ctx.fn_ranges[d.doc]
        .find(d.range.start, |j| {
            ctx.defs[ctx.per_doc[d.doc][j]].range.start < d.range.start
        })
        .map(|j| ctx.per_doc[d.doc][j])
}

// SCIP can omit the enclosing function from a local function's symbol.
fn lexical_path(ctx: &Ctx, i: usize) -> String {
    let sym = &ctx.defs[i].sym;
    if let Some(parent) = enclosing_source(ctx, i)
        && let Some(name) = sym.method()
    {
        return format!("{}::{name}", lexical_path(ctx, parent));
    }
    sym.crate_path()
}

pub(super) fn lexical_caller(
    index: &DropIndex,
    target: Target,
    f: &ParsedMirFn,
    compared: &mut usize,
) -> Option<usize> {
    let MirFnHeader::PathFn { segments } = &f.header else {
        return None;
    };
    let path = segments.join("::");
    let package = &index.ctx.ws.packages[target.0].name;
    let defs = index
        .caller_defs
        .get(package.as_str())?
        .names
        .get(segments.last()?.as_str())?;
    unique(defs.iter().copied().filter(|&i| {
        *compared += 1;
        let d = &index.defs[i];
        doc_in_target(index.ctx, d.doc, target.0, target.1)
            && (matches_path(&d.sym.crate_path(), &path)
                || matches_path(&lexical_path(index.ctx, i), &path))
            && fn_arity_compatible(index.ctx, index.defs, i, f.params.len())
    }))
}

fn owner_path(ctx: &Ctx, d: &Def, at: Pos) -> Option<String> {
    Symbol::parse(ctx.symbol_at(d.doc, at)?).map(|symbol| symbol.path())
}

// Rustc can print the defining crate's name after the facade, even when the
// public extern crate declaration has an alias used by all source references.
fn crate_reexports(ctx: &Ctx) -> HashSet<(Target, Target)> {
    let mut routes = HashSet::new();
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

fn self_path(ctx: &Ctx, d: &Def, ty: &TyRaw, spelling: &str) -> Option<String> {
    match ty {
        TyRaw::Path { at, .. } => owner_path(ctx, d, *at),
        TyRaw::Ref(inner) => {
            let (borrow, rest) = receiver_borrow(spelling);
            let path = self_path(ctx, d, inner, rest)?;
            Some(format!("{borrow}{path}"))
        }
        _ => None,
    }
}

fn receiver_borrow(ty: &str) -> (&str, &str) {
    if let Some(rest) = ty.strip_prefix("&mut ") {
        ("&mut ", rest)
    } else if let Some(rest) = ty.strip_prefix('&') {
        ("&", rest)
    } else {
        ("", ty)
    }
}

fn matches_receiver(full: &str, printed: &str) -> bool {
    let (full_borrow, full) = receiver_borrow(full);
    let (printed_borrow, printed) = receiver_borrow(printed);
    full_borrow == printed_borrow && matches_path(full, printed)
}

fn candidates<'a>(
    ctx: &Ctx<'a>,
    index: &DropIndex,
    compiled: &HashMap<usize, HashSet<Target>>,
) -> HashMap<String, Vec<Candidate<'a>>> {
    let mut result = HashMap::<String, Vec<Candidate<'a>>>::new();
    let reexports = crate_reexports(ctx);
    for (&i, targets) in compiled {
        let d = &ctx.defs[i];
        let Some(name) = d.sym.method() else { continue };
        let impl_of = d.sym.impl_of();
        let info = impl_of.and_then(|_| innermost_impl(ctx, d.doc, d.at).map(|(_, info)| info));
        let self_ty = impl_of.and_then(|(ty, _)| {
            info.and_then(|im| self_path(ctx, d, &im.self_ty, ty))
                .or_else(|| receiver_path(ty))
        });
        let trait_symbol = info
            .and_then(|info| info.trait_.as_ref())
            .and_then(|(_, at)| ctx.symbol_at(d.doc, *at))
            .or_else(|| {
                ctx.ix
                    .is_trait_method(&d.symbol)
                    .then(|| &d.symbol[..=d.symbol.rfind('#').unwrap()])
            });
        let trait_def = trait_symbol.and_then(Symbol::parse);
        let workspace_trait = trait_symbol.filter(|_| {
            trait_def
                .as_ref()
                .is_some_and(|sym| index.members.contains(sym.package.as_str()))
        });
        let trait_ty = trait_def
            .map(|sym| sym.path())
            .or_else(|| impl_of.and_then(|(_, tr)| tr.and_then(path_base)));
        let workspace_from_arg = trait_ty.as_deref() == Some("core::convert::From")
            && info.is_some_and(|im| match im.trait_args.as_slice() {
                [TyRaw::Path { at, .. }] => ctx.symbol_at(d.doc, *at).is_some_and(|sym| {
                    index.type_def_count.contains_key(&TypeId {
                        sym: sym.into(),
                        local_scope: None,
                    })
                }),
                _ => false,
            });
        let path = d.sym.crate_path();
        let module_len = path.len() - d.sym.item_path().len();
        let lexical_path = (impl_of.is_none() && d.sym.owner_type().is_none())
            .then(|| lexical_path(ctx, i))
            .filter(|lexical| lexical != &path);
        let arity = ctx.syntax[d.doc]
            .as_ref()
            .and_then(|syn| syn.fn_sig_at(d.at))
            .map(|sig| sig.inputs.len());
        for &owner in targets {
            let crate_name = index.ctx.ws.packages[owner.0].targets[owner.1]
                .name
                .replace('-', "_");
            let self_ty = self_ty.as_ref().map(|ty| {
                let (borrow, path) = receiver_borrow(ty);
                let package = &ctx.ws.packages[owner.0].name;
                let package_prefix = package.replace('-', "_");
                if let Some(rest) = path
                    .strip_prefix("crate::")
                    .or_else(|| path.strip_prefix(&format!("{package_prefix}::")))
                {
                    format!("{borrow}{crate_name}::{rest}")
                } else if !path.contains("::")
                    && index
                        .type_by_path
                        .contains_key(&(owner.0, path.to_string()))
                {
                    format!("{borrow}{crate_name}::{path}")
                } else {
                    ty.clone()
                }
            });
            let defines_self = self_ty
                .as_deref()
                .and_then(|ty| ty.split_once("::"))
                .is_some_and(|(root, _)| root == crate_name);
            let facades = reexports
                .iter()
                .filter(|&&(_, origin)| origin == owner && defines_self && trait_ty.is_some())
                .map(|&(facade, _)| {
                    let name = &ctx.ws.packages[facade.0].targets[facade.1].name;
                    (
                        facade,
                        format!("{}::{crate_name}::", name.replace('-', "_")),
                    )
                })
                .collect();
            result.entry(name.to_string()).or_default().push(Candidate {
                def: i,
                owner,
                arity,
                module_end: crate_name.len() + module_len,
                path: format!("{crate_name}::{path}"),
                lexical_path: lexical_path.as_ref().map(|p| format!("{crate_name}::{p}")),
                self_ty,
                facades,
                trait_ty: trait_ty.clone(),
                workspace_trait,
                workspace_from_arg,
                is_impl: impl_of.is_some(),
            });
        }
    }
    result
}

pub(super) fn qualified(owner: &str) -> Option<(&str, &str)> {
    let inner = owner.strip_prefix('<')?.strip_suffix('>')?;
    let mut depth = 0;
    for (i, c) in inner.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if !inner[..i].ends_with('-') => depth -= 1,
            ' ' if depth == 0 && inner[i..].starts_with(" as ") => {
                return Some((&inner[..i], &inner[i + 4..]));
            }
            _ => {}
        }
    }
    None
}

fn impl_spelling(owner: &str) -> Option<(&str, &str)> {
    let (module, head) = split_last_mir_segment(owner).unwrap_or(("", owner));
    Some((module, head.strip_prefix("<impl ")?.strip_suffix('>')?))
}

type NamedCallees<'a, 'c> = HashMap<(&'a str, Option<usize>), Vec<&'a Candidate<'c>>>;

struct CalleeLookup<'a, 'c> {
    names: NamedCallees<'a, 'c>,
    types: &'a TypePathsByName<'c>,
    trait_refs: &'a [HashSet<&'c str>],
}

pub(super) struct CalleePath<'a> {
    raw: &'a str,
    base: &'a str,
    normalized: std::borrow::Cow<'a, str>,
}

impl<'a> CalleePath<'a> {
    pub(super) fn printed(raw: &'a str) -> Self {
        let base = mir_turbofish(raw).0;
        let normalized = if base.contains("r#") {
            base.replace("r#", "").into()
        } else {
            std::borrow::Cow::Borrowed(base)
        };
        Self {
            raw,
            base,
            normalized,
        }
    }
}

impl<'a> From<&'a MirCall<'_>> for CalleePath<'a> {
    fn from(call: &'a MirCall) -> Self {
        Self {
            raw: call.callee,
            base: call.base,
            normalized: call.normalized.as_deref().unwrap_or(call.base).into(),
        }
    }
}

fn resolve(
    index: &DropIndex,
    lookup: &CalleeLookup<'_, '_>,
    target: Target,
    from: usize,
    path: CalleePath<'_>,
    args: usize,
    formatting: bool,
) -> Option<usize> {
    let callee = path.raw;
    if callee.starts_with("copy ")
        || callee.starts_with("move ")
        || parse_local_id(callee).is_some()
    {
        return None;
    }
    let base = path.base;
    let (owner, name) = split_last_mir_segment(base).unwrap_or(("", base));
    let name = name.strip_prefix("r#").unwrap_or(name);
    let exact = lookup.names.get(&(name, Some(args)));
    let unknown = lookup.names.get(&(name, None));
    if exact.is_none() && unknown.is_none() {
        return None;
    }
    let candidates = exact.into_iter().chain(unknown).flatten().copied();
    let written = qualified(owner);
    let printed_impl = impl_spelling(owner);
    let raw_receiver = written
        .or_else(|| printed_impl.map(|(m, ty)| (ty, m)))
        .map_or(owner, |(recv, _)| recv);
    let receiver = receiver_path(
        raw_receiver
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw_receiver),
    );
    let trait_path = written.and_then(|(_, tr)| path_base(tr));
    let source = &index.defs[from];
    if written.is_some()
        && (raw_receiver.starts_with("dyn ")
            || raw_receiver.starts_with('<')
            || index.ctx.syntax[source.doc].as_ref().is_some_and(|s| {
                s.generics.iter().any(|param| {
                    param.range.contains(source.at)
                        && param.params.iter().any(|(name, _)| name == raw_receiver)
                })
            }))
    {
        return None;
    }

    let base = path.normalized;
    let mut matched = BTreeMap::new();
    let mut reexported = BTreeMap::new();
    let mut defaults = BTreeSet::new();
    for c in candidates {
        let matches_trait = |tr: &str| {
            trait_path.as_deref().is_some_and(|t| {
                matches_trait_path(tr, t)
                    && (t.contains("::")
                        || target.0 == c.owner.0
                        || c.workspace_trait
                            .is_none_or(|symbol| lookup.trait_refs[source.doc].contains(symbol)))
            })
        };
        if formatting
            && (!c.is_impl
                || c.trait_ty.as_deref().is_none_or(|tr| {
                    !(tr.starts_with("core::fmt::") || tr.starts_with("std::fmt::"))
                }))
        {
            continue;
        }
        // The receiver alone cannot distinguish From<u8> from From<Local>.
        // Keep shortened nominal paths and re-exports eligible.
        if c.workspace_from_arg
            && let Some((_, tr)) = written
            && let Some((_, args)) = parse_mir_type_base_and_args(tr)
            && let [arg] = args.as_slice()
            && ((arg.bytes().all(|c| c.is_ascii_alphanumeric()) && path_base(arg).is_none())
                || arg
                    .split_once("::")
                    .is_some_and(|(root, _)| matches!(root, "std" | "core" | "alloc")))
            && !workspace_type(index, lookup.types, target, arg)
        {
            continue;
        }
        let matches = match (&c.self_ty, &c.trait_ty, written) {
            (Some(ty), Some(tr), Some(_)) => receiver.as_deref().is_some_and(|r| {
                if !matches_trait(tr) {
                    return false;
                }
                let direct = matches_receiver(ty, r);
                if !direct
                    && c.facades.iter().any(|(facade, prefix)| {
                        index.impl_visible(target, *facade)
                            && r.strip_prefix(prefix)
                                .is_some_and(|path| matches_path(ty, path))
                    })
                {
                    reexported.insert(c.def, c);
                }
                direct
            }),
            (Some(ty), None, None) => {
                receiver.as_deref().is_some_and(|r| matches_receiver(ty, r))
                    && printed_impl.is_none_or(|(module, _)| {
                        module.is_empty() || matches_path(&c.path[..c.module_end], module)
                    })
            }
            (None, Some(tr), Some(_)) if !c.is_impl => {
                if matches_trait(tr)
                    && receiver
                        .as_ref()
                        .is_some_and(|ty| workspace_type(index, lookup.types, target, ty))
                {
                    defaults.insert(c.def);
                }
                false
            }
            (None, _, None) if !c.is_impl => {
                matches_path(&c.path, &base)
                    || (!owner.is_empty()
                        && c.lexical_path
                            .as_deref()
                            .is_some_and(|p| matches_path(p, &base)))
            }
            _ => false,
        };
        if matches {
            matched.insert(c.def, c);
        }
    }
    // Use the re-export spelling only for the trait-argument tie-break.
    if matched.is_empty() && defaults.is_empty() && (formatting || reexported.len() > 1) {
        matched = reexported;
    }
    if matched.len() <= 1 {
        return matched
            .into_keys()
            .next()
            .or_else(|| unique(defaults.into_iter()));
    }
    if written.is_none() && !owner.is_empty() {
        return unique(matched.values().filter_map(|c| {
            let (_, path) = c.path.split_once("::")?;
            (c.owner == target && path == base).then_some(c.def)
        }));
    }
    let (_, printed) = written?;
    let args = trait_arg_key(printed)?;
    let first = matched.values().next()?;
    let (self_ty, _) = index.defs[first.def].sym.impl_of()?;
    let mut picked = None;
    for c in matched.values() {
        let d = &index.defs[c.def];
        if c.self_ty != first.self_ty
            || c.trait_ty != first.trait_ty
            || d.sym.impl_of().map(|(ty, _)| ty) != Some(self_ty)
        {
            return None;
        }
        let (_, info) = innermost_impl(index.ctx, d.doc, d.at)?;
        if trait_arg_key(info.trait_spelling.as_deref()?)? == args
            && picked.replace(c.def).is_some()
        {
            return None;
        }
    }
    picked
}

fn workspace_type(
    index: &DropIndex,
    paths: &TypePathsByName<'_>,
    target: Target,
    ty: &str,
) -> bool {
    let name = ty.rsplit("::").next().unwrap_or(ty);
    paths
        .get(name)
        .into_iter()
        .flatten()
        .any(|&(pkg, path, entries)| {
            let package = index.ctx.ws.packages[pkg].name.replace('-', "_");
            (matches_path(path, ty) || matches_path(&format!("{package}::{path}"), ty))
                && entries.iter().any(|(ti, _)| {
                    ti.map_or(pkg == target.0, |t| index.impl_visible(target, (pkg, t)))
                })
        })
}

// Unnamed bodies inherit their nearest named owner. A named function printed
// after an impl method or an unnamed segment still gets its own source node.
pub(super) fn body_owner(
    ctx: &Ctx,
    owners: &HashMap<&MirFnHeader, usize>,
    head: &str,
) -> Option<usize> {
    if let Some(header) = parse_fn_header(head) {
        return owners.get(&header).copied();
    }
    let (parent, name) = split_last_mir_segment(head)?;
    let owner = body_owner(ctx, owners, parent)?;
    if name.starts_with('{') {
        return Some(owner);
    }
    let name = name.strip_prefix("r#").unwrap_or(name);
    unique(
        ctx.per_doc[ctx.defs[owner].doc]
            .iter()
            .copied()
            .filter(|&i| {
                let d = &ctx.defs[i];
                d.role == Role::Graph
                    && d.sym.impl_of().is_none()
                    && d.sym.method() == Some(name)
                    && enclosing_source(ctx, i) == Some(owner)
            }),
    )
}

// Rustc emits a closure's body even when the enclosing function only builds
// the closure. Match its receiver span to the existing execution analysis.
fn closure_execution(
    ctx: &Ctx,
    exec: &ExecEvidence,
    from: usize,
    receiver: &str,
) -> ClosureExecution {
    let Some((kind, location)) = receiver
        .split_once('{')
        .and_then(|(_, body)| body.split_once('@'))
    else {
        return ClosureExecution::Confirmed;
    };
    if !matches!(
        kind,
        "closure" | "async closure" | "async closure body" | "async block"
    ) {
        return ClosureExecution::Confirmed;
    }
    let Some(span) = location
        .split_once('}')
        .and_then(|(s, _)| parse_impl_span(s))
    else {
        return ClosureExecution::Confirmed;
    };
    let doc = ctx.defs[from].doc;
    let path = &ctx.ix.documents[doc].path;
    if span.file != *path
        && !span
            .file
            .strip_suffix(path)
            .is_some_and(|prefix| prefix.ends_with('/'))
    {
        return ClosureExecution::Confirmed;
    }
    let at = mir_pos_to_scip(ctx, doc, span.start_line, span.start_col);
    exec.closure_execution(from, at)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Callback<'a> {
    Param(Target, usize, u32),
    Closure(Target, &'a str),
    Capture(Target, &'a str, u32),
    DynArgument(Target, &'a str),
}

fn closure_type(ty: &str) -> Option<&str> {
    let (_, ty) = ty.split_once("{closure@")?;
    Some(ty.split_once('}')?.0)
}

pub(super) fn callback_type(ty: &str) -> bool {
    ty.contains("Fn") || ty.contains("{closure@")
}

fn capture_field(place: &str) -> Option<u32> {
    let place = place.trim_start_matches(['(', '*']).strip_prefix("_1")?;
    let field = place.trim_start_matches(')').strip_prefix('.')?;
    field.split_once(':')?.0.parse().ok()
}

fn operand_place(s: &str) -> &str {
    let s = s.strip_prefix("no_retag ").unwrap_or(s);
    ["copy ", "move ", "&mut ", "&"]
        .into_iter()
        .find_map(|prefix| s.strip_prefix(prefix))
        .unwrap_or(s)
}

fn callback_passthrough(base: &str) -> bool {
    split_last_mir_segment(base).is_some_and(|(owner, method)| match mir_turbofish(owner).0 {
        "std::boxed::Box" | "alloc::boxed::Box" | "Box" => method == "new",
        "std::option::Option" => matches!(method, "take" | "ok_or_else" | "ok_or"),
        _ => {
            method == "branch"
                && owner.starts_with("<std::result::Result<")
                && owner.ends_with(" as std::ops::Try>")
        }
    })
}

fn callback_invoke(callee: &str) -> bool {
    let tr = callee.rsplit_once(" as ").and_then(|(_, tr)| {
        tr.strip_prefix("std::ops::")
            .or_else(|| tr.strip_prefix("core::ops::"))
    });
    matches!(
        tr.and_then(|tr| Some((tr.split_once('<')?.0, tr.rsplit_once(">>::")?.1))),
        Some(("Fn", "call") | ("FnMut", "call_mut") | ("FnOnce", "call_once"))
    )
}

// The origin executes if its enclosing closure and the destination parameter
// execute. The flag records whether the evidence crosses virtual dispatch.
type CallbackRule<'a> = (
    Callback<'a>,
    Option<Callback<'a>>,
    Option<Callback<'a>>,
    bool,
);

fn solve_callbacks<'a>(groups: &[Vec<CallbackRule<'a>>]) -> HashMap<Callback<'a>, bool> {
    let mut invoked = HashMap::<_, bool>::new();
    loop {
        let mut changed = false;
        for &(origin, body, param, mut dynamic) in groups.iter().flatten() {
            if [body, param].into_iter().flatten().all(|key| {
                invoked.get(&key).is_some_and(|&proof| {
                    dynamic |= proof;
                    true
                })
            }) && invoked.get(&origin).is_none_or(|known| dynamic && !known)
            {
                invoked.insert(origin, dynamic);
                changed = true;
            }
        }
        if !changed {
            return invoked;
        }
    }
}

// Trace single-definition temporaries through the ownership operations rustc
// uses to pass a callback. Closure aggregates and capture projections agree on
// field positions. Rustc can print aggregate field names in a different order.
fn callback_origin<'a>(
    target: Target,
    from: usize,
    body: Option<&'a str>,
    f: &'a ParsedMirFn<impl Sized>,
    defs: &HashMap<u32, &'a str>,
    mut operand: &'a str,
) -> Option<Callback<'a>> {
    for _ in 0..=defs.len() {
        if let Some((cast, _)) = operand.split_once(" (PointerCoercion(Unsize,") {
            operand = cast.split_once(" as ")?.0;
        } else if operand.starts_with("std::option::Option::") {
            let (_, callee, args) = split_mir_call(operand)?;
            operand = *args.first().filter(|_| callee.ends_with("::Some"))?;
        }
        if operand.starts_with("{closure@") || operand.starts_with("const ZeroSized: {closure@") {
            return Some(Callback::Closure(target, closure_type(operand)?));
        }
        let operand_place = operand_place(operand);
        if let Some(field) = capture_field(operand_place)
            && let Some(body) = body
        {
            return Some(Callback::Capture(target, body, field));
        }
        let place = operand_place.trim_start_matches(['(', '*']);
        let local = if place.contains(" as Some).0:") || place.contains(" as Continue).0:") {
            place.split_once(' ')?.0
        } else {
            place.trim_end_matches(')')
        };
        let id = parse_local_id(local)?;
        if body.is_none()
            && let Some((_, ty)) = f.params.iter().find(|(param, _)| *param == id)
        {
            let callable = callback_type(ty) || ty.len() == 1;
            return (callable && !defs.contains_key(&id))
                .then_some(Callback::Param(target, from, id));
        }
        operand = defs.get(&id)?;
        if operand.starts_with("const ") && operand.contains("::promoted[") {
            return Some(Callback::Closure(target, closure_type(f.locals.get(&id)?)?));
        }
    }
    None
}

fn callback_rules<'a, H>(
    index: &DropIndex,
    lookup: &CalleeLookup<'_, '_>,
    target: Target,
    from: usize,
    f: &'a ParsedMirFn<H>,
    body: Option<&'a str>,
    out: &mut Vec<CallbackRule<'a>>,
) {
    let typed_callback = f
        .params
        .iter()
        .skip(usize::from(body.is_some()))
        .any(|(_, ty)| callback_type(ty))
        || f.locals.values().any(|ty| callback_type(ty));
    if !typed_callback
        && !f
            .blocks
            .values()
            .filter_map(|b| b.terminator)
            .any(callback_type)
    {
        return;
    }
    let mut defs = HashMap::new();
    let mut calls = Vec::new();
    let mut define = |id, rhs| {
        defs.entry(id).and_modify(|old| *old = "").or_insert(rhs);
    };
    for b in f.blocks.values().filter(|b| !b.is_cleanup) {
        for (id, rhs) in b.stmts.iter().filter_map(|stmt| {
            let (lhs, rhs) = stmt.strip_suffix(';')?.split_once(" = ")?;
            Some((parse_local_id(lhs)?, rhs))
        }) {
            define(id, rhs);
        }
        if let Some((dest, call)) = b.assigned_call() {
            if let Some(id) = dest {
                let rhs = call
                    .args
                    .first()
                    .copied()
                    .filter(|_| callback_passthrough(call.base));
                define(id, rhs.unwrap_or(""));
            }
            calls.push(call);
        }
    }
    let entered = body.map(|key| Callback::Closure(target, key));
    let mut record = |origin, invoked, dynamic| out.push((origin, entered, invoked, dynamic));
    let origin = |operand| callback_origin(target, from, body, f, &defs, operand);
    for (key, fields) in defs
        .values()
        .filter_map(|rhs| rhs.strip_prefix("{closure@")?.split_once("} { "))
    {
        for (field, operand) in split_top_level_commas(fields.trim_end_matches(" }"))
            .into_iter()
            .enumerate()
        {
            if let Some((_, value)) = operand.split_once(": ")
                && let Some(origin) = origin(value)
            {
                record(
                    origin,
                    Some(Callback::Capture(target, key, field as u32)),
                    false,
                );
            }
        }
    }
    for call in calls {
        let arity = call.args.len();
        let mut args = call
            .args
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(i, arg)| Some((i, origin(arg)?)))
            .peekable();
        let Some(&(first, src)) = args.peek() else {
            continue;
        };
        if callback_invoke(call.callee) {
            if first == 0 {
                record(src, None, false);
            }
            continue;
        }
        let base = call.base;
        let (owner, method) = split_last_mir_segment(base).unwrap_or(("", base));
        let dynamic = qualified(owner).and_then(|(ty, tr)| {
            ty.strip_prefix("dyn ")?;
            path_base(tr)
        });
        let candidates = lookup.names.get(&(method, Some(arity)));
        let resolved = (dynamic.is_none() && candidates.is_some())
            .then(|| resolve(index, lookup, target, from, call.into(), arity, false))
            .flatten();
        let targets: Vec<_> = candidates
            .into_iter()
            .flatten()
            .filter(|c| {
                if let Some(tr) = &dynamic {
                    c.is_impl
                        && c.workspace_trait.is_some()
                        && c.trait_ty
                            .as_deref()
                            .is_some_and(|path| matches_trait_path(path, tr))
                } else {
                    resolved == Some(c.def)
                }
            })
            .collect();
        if targets
            .windows(2)
            .any(|pair| pair[0].workspace_trait != pair[1].workspace_trait)
        {
            continue;
        }
        for (i, origin) in args {
            if dynamic.is_some()
                && let Callback::Closure(target, key) = origin
            {
                record(Callback::DynArgument(target, key), None, false);
            }
            for c in &targets {
                record(
                    origin,
                    Some(Callback::Param(c.owner, c.def, i as u32 + 1)),
                    dynamic.is_some(),
                );
            }
        }
    }
}

fn format_argument<'a>(
    callee: &str,
    base: &str,
    args: Option<&[&'a str]>,
) -> Option<(&'a str, &'static str)> {
    if !callee.starts_with("core::fmt::rt::Argument::")
        && !callee.starts_with("std::fmt::rt::Argument::")
        && !callee.starts_with("tracing::field::")
        && !callee.starts_with("tracing_core::field::")
    {
        return None;
    }
    let &[ty] = args? else { return None };
    let (owner, method) = split_last_mir_segment(base)?;
    let trait_ = match (mir_turbofish(owner).0, method) {
        ("tracing::field" | "tracing_core::field", "display") => "Display",
        ("tracing::field" | "tracing_core::field", "debug") => "Debug",
        ("core::fmt::rt::Argument" | "std::fmt::rt::Argument", method) => match method {
            "new_display" => "Display",
            "new_debug" => "Debug",
            "new_lower_hex" => "LowerHex",
            "new_upper_hex" => "UpperHex",
            "new_octal" => "Octal",
            "new_binary" => "Binary",
            "new_pointer" => "Pointer",
            "new_lower_exp" => "LowerExp",
            "new_upper_exp" => "UpperExp",
            _ => return None,
        },
        _ => return None,
    };
    Some((ty, trait_))
}

fn to_string_receiver<'a>(ctx: &Ctx, from: usize, callee: &'a str) -> Option<&'a str> {
    let owner = callee.strip_suffix("::to_string")?;
    let (ty, trait_) = qualified(owner)?;
    match trait_ {
        "std::string::ToString" | "alloc::string::ToString" => Some(ty),
        "ToString" => {
            let d = &ctx.defs[from];
            ctx.ix.documents[d.doc]
                .refs
                .iter()
                .any(|r| {
                    d.range.contains(r.at)
                        && r.symbol.split(' ').nth(2) == Some("alloc")
                        && (r.symbol.ends_with("ToString#to_string().")
                            || r.symbol.ends_with("[ToString]to_string()."))
                })
                .then_some(ty)
        }
        _ => None,
    }
}

fn resolve_format<'a>(
    index: &DropIndex,
    lookup: &CalleeLookup<'_, '_>,
    target: Target,
    from: usize,
    mut ty: &'a str,
    trait_: &str,
    ambiguous: &mut HashMap<&'a str, bool>,
) -> Option<usize> {
    loop {
        if *ambiguous
            .entry(ty)
            .or_insert_with(|| index.mir_type_ambiguous(target, ty))
        {
            return None;
        }
        let callee = format!("<{ty} as core::fmt::{trait_}>::fmt");
        if let Some(to) = resolve(
            index,
            lookup,
            target,
            from,
            CalleePath::printed(&callee),
            2,
            true,
        ) {
            return Some(to);
        }
        let (borrow, inner) = receiver_borrow(ty);
        if borrow.is_empty() || trait_ == "Pointer" {
            return None;
        }
        ty = inner;
    }
}

pub(super) enum NestedBody {
    Source(usize, bool),
    Generated(ImplSpan, String),
}

fn closure_key<'a>(f: &'a ParsedMirFn<NestedBody>) -> Option<&'a str> {
    f.params.first().and_then(|(_, ty)| closure_type(ty))
}

pub(super) fn direct_calls<'mir>(
    index: &DropIndex,
    units: &[ParsedUnit<'mir>],
    raw: &'mir [MirUnit],
    type_paths: &TypePathsByName<'_>,
    exec: &ExecEvidence,
) -> (Vec<(usize, Site)>, generated::Evidence) {
    let weight = |i: usize| raw[i].text.len();
    let bodies = atlas_common::par::map(units.len(), weight, |i| {
        let (target, _, funcs) = &units[i];
        let target = (*target)?;
        let raw = &raw[i];
        let mapped: Vec<_> = funcs
            .iter()
            .filter_map(|f| f.lexical_caller.map(|def| (def, f)))
            .collect();
        let owners = mapped.iter().map(|&(def, f)| (&f.header, def)).collect();
        let nested = parse_mir_functions_as(&raw.text, false, |head| {
            if parse_fn_header(head).is_some() {
                return None;
            }
            if let Some((span, method)) = generated::serde_helper(head) {
                return Some(NestedBody::Generated(parse_impl_span(span)?, method.into()));
            }
            let (_, name) = split_last_mir_segment(head)?;
            let owner = body_owner(index.ctx, &owners, head)?;
            Some(NestedBody::Source(owner, !name.starts_with('{')))
        });
        Some((target, mapped, nested))
    });
    let mut compiled = HashMap::<usize, HashSet<Target>>::new();
    let mut generated = generated::Bodies::default();
    let mut generic_sources = HashMap::<_, Vec<_>>::new();
    for (i, body) in bodies.iter().enumerate() {
        let Some((target, mapped, nested)) = body else {
            continue;
        };
        generated.add(index, *target, &units[i].2, nested);
        for &(def, body) in mapped {
            if let Some(sig) = index.ctx.syntax[index.defs[def].doc]
                .as_ref()
                .and_then(|syntax| syntax.fn_sig_at(index.defs[def].at))
                && !sig.generics.is_empty()
            {
                generic_sources
                    .entry(def)
                    .or_default()
                    .push((*target, sig, body));
            }
        }
        for i in mapped
            .iter()
            .map(|&(i, _)| i)
            .filter(|&i| index.defs[i].role == Role::Graph)
            .chain(nested.iter().filter_map(|f| match f.header {
                NestedBody::Source(from, true) => Some(from),
                _ => None,
            }))
        {
            compiled.entry(i).or_default().insert(*target);
        }
    }

    let by_name = candidates(index.ctx, index, &compiled);
    let workspace_traits: HashSet<_> = by_name
        .values()
        .flatten()
        .filter_map(|c| c.workspace_trait)
        .collect();
    let trait_refs: Vec<_> = index
        .ctx
        .ix
        .documents
        .iter()
        .map(|doc| {
            doc.refs
                .iter()
                .map(|r| r.symbol.as_ref())
                .filter(|r| workspace_traits.contains(r))
                .collect()
        })
        .collect();
    let lookups = atlas_common::par::map(bodies.len(), weight, |i| {
        let (target, _, _) = bodies[i].as_ref()?;
        let mut names = NamedCallees::new();
        for (name, candidates) in &by_name {
            for c in candidates
                .iter()
                .filter(|c| index.impl_visible(*target, c.owner))
            {
                names.entry((name.as_str(), c.arity)).or_default().push(c);
            }
        }
        Some(CalleeLookup {
            names,
            types: type_paths,
            trait_refs: &trait_refs,
        })
    });
    let rules = atlas_common::par::map(bodies.len(), weight, |i| {
        let mut rules = Vec::new();
        if let (Some((target, mapped, nested)), Some(lookup)) = (&bodies[i], &lookups[i])
            && index.ctx.ws.packages[target.0].targets[target.1]
                .kind
                .iter()
                .any(|kind| kind == "bin" || LIB_KINDS.contains(&kind.as_str()))
        {
            for &(from, f) in mapped {
                if index.defs[from].role == Role::Graph {
                    callback_rules(index, lookup, *target, from, f, None, &mut rules);
                }
            }
            for f in nested {
                if let NestedBody::Source(from, named) = f.header
                    && index.defs[from].role == Role::Graph
                    && (named || closure_key(f).is_some())
                {
                    callback_rules(index, lookup, *target, from, f, closure_key(f), &mut rules);
                }
            }
        }
        rules
    });
    let invoked = solve_callbacks(&rules);
    let per_unit = atlas_common::par::map(bodies.len(), weight, |i| {
        let mut sites = Vec::new();
        let mut evidence = generated::Evidence::default();
        let (Some((target, mapped, nested)), Some(lookup)) = (&bodies[i], &lookups[i]) else {
            return (sites, evidence);
        };
        let callers = mapped
            .iter()
            .map(|&(from, f)| (from, &f.blocks, ClosureExecution::Confirmed, false))
            .chain(nested.iter().filter_map(|f| {
                let NestedBody::Source(from, named) = f.header else {
                    return None;
                };
                let execution = match (named, f.params.first()) {
                    (false, Some((_, receiver))) => {
                        closure_execution(index.ctx, exec, from, receiver)
                    }
                    _ => ClosureExecution::Confirmed,
                };
                let key = closure_key(f);
                let proof = key.and_then(|key| invoked.get(&Callback::Closure(*target, key)));
                if proof.is_none()
                    && key.is_some_and(|key| {
                        invoked.contains_key(&Callback::DynArgument(*target, key))
                    })
                {
                    return None;
                }
                let dynamic = proof == Some(&true);
                Some((from, &f.blocks, execution, dynamic))
            }));
        if let Some(&(source, _)) = mapped.first() {
            generated.mark_callbacks(
                *target,
                |callee, arity| resolve(index, lookup, *target, source, callee, arity, false),
                &mut evidence,
            );
        }
        let mut ambiguous = HashMap::new();
        for (from, blocks, execution, dynamic) in callers {
            let inferred = match execution {
                _ if dynamic => true,
                ClosureExecution::Discarded => continue,
                ClosureExecution::Dormant | ClosureExecution::Inferred => true,
                ClosureExecution::Confirmed => false,
            };
            for (block, (_, call)) in blocks
                .values()
                .filter_map(|b| Some((b, b.assigned_call()?)))
            {
                let callee = call.callee;
                let arity = call.args.len();
                let formatting = format_argument(callee, call.base, call.generics.as_deref())
                    .map(|(ty, tr)| (ty, tr, "fmt"))
                    .or_else(|| {
                        to_string_receiver(index.ctx, from, callee)
                            .map(|ty| (ty, "Display", "to_string"))
                    });
                let (to, via, inferred) = if let Some((ty, trait_, bridge)) = formatting {
                    let Some(to) =
                        resolve_format(index, lookup, *target, from, ty, trait_, &mut ambiguous)
                    else {
                        continue;
                    };
                    let ty = index.defs[to].sym.impl_of().map_or(ty, |(ty, _)| ty);
                    (to, format!("{bridge}({trait_}) {ty}"), true)
                } else {
                    let Some(to) = resolve(index, lookup, *target, from, call.into(), arity, false)
                    else {
                        if let Some(trace) =
                            generated.trace(index, *target, call, |owner, callee, arity| {
                                resolve(index, lookup, owner, from, callee, arity, false)
                            })
                        {
                            if let Some(method) = trace.derive {
                                evidence.record_derive(
                                    index.ctx,
                                    from,
                                    block,
                                    method,
                                    !trace.reached.is_empty(),
                                );
                            }
                            let cond = call_condition(index.ctx, from, block);
                            sites.extend(trace.reached.into_iter().filter(|&to| to != from).map(
                                |to| {
                                    (
                                        from,
                                        block.id,
                                        Site {
                                            to,
                                            kind: EdgeKind::Call,
                                            cond: cond.clone(),
                                            via: Some(trace.via.clone()),
                                            inferred: true,
                                            site: None,
                                        },
                                    )
                                },
                            ));
                        }
                        continue;
                    };
                    if generic_sources.contains_key(&to)
                        && let Some(args) = &call.generics
                    {
                        for &(owner, sig, body) in &generic_sources[&to] {
                            if index.impl_visible(*target, owner) {
                                append_generic_bounds(
                                    index, lookup, *target, from, to, sig, body, args, block.id,
                                    &mut sites,
                                );
                            }
                        }
                    }
                    let lowered = split_last_mir_segment(callee).is_some_and(|(owner, method)| {
                        qualified(owner).is_some_and(|(_, tr)| {
                            matches!(tr.split("::").next(), Some("std" | "core"))
                                && matches!(
                                    (tr.rsplit("::").next().unwrap_or(tr), method),
                                    ("Iterator", "next")
                                        | ("IntoIterator", "into_iter")
                                        | ("Deref", "deref")
                                        | ("DerefMut", "deref_mut")
                                )
                        })
                    });
                    let via = if dynamic {
                        "MIR dyn closure"
                    } else {
                        "MIR call"
                    };
                    (to, via.into(), inferred || lowered)
                };
                sites.push((
                    from,
                    block.id,
                    Site {
                        to,
                        kind: EdgeKind::Call,
                        cond: call_condition(index.ctx, from, block),
                        via: Some(via),
                        inferred,
                        site: None,
                    },
                ));
            }
        }
        sites.sort_by_key(|(from, id, site)| (*from, site.to, *id));
        (sites, evidence)
    });
    let mut sites = Vec::new();
    let mut evidence = generated::Evidence::default();
    for (unit_sites, unit_evidence) in per_unit {
        sites.extend(unit_sites.into_iter().map(|(from, _, site)| (from, site)));
        evidence.extend(unit_evidence);
    }
    sites.sort_by_key(|(from, site)| (*from, site.to));
    (sites, evidence)
}

#[allow(clippy::too_many_arguments)]
fn append_generic_bounds(
    index: &DropIndex,
    lookup: &CalleeLookup<'_, '_>,
    target: Target,
    from: usize,
    generic: usize,
    sig: &crate::syntax::FnSig,
    body: &ParsedMirFn,
    args: &[&str],
    block: u32,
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

#[cfg(test)]
mod tests {
    fn format_argument(callee: &str) -> Option<(&str, &'static str)> {
        let (base, args) = super::strip_mir_turbofish(callee);
        super::format_argument(callee, base, args.as_deref())
    }

    #[test]
    fn formatting_constructors_identify_the_compiler_selected_trait() {
        for (method, expected) in [
            ("new_display", "Display"),
            ("new_debug", "Debug"),
            ("new_lower_hex", "LowerHex"),
            ("new_upper_hex", "UpperHex"),
            ("new_octal", "Octal"),
            ("new_binary", "Binary"),
            ("new_pointer", "Pointer"),
            ("new_lower_exp", "LowerExp"),
            ("new_upper_exp", "UpperExp"),
        ] {
            for krate in ["core", "std"] {
                let callee = format!("{krate}::fmt::rt::Argument::<'_>::{method}::<&app::Value>");
                assert_eq!(format_argument(&callee), Some(("&app::Value", expected)));
            }
        }
        assert_eq!(
            format_argument("tracing_core::field::debug::<app::Value>"),
            Some(("app::Value", "Debug"))
        );
        assert_eq!(
            format_argument("other::fmt::rt::Argument::new_display::<app::Value>"),
            None
        );
    }
}
