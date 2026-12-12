//! Direct calls and standard formatting forwarding calls from textual MIR.
use super::*;

use crate::callable::{ClosureExecution, ExecEvidence};
use crate::workspace::DepKind;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

type Target = (usize, usize);

mod bounds;
mod callbacks;
mod candidates;
mod direct;
mod resolve;
use bounds::append_generic_bounds;
use callbacks::{CallbackRule, callback_rules, closure_execution, solve_callbacks};
use candidates::candidates;
pub(super) use direct::direct_calls;
use resolve::resolve;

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
        ("core::fmt::rt::Argument" | "std::fmt::rt::Argument", method) => formatting_trait(method)?,
        _ => return None,
    };
    Some((ty, trait_))
}

fn formatting_trait(method: &str) -> Option<&'static str> {
    Some(match method {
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
    })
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
