//! Direct call pairs from stable textual MIR.
use super::*;
use crate::callable::{ClosureExecution, ExecEvidence};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

// The value is true if every occurrence of the pair is inferred.
pub(crate) type DirectCalls = BTreeMap<(usize, usize), bool>;
type Target = (usize, usize);

struct Candidate<'a> {
    def: usize,
    owner: Target,
    path: String,
    lexical_path: Option<String>,
    self_ty: Option<String>,
    facades: Vec<(Target, String)>,
    module_end: usize,
    trait_ty: Option<String>,
    workspace_trait: Option<&'a str>,
    is_impl: bool,
}

fn path_base(raw: &str) -> Option<String> {
    let (path, _) = parse_mir_type_base_and_args(strip_mir_turbofish(raw).0)?;
    Some(path.segments.join("::"))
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
fn matches_path(full: &str, printed: &str) -> bool {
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
    let siblings = &ctx.per_doc[d.doc];
    let before = siblings.partition_point(|&other| ctx.defs[other].range.start < d.range.start);
    siblings[..before]
        .iter()
        .copied()
        .rev()
        .find(|&other| ctx.defs[other].range.contains(d.range.start))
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

pub(super) fn caller(index: &DropIndex, target: Target, f: &ParsedMirFn) -> Option<usize> {
    if let Some(def) = index.resolve_caller(target.0, target.1, f, &mut AnalysisStats::default()) {
        return Some(def);
    }
    let MirFnHeader::PathFn { segments } = &f.header else {
        return None;
    };
    let path = segments.join("::");
    let package = &index.ctx.ws.packages[target.0].name;
    unique(index.defs.iter().enumerate().filter_map(|(i, d)| {
        (d.role == Role::Graph
            && &d.sym.package == package
            && d.sym.impl_of().is_none()
            && d.sym.method() == segments.last().map(String::as_str)
            && doc_in_target(index.ctx, d.doc, target.0, target.1)
            && (matches_path(&d.sym.crate_path(), &path)
                || matches_path(&lexical_path(index.ctx, i), &path))
            && fn_arity_compatible(index.ctx, index.defs, i, f.params.len()))
        .then_some(i)
    }))
}

fn owner_path(ctx: &Ctx, d: &Def, at: Pos) -> Option<String> {
    Symbol::parse(ctx.symbol_at(d.doc, at)?).map(|symbol| symbol.path())
}

fn candidates<'a>(
    ctx: &Ctx<'a>,
    index: &DropIndex,
    compiled: &HashMap<usize, HashSet<Target>>,
) -> HashMap<String, Vec<Candidate<'a>>> {
    let mut result = HashMap::<String, Vec<Candidate<'a>>>::new();
    let reexports = super::sugar::crate_reexports(ctx);
    for (&i, targets) in compiled {
        let d = &ctx.defs[i];
        let Some(name) = d.sym.method() else { continue };
        let impl_of = d.sym.impl_of();
        let info = impl_of.and_then(|_| innermost_impl(ctx, d.doc, d.at).map(|(_, info)| info));
        let self_ty = info
            .and_then(|info| match &info.self_ty {
                TyRaw::Path { at, .. } => owner_path(ctx, d, *at),
                _ => None,
            })
            .or_else(|| impl_of.and_then(|(ty, _)| path_base(ty)));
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
        let path = d.sym.crate_path();
        let module_len = path.len() - d.sym.item_path().len();
        let lexical_path = (impl_of.is_none() && d.sym.owner_type().is_none())
            .then(|| lexical_path(ctx, i))
            .filter(|lexical| lexical != &path);
        for &owner in targets {
            let crate_name = index.ctx.ws.packages[owner.0].targets[owner.1]
                .name
                .replace('-', "_");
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
                module_end: crate_name.len() + module_len,
                path: format!("{crate_name}::{path}"),
                lexical_path: lexical_path.as_ref().map(|p| format!("{crate_name}::{p}")),
                self_ty: self_ty.clone(),
                facades,
                trait_ty: trait_ty.clone(),
                workspace_trait,
                is_impl: impl_of.is_some(),
            });
        }
    }
    result
}

fn qualified(owner: &str) -> Option<(&str, &str)> {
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

fn resolve(
    index: &DropIndex,
    entries: &HashMap<String, Vec<Candidate<'_>>>,
    target: Target,
    from: usize,
    callee: &str,
    args: usize,
) -> Option<usize> {
    if callee.starts_with("copy ")
        || callee.starts_with("move ")
        || parse_local_id(callee).is_some()
    {
        return None;
    }
    let base = strip_mir_turbofish(callee).0;
    let (owner, name) = split_last_mir_segment(base).unwrap_or(("", base));
    let name = name.strip_prefix("r#").unwrap_or(name);
    let written = qualified(owner);
    let printed_impl = impl_spelling(owner);
    let raw_receiver = written
        .or_else(|| printed_impl.map(|(m, ty)| (ty, m)))
        .map_or(owner, |(recv, _)| recv);
    let receiver = path_base(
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

    let base = base.replace("r#", "");
    let mut matched = BTreeMap::new();
    let mut reexported = BTreeMap::new();
    let mut defaults = BTreeSet::new();
    for c in entries.get(name).into_iter().flatten() {
        if !index.impl_visible(target, c.owner)
            || !fn_arity_compatible(index.ctx, index.defs, c.def, args)
        {
            continue;
        }
        let matches_trait = |tr: &str| {
            trait_path.as_deref().is_some_and(|t| {
                matches_trait_path(tr, t)
                    && (t.contains("::")
                        || target.0 == c.owner.0
                        || c.workspace_trait.is_none_or(|symbol| {
                            index.ctx.ix.documents[source.doc]
                                .refs
                                .iter()
                                .any(|r| r.symbol.as_ref() == symbol)
                        }))
            })
        };
        let matches = match (&c.self_ty, &c.trait_ty, written) {
            (Some(ty), Some(tr), Some(_)) => receiver.as_deref().is_some_and(|r| {
                if !matches_trait(tr) {
                    return false;
                }
                let direct = matches_path(ty, r);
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
                receiver.as_deref().is_some_and(|r| matches_path(ty, r))
                    && printed_impl.is_none_or(|(module, _)| {
                        module.is_empty() || matches_path(&c.path[..c.module_end], module)
                    })
            }
            (None, Some(tr), Some(_)) if !c.is_impl => {
                if matches_trait(tr)
                    && receiver
                        .as_ref()
                        .is_some_and(|ty| workspace_type(index, target, ty))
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
    if matched.is_empty() && defaults.is_empty() && reexported.len() > 1 {
        matched = reexported;
    }
    if matched.len() <= 1 {
        return matched
            .into_keys()
            .next()
            .or_else(|| unique(defaults.into_iter()));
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

fn workspace_type(index: &DropIndex, target: Target, ty: &str) -> bool {
    index.type_by_path.iter().any(|((pkg, path), entries)| {
        let package = index.ctx.ws.packages[*pkg].name.replace('-', "_");
        (matches_path(path, ty) || matches_path(&format!("{package}::{path}"), ty))
            && entries.iter().any(|(ti, _)| {
                ti.map_or(*pkg == target.0, |t| index.impl_visible(target, (*pkg, t)))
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
    let at = mir_pos_to_scip(ctx.texts[doc].as_deref(), span.start_line, span.start_col);
    exec.closure_execution(from, at)
}

fn call_operand(term: &str) -> Option<(&str, usize)> {
    let (expression, _) = term.rsplit_once(" -> [")?;
    let (_, expression) = expression.split_once(" = ")?;
    let (_, callee, args) = split_mir_call(expression)?;
    Some((callee, args.len()))
}

pub(super) fn direct_calls(
    index: &DropIndex,
    units: &[ParsedUnit],
    raw: &[MirUnit],
    exec: &ExecEvidence,
) -> DirectCalls {
    let mut compiled = HashMap::<usize, HashSet<Target>>::new();
    let mut bodies = Vec::new();
    for ((target, _, funcs), raw) in units.iter().zip(raw) {
        let Some(target) = *target else { continue };
        let mapped: Vec<_> = funcs
            .iter()
            .filter_map(|f| caller(index, target, f).map(|def| (def, f)))
            .collect();
        let owners = mapped.iter().map(|&(def, f)| (&f.header, def)).collect();
        let nested = parse_mir_functions_as(&raw.text, |head| {
            if parse_fn_header(head).is_some() {
                return None;
            }
            let (_, name) = split_last_mir_segment(head)?;
            let owner = body_owner(index.ctx, &owners, head)?;
            Some((owner, !name.starts_with('{')))
        });
        for i in mapped.iter().map(|&(i, _)| i).chain(
            nested
                .iter()
                .filter_map(|f| f.header.1.then_some(f.header.0)),
        ) {
            compiled.entry(i).or_default().insert(target);
        }
        bodies.push((target, mapped, nested));
    }

    let by_name = candidates(index.ctx, index, &compiled);
    let mut pairs = DirectCalls::new();
    for (target, mapped, nested) in bodies {
        let callers = mapped
            .into_iter()
            .map(|(from, f)| (from, &f.blocks, ClosureExecution::Confirmed))
            .chain(nested.iter().map(|f| {
                let (from, named) = f.header;
                let execution = match (named, f.params.first()) {
                    (false, Some((_, receiver))) => {
                        closure_execution(index.ctx, exec, from, receiver)
                    }
                    _ => ClosureExecution::Confirmed,
                };
                (from, &f.blocks, execution)
            }));
        for (from, blocks, execution) in callers {
            let inferred = match execution {
                ClosureExecution::Discarded => continue,
                ClosureExecution::Dormant | ClosureExecution::Inferred => true,
                ClosureExecution::Confirmed => false,
            };
            for (callee, arity) in blocks
                .values()
                .filter_map(|block| call_operand(block.terminator.as_deref()?))
            {
                if let Some(to) = resolve(index, &by_name, target, from, callee, arity) {
                    pairs
                        .entry((from, to))
                        .and_modify(|prior| *prior &= inferred)
                        .or_insert(inferred);
                }
            }
        }
    }
    pairs
}
