//! Inferred calls from standard formatting macros (`format!`, `format_args!`, `write!`,
//! `writeln!`, `print!`, `println!`, `eprint!`, `eprintln!`) and `log` level macros to manual workspace
//! `core::fmt::Debug::fmt` and `core::fmt::Display::fmt` implementations.
//!
//! `rust-analyzer scip` emits a reference to the formatting macro itself (`alloc ... macros/format!`)
//! and omits references to the implicit `Debug::fmt` / `Display::fmt` calls (and for inline
//! captures like `"{cmd:?}"`, omits even the local occurrence). Here we parse the static format
//! string and match each placeholder's argument expression or in-scope inline capture to its
//! concrete workspace type symbol before linking to that exact type's manual trait implementation.
//!
//! Conservative rules:
//! - Macro symbols must identify a standard-library formatter (`core`/`alloc`/`std`) or `log` level.
//! - Format trait matching is strict: `{:?}` / `{:#?}` / `{:x?}` / `{:X?}` link only to manual
//!   `core::fmt::Debug::fmt`; `{}` (Display) links only to manual `core::fmt::Display::fmt`;
//!   other formatters (`{:x}`, `{:p}`, …) produce no edge.
//! - Generic type parameters, unresolvable expressions, and ambiguous same-named workspace types
//!   produce no edge.
use crate::index::{Kind, LocalKind, Pos, Range};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{FmtExpr, FormatMacro, Shape, Syntax, TyRaw, is_log_format_macro_name};
use crate::{Ctx, Def, EdgeKind, Role, Site, TypeKey, desc_prefix_key, trait_name};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FmtTrait {
    Debug,
    Display,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlaceholderArg {
    Positional(usize),
    Named(String),
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_') && chars.all(is_ident_char)
}

/// Parses the format specifier after `:` according to Rust's `std::fmt` grammar:
/// `[[fill]align][sign]['#']['0'][width]['.' precision]type`.
/// Returns `(fmt_trait, uses_star_precision)`.
fn parse_format_spec(spec: &str) -> (Option<FmtTrait>, bool) {
    let mut rest = spec;

    // Optional `[fill]align` where align is `<`, `^`, or `>`.
    let mut chars = rest.char_indices();
    let first = chars.next();
    let second = chars.next();
    if let Some((idx, ch)) = second
        && matches!(ch, '<' | '^' | '>')
    {
        rest = &rest[idx + ch.len_utf8()..];
    } else if let Some((idx, ch)) = first
        && matches!(ch, '<' | '^' | '>')
    {
        rest = &rest[idx + ch.len_utf8()..];
    }

    // Optional sign `+` or `-`.
    if let Some(r) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) {
        rest = r;
    }

    // Optional `#` alternate flag.
    if let Some(r) = rest.strip_prefix('#') {
        rest = r;
    }

    // Optional `0` zero-padding flag.
    if let Some(r) = rest.strip_prefix('0') {
        rest = r;
    }

    // Optional width: `count` (`digits`, `digits$`, or `ident$`).
    rest = strip_count(rest);

    // Optional `.precision`: `.*` or `.count`.
    let mut star_precision = false;
    if let Some(after_dot) = rest.strip_prefix('.') {
        if let Some(r) = after_dot.strip_prefix('*') {
            star_precision = true;
            rest = r;
        } else {
            rest = strip_count(after_dot);
        }
    }

    let tr = match rest {
        "" => Some(FmtTrait::Display),
        "?" | "x?" | "X?" => Some(FmtTrait::Debug),
        _ => None,
    };
    (tr, star_precision)
}

fn strip_count(s: &str) -> &str {
    // Check `ident$` first (only consumes if followed by `$`).
    if let Some(first) = s.chars().next()
        && (first.is_ascii_alphabetic() || first == '_')
    {
        let end = s.find(|c: char| !is_ident_char(c)).unwrap_or(s.len());
        if let Some(after) = s[end..].strip_prefix('$') {
            return after;
        }
        return s;
    }
    // Check `digits` or `digits$`.
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if end > 0 {
        let rest = &s[end..];
        return rest.strip_prefix('$').unwrap_or(rest);
    }
    s
}

/// Parses placeholders in a Rust format string literal, ignoring escaped `{{` and `}}`.
fn parse_format_placeholders(fmt: &str) -> Vec<(PlaceholderArg, FmtTrait)> {
    let bytes = fmt.as_bytes();
    let mut i = 0usize;
    let mut next_pos = 0usize;
    let mut out = Vec::new();

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                if bytes.get(i + 1) == Some(&b'{') {
                    i += 2;
                    continue;
                }
                let start = i + 1;
                let Some(rel_end) = fmt[start..].find('}') else {
                    break;
                };
                let end = start + rel_end;
                let inner = &fmt[start..end];
                i = end + 1;

                let (arg_part, spec_part) = match inner.split_once(':') {
                    Some((a, s)) => (a, Some(s)),
                    None => (inner, None),
                };
                let (fmt_trait, star_prec) = match spec_part {
                    Some(s) => parse_format_spec(s),
                    None => (Some(FmtTrait::Display), false),
                };
                if star_prec {
                    next_pos += 1;
                }
                let arg = if arg_part.is_empty() {
                    let idx = next_pos;
                    next_pos += 1;
                    Some(PlaceholderArg::Positional(idx))
                } else if arg_part.bytes().all(|b| b.is_ascii_digit()) {
                    arg_part
                        .parse::<usize>()
                        .ok()
                        .map(PlaceholderArg::Positional)
                } else if is_valid_ident(arg_part) {
                    Some(PlaceholderArg::Named(arg_part.to_string()))
                } else {
                    None
                };
                if let (Some(arg), Some(tr)) = (arg, fmt_trait) {
                    out.push((arg, tr));
                }
            }
            b'}' => {
                if bytes.get(i + 1) == Some(&b'}') {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn is_std_pkg(pkg: &str) -> bool {
    matches!(pkg, "core" | "alloc" | "std")
}

fn is_std_format_macro(raw: &str, expected_name: &str, members: &HashSet<&str>) -> bool {
    let Some(sym) = Symbol::parse(raw) else {
        return false;
    };
    if members.contains(sym.package.as_str()) || !is_std_pkg(sym.package.as_str()) {
        return false;
    }
    matches!(sym.descriptors.last(), Some(Desc::Macro(m)) if m == expected_name)
}

fn is_std_box_sym(raw: &str, members: &HashSet<&str>) -> bool {
    let Some(sym) = Symbol::parse(raw) else {
        return false;
    };
    if members.contains(sym.package.as_str()) || !is_std_pkg(sym.package.as_str()) {
        return false;
    }
    matches!(sym.descriptors.last(), Some(Desc::Type(t)) if t == "Box")
        && sym
            .descriptors
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|d| matches!(d, Desc::Namespace(ns) if ns == "boxed"))
}

fn is_std_indexable_seq_sym(raw: &str, members: &HashSet<&str>) -> bool {
    let Some(sym) = Symbol::parse(raw) else {
        return false;
    };
    if members.contains(sym.package.as_str()) || !is_std_pkg(sym.package.as_str()) {
        return false;
    }
    match (sym.descriptors.iter().rev().nth(1), sym.descriptors.last()) {
        (Some(Desc::Namespace(ns)), Some(Desc::Type(t))) => {
            (ns == "vec" && t == "Vec") || (ns == "vec_deque" && t == "VecDeque")
        }
        _ => false,
    }
}

fn is_type_param_in_scope(syn: &Syntax, at: Pos, name: &str) -> bool {
    syn.generics
        .iter()
        .any(|g| g.range.contains(at) && g.params.iter().any(|(p, _)| p == name))
}

fn ident_at(text: &str, pos: Pos) -> Option<&str> {
    let line = text.lines().nth(pos.line as usize)?;
    let rest = line.get(pos.col as usize..)?;
    let rest = rest.strip_prefix("r#").unwrap_or(rest);
    let end = rest.find(|c: char| !is_ident_char(c)).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn sig_local_name(sig: &str) -> Option<&str> {
    let s = sig.strip_prefix("let ").unwrap_or(sig);
    let s = s.strip_prefix("mut ").unwrap_or(s);
    let head = s.split(':').next()?.trim();
    let head = head.strip_prefix("r#").unwrap_or(head);
    is_valid_ident(head).then_some(head)
}

fn sig_type_text(sig: &str) -> Option<&str> {
    let s = sig.strip_prefix("let ").unwrap_or(sig);
    let s = s.strip_prefix("mut ").unwrap_or(s);
    let (_, ty) = s.split_once(": ")?;
    Some(ty.trim())
}

fn parent_type_of_variant<'a>(
    sym_raw: &str,
    by_type_key: &HashMap<TypeKey, Vec<&'a str>>,
) -> Option<&'a str> {
    let parsed = Symbol::parse(sym_raw)?;
    let (Desc::Type(_variant), rest) = parsed.descriptors.split_last()? else {
        return None;
    };
    let (Desc::Type(ty_name), prefix) = rest.split_last()? else {
        return None;
    };
    let key = (parsed.package, desc_prefix_key(prefix), ty_name.clone());
    let cands = by_type_key.get(&key)?;
    (cands.len() == 1).then(|| cands[0])
}

/// Peels references and `Box<T>` (std allocator) from a parsed `syn::Type`, plus `index_depth`
/// levels of array/slice/`Vec`/`VecDeque` indexing.
fn peel_syn_type(mut ty: &syn::Type, mut index_depth: usize) -> Option<&syn::Type> {
    loop {
        match ty {
            syn::Type::Paren(p) => ty = &p.elem,
            syn::Type::Group(g) => ty = &g.elem,
            syn::Type::Reference(r) => ty = &r.elem,
            syn::Type::Path(p) if p.qself.is_none() => {
                if let Some(last) = p.path.segments.last()
                    && last.ident == "Box"
                    && let syn::PathArguments::AngleBracketed(ab) = &last.arguments
                {
                    let type_args: Vec<&syn::Type> = ab
                        .args
                        .iter()
                        .filter_map(|g| match g {
                            syn::GenericArgument::Type(t) => Some(t),
                            _ => None,
                        })
                        .collect();
                    let is_default_alloc = type_args.len() == 1
                        || (type_args.len() == 2 && is_global_alloc_type(type_args[1]));
                    if is_default_alloc {
                        ty = type_args[0];
                        continue;
                    }
                }
                if index_depth > 0 {
                    if let Some(last) = p.path.segments.last()
                        && matches!(last.ident.to_string().as_str(), "Vec" | "VecDeque")
                        && let syn::PathArguments::AngleBracketed(ab) = &last.arguments
                    {
                        let first_ty = ab.args.iter().find_map(|g| match g {
                            syn::GenericArgument::Type(t) => Some(t),
                            _ => None,
                        });
                        if let Some(inner) = first_ty {
                            ty = inner;
                            index_depth -= 1;
                            continue;
                        }
                    }
                    return None;
                }
                return Some(ty);
            }
            syn::Type::Array(a) if index_depth > 0 => {
                ty = &a.elem;
                index_depth -= 1;
            }
            syn::Type::Slice(s) if index_depth > 0 => {
                ty = &s.elem;
                index_depth -= 1;
            }
            _ => return None,
        }
    }
}

fn is_global_alloc_type(ty: &syn::Type) -> bool {
    matches!(
        ty,
        syn::Type::Path(p)
            if p.qself.is_none()
                && p.path.segments.last().is_some_and(|s| s.ident == "Global")
    )
}

fn peel_ty_raw<'t>(
    ctx: &Ctx,
    doc: usize,
    members: &HashSet<&str>,
    mut ty: &'t TyRaw,
    mut index_depth: usize,
) -> Option<&'t TyRaw> {
    loop {
        match ty {
            TyRaw::Ref(inner) => ty = inner,
            TyRaw::Slice(inner) | TyRaw::Array(inner, _) if index_depth > 0 => {
                ty = inner;
                index_depth -= 1;
            }
            TyRaw::Path {
                args,
                at,
                qself: false,
                ..
            } => {
                if !args.is_empty()
                    && let Some(sym) = ctx.symbol_at(doc, *at)
                {
                    if is_std_box_sym(sym, members) {
                        ty = &args[0];
                        continue;
                    }
                    if index_depth > 0 && is_std_indexable_seq_sym(sym, members) {
                        ty = &args[0];
                        index_depth -= 1;
                        continue;
                    }
                }
                if index_depth > 0 {
                    return None;
                }
                return Some(ty);
            }
            _ => return None,
        }
    }
}

fn resolve_ty_raw_sym<'a>(
    ctx: &Ctx<'a>,
    doc: usize,
    syn: &Syntax,
    scope_at: Pos,
    members: &HashSet<&str>,
    ty: &TyRaw,
    index_depth: usize,
) -> Option<&'a str> {
    let peeled = peel_ty_raw(ctx, doc, members, ty, index_depth)?;
    let TyRaw::Path {
        first,
        name,
        segs,
        at,
        qself: false,
        ..
    } = peeled
    else {
        return None;
    };
    if *segs == 1 && name == "Self" {
        let im = syn
            .impls
            .iter()
            .filter(|im| im.range.contains(scope_at))
            .max_by_key(|im| im.range.start)?;
        return match &im.self_ty {
            TyRaw::Path {
                at: self_at,
                qself: false,
                ..
            } => ctx.symbol_at(doc, *self_at),
            _ => None,
        };
    }
    if *segs >= 2 && first == "Self" {
        return None;
    }
    if is_type_param_in_scope(syn, scope_at, first) {
        return None;
    }
    ctx.symbol_at(doc, *at)
}

struct FmtIndex<'a> {
    ctx: &'a Ctx<'a>,
    defs: &'a [Def],
    members: &'a HashSet<&'a str>,
    linkable: Option<HashMap<&'a str, HashSet<&'a str>>>,
    by_type_key: HashMap<TypeKey, Vec<&'a str>>,
    /// Short type name -> workspace type symbols that have a manual `Debug` or `Display` impl,
    /// with their defining doc and namespace segments.
    types_by_name: HashMap<String, Vec<TypeCand<'a>>>,
    /// `(type_scip_symbol, FmtTrait)` -> graph `Def` indexes for manual `fmt` impls.
    manual_fmt: HashMap<(&'a str, FmtTrait), Vec<usize>>,
    /// Per document: set of workspace type symbols defined or referenced in that document.
    doc_types: Vec<HashSet<&'a str>>,
}

struct TypeCand<'a> {
    symbol: &'a str,
    package: String,
    modules: Vec<String>,
}

impl<'a> FmtIndex<'a> {
    fn build(
        ctx: &'a Ctx<'a>,
        defs: &'a [Def],
        members: &'a HashSet<&'a str>,
        skip_doc: &[bool],
    ) -> Self {
        let mut by_type_key: HashMap<TypeKey, Vec<&'a str>> = HashMap::new();
        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            for def in &d.defs {
                if ctx.ix.kind(&def.symbol) != Kind::Type {
                    continue;
                }
                let Some(sym) = Symbol::parse(&def.symbol) else {
                    continue;
                };
                if !members.contains(sym.package.as_str()) {
                    continue;
                }
                let Some((Desc::Type(ty_name), prefix)) = sym.descriptors.split_last() else {
                    continue;
                };
                let key = (sym.package, desc_prefix_key(prefix), ty_name.clone());
                let entry = by_type_key.entry(key).or_default();
                if !entry.contains(&&*def.symbol) {
                    entry.push(&def.symbol);
                }
            }
        }

        let mut manual_fmt: HashMap<(&'a str, FmtTrait), Vec<usize>> = HashMap::new();
        for (i, d) in defs.iter().enumerate() {
            if d.role != Role::Graph {
                continue;
            }
            let (Some((ty_written, Some(tr_written))), Some("fmt")) =
                (d.sym.impl_of(), d.sym.method())
            else {
                continue;
            };
            let fmt_trait = match trait_name(tr_written) {
                "Debug" => FmtTrait::Debug,
                "Display" => FmtTrait::Display,
                _ => continue,
            };
            let im = ctx.syntax[d.doc].as_ref().and_then(|s| {
                s.impls
                    .iter()
                    .filter(|im| im.range.contains(d.at))
                    .max_by_key(|im| im.range.start)
            });
            // Confirm trait is standard library `core::fmt::{Debug,Display}` when SCIP resolves it.
            if let Some(im) = im
                && let Some((_, tr_at)) = &im.trait_
                && let Some(tr_sym) = ctx.symbol_at(d.doc, *tr_at)
                && let Some(parsed) = Symbol::parse(tr_sym)
                && (members.contains(parsed.package.as_str())
                    || !is_std_pkg(parsed.package.as_str()))
            {
                continue;
            }
            let fallback = || -> Option<&'a str> {
                let impl_pos = d
                    .sym
                    .descriptors
                    .iter()
                    .position(|x| *x == Desc::Type("impl".into()))?;
                let ty_short = crate::symbol::short_type(ty_written);
                let ty_name = ty_short.rsplit("::").next().unwrap_or(ty_short);
                let key = (
                    d.sym.package.clone(),
                    desc_prefix_key(&d.sym.descriptors[..impl_pos]),
                    ty_name.to_string(),
                );
                let cands = by_type_key.get(&key)?;
                (cands.len() == 1).then(|| cands[0])
            };
            let self_sym: Option<&'a str> = match im.map(|im| &im.self_ty) {
                Some(TyRaw::Path {
                    at, qself: false, ..
                }) => ctx.symbol_at(d.doc, *at).or_else(fallback),
                Some(_) => None,
                None => fallback(),
            };
            if let Some(self_sym) = self_sym
                && Symbol::parse(self_sym).is_some_and(|s| members.contains(s.package.as_str()))
            {
                let list = manual_fmt.entry((self_sym, fmt_trait)).or_default();
                if !list.contains(&i) {
                    list.push(i);
                }
            }
        }

        let mut seen_type: HashSet<&'a str> = HashSet::new();
        let mut types_by_name: HashMap<String, Vec<TypeCand<'a>>> = HashMap::new();
        for &(ty_sym, _) in manual_fmt.keys() {
            if !seen_type.insert(ty_sym) {
                continue;
            }
            let Some(parsed) = Symbol::parse(ty_sym) else {
                continue;
            };
            let Some((Desc::Type(ty_name), prefix)) = parsed.descriptors.split_last() else {
                continue;
            };
            let modules = prefix
                .iter()
                .filter_map(|d| match d {
                    Desc::Namespace(m) => Some(m.clone()),
                    _ => None,
                })
                .collect();
            types_by_name
                .entry(ty_name.clone())
                .or_default()
                .push(TypeCand {
                    symbol: ty_sym,
                    package: parsed.package,
                    modules,
                });
        }

        let doc_types = if manual_fmt.is_empty() {
            Vec::new()
        } else {
            ctx.ix
                .documents
                .iter()
                .enumerate()
                .map(|(di, d)| {
                    if skip_doc[di] {
                        return HashSet::new();
                    }
                    let mut set = HashSet::new();
                    for def in &d.defs {
                        if seen_type.contains(&*def.symbol) {
                            set.insert(&*def.symbol);
                        }
                    }
                    for r in &d.refs {
                        if let Some(ty) = self_type_of_ref(ctx, &r.symbol, &by_type_key, &seen_type)
                        {
                            set.insert(ty);
                        }
                    }
                    set
                })
                .collect()
        };

        Self {
            ctx,
            defs,
            members,
            linkable: ctx.ws.linkable(),
            by_type_key,
            types_by_name,
            manual_fmt,
            doc_types,
        }
    }

    /// Collects workspace type symbols (from `seen_type`) referenced within `range` in `doc`.
    fn types_referenced_in_range(&self, doc: usize, range: Range) -> HashSet<&'a str> {
        let refs = &self.ctx.ix.documents[doc].refs;
        let start = refs.partition_point(|r| r.at < range.start);
        let mut out = HashSet::new();
        for r in refs[start..].iter().take_while(|r| range.contains(r.at)) {
            if let Some(ty) = self.type_of_ref(&r.symbol) {
                out.insert(ty);
            }
        }
        out
    }

    fn type_of_ref(&self, raw: &'a str) -> Option<&'a str> {
        if self.manual_fmt.contains_key(&(raw, FmtTrait::Debug))
            || self.manual_fmt.contains_key(&(raw, FmtTrait::Display))
        {
            return Some(raw);
        }
        if self.ctx.ix.kind(raw) == Kind::Variant
            && let Some(parent) = parent_type_of_variant(raw, &self.by_type_key)
        {
            return Some(parent);
        }
        // Check inherent or trait method call on a workspace type (`mod_a::Item::new()`).
        let parsed = Symbol::parse(raw)?;
        if !self.members.contains(parsed.package.as_str()) {
            return None;
        }
        if let Some((ty_written, _)) = parsed.impl_of()
            && let Some(impl_pos) = parsed
                .descriptors
                .iter()
                .position(|d| *d == Desc::Type("impl".into()))
        {
            let ty_short = crate::symbol::short_type(ty_written);
            let ty_name = ty_short.rsplit("::").next().unwrap_or(ty_short);
            let key = (
                parsed.package.clone(),
                desc_prefix_key(&parsed.descriptors[..impl_pos]),
                ty_name.to_string(),
            );
            if let Some(cands) = self.by_type_key.get(&key)
                && cands.len() == 1
            {
                return Some(cands[0]);
            }
        }
        None
    }

    /// Disambiguates a type path from a SCIP `local_info.sig` (`Command` or `mod_a::Item`)
    /// to a single workspace type symbol, using `let`-statement, enclosing-function, document,
    /// and linkable-crate context. Returns `None` if zero or multiple candidates remain.
    fn resolve_sig_type_path(
        &self,
        doc: usize,
        from: usize,
        let_range: Option<Range>,
        path: &syn::TypePath,
    ) -> Option<&'a str> {
        if path.qself.is_some() {
            return None;
        }
        let segs: Vec<String> = path
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        let (ty_name, quals) = segs.split_last()?;
        let all = self.types_by_name.get(ty_name)?;
        let matching: Vec<&TypeCand<'a>> = all
            .iter()
            .filter(|c| {
                if quals.is_empty() {
                    return true;
                }
                // Match trailing module qualifiers if written (`mod_a::Item`).
                let q_tail: Vec<&str> = quals
                    .iter()
                    .map(String::as_str)
                    .filter(|&q| !matches!(q, "crate" | "self" | "super"))
                    .collect();
                c.modules.len() >= q_tail.len()
                    && c.modules[c.modules.len() - q_tail.len()..]
                        .iter()
                        .zip(&q_tail)
                        .all(|(m, q)| m == q)
            })
            .collect();
        if matching.is_empty() {
            return None;
        }

        // 1. Narrow by types referenced in the `let` binding statement itself (most precise).
        if let Some(range) = let_range {
            let in_let = self.types_referenced_in_range(doc, range);
            let hits: Vec<&'a str> = matching
                .iter()
                .filter(|c| in_let.contains(c.symbol))
                .map(|c| c.symbol)
                .collect();
            if hits.len() == 1 {
                return Some(hits[0]);
            }
            if hits.len() > 1 {
                return None;
            }
        }

        // 2. Narrow by types referenced inside the enclosing function body.
        let in_fn = self.types_referenced_in_range(doc, self.defs[from].range);
        let fn_hits: Vec<&'a str> = matching
            .iter()
            .filter(|c| in_fn.contains(c.symbol))
            .map(|c| c.symbol)
            .collect();
        if fn_hits.len() == 1 {
            return Some(fn_hits[0]);
        }
        if fn_hits.len() > 1 {
            return None;
        }

        // 3. Narrow by types defined or referenced in the same document.
        if let Some(in_doc) = self.doc_types.get(doc) {
            let doc_hits: Vec<&'a str> = matching
                .iter()
                .filter(|c| in_doc.contains(c.symbol))
                .map(|c| c.symbol)
                .collect();
            if doc_hits.len() == 1 {
                return Some(doc_hits[0]);
            }
            if doc_hits.len() > 1 {
                return None;
            }
        }

        // 4. Narrow by package / linkable packages when there is a single unambiguous match.
        let from_pkg = self.defs[from].sym.package.as_str();
        let pkg_hits: Vec<&'a str> = matching
            .iter()
            .filter(|c| {
                self.defs[from].role != Role::Graph
                    || self.linkable.as_ref().is_none_or(|l| {
                        l.get(from_pkg)
                            .is_some_and(|s| s.contains(c.package.as_str()))
                    })
            })
            .map(|c| c.symbol)
            .collect();
        (pkg_hits.len() == 1).then(|| pkg_hits[0])
    }

    fn resolve_local(
        &self,
        doc: usize,
        syn: &Syntax,
        from: usize,
        def_pos: Pos,
        local_sym: &str,
        index_depth: usize,
    ) -> Option<&'a str> {
        let d = &self.ctx.ix.documents[doc];
        let local_info = d.local_info.get(local_sym);
        if local_info.is_some_and(|i| i.kind == LocalKind::TypeParam) {
            return None;
        }

        // 1. Exact written type annotation on `let x: T = ...`
        let let_idx = syn.local_lets.partition_point(|l| l.at < def_pos);
        let local_let = syn.local_lets.get(let_idx).filter(|l| l.at == def_pos);
        if let Some(ll) = local_let
            && let Some(ty) = &ll.ty
            && let Some(sym) =
                resolve_ty_raw_sym(self.ctx, doc, syn, def_pos, self.members, ty, index_depth)
        {
            return Some(sym);
        }

        // 2. Exact written parameter type in enclosing function signature.
        let fn_at = self.defs[from].at;
        if let Some(sig) = syn.fn_sigs.iter().find(|s| s.at == fn_at)
            && let Some(inp) = sig.inputs.iter().find(|i| i.at == Some(def_pos))
        {
            if inp.is_self {
                if let Some(im) = syn
                    .impls
                    .iter()
                    .filter(|im| im.range.contains(fn_at))
                    .max_by_key(|im| im.range.start)
                    && let Some(sym) = resolve_ty_raw_sym(
                        self.ctx,
                        doc,
                        syn,
                        fn_at,
                        self.members,
                        &im.self_ty,
                        index_depth,
                    )
                {
                    return Some(sym);
                }
            } else if let Some(sym) = resolve_ty_raw_sym(
                self.ctx,
                doc,
                syn,
                def_pos,
                self.members,
                &inp.ty,
                index_depth,
            ) {
                return Some(sym);
            }
        }

        // 3. `self` receiver parameter.
        if local_info.is_some_and(|i| i.kind == LocalKind::SelfParam)
            && let Some(im) = syn
                .impls
                .iter()
                .filter(|im| im.range.contains(def_pos))
                .max_by_key(|im| im.range.start)
            && let Some(sym) = resolve_ty_raw_sym(
                self.ctx,
                doc,
                syn,
                def_pos,
                self.members,
                &im.self_ty,
                index_depth,
            )
        {
            return Some(sym);
        }

        // 4. SCIP local_info signature (`let cmd: Command`, `let cmds: [Command; 7]`).
        let sig = local_info.and_then(|i| i.sig.as_deref())?;
        let ty_text = sig_type_text(sig)?;
        let parsed_ty = syn::parse_str::<syn::Type>(ty_text).ok()?;
        let peeled = peel_syn_type(&parsed_ty, index_depth)?;
        let syn::Type::Path(tp) = peeled else {
            return None;
        };
        if tp.qself.is_none()
            && tp.path.segments.len() == 1
            && let Some(seg) = tp.path.segments.first()
            && is_type_param_in_scope(syn, def_pos, &seg.ident.to_string())
        {
            return None;
        }
        self.resolve_sig_type_path(doc, from, local_let.map(|l| l.range), tp)
    }

    /// Finds the innermost visible local variable definition named `name` at `site` inside `from`.
    fn find_inline_capture(
        &self,
        doc: usize,
        syn: &Syntax,
        from: usize,
        site: Pos,
        name: &str,
    ) -> Option<(Pos, &str)> {
        let d = &self.ctx.ix.documents[doc];
        let fn_range = self.defs[from].range;
        let text = self.ctx.text(doc);
        let start = d.local_occ.partition_point(|(p, _, _)| *p < fn_range.start);
        let mut best: Option<(Pos, &str)> = None;

        for (pos, sym, is_def) in &d.local_occ[start..] {
            if *pos >= site || !fn_range.contains(*pos) {
                break;
            }
            if !*is_def {
                continue;
            }
            let info = d.local_info.get(sym);
            if info.is_some_and(|i| i.kind == LocalKind::TypeParam) {
                continue;
            }
            let matches_name = text
                .and_then(|t| ident_at(t, *pos))
                .or_else(|| info.and_then(|i| i.sig.as_deref()).and_then(sig_local_name))
                == Some(name);
            if !matches_name {
                continue;
            }
            // Reject bindings defined inside a nested lexical scope that closed before `site`.
            let in_scope = syn.lexical_scopes.iter().all(|sc| {
                let strictly_inside_fn =
                    fn_range.start <= sc.start && sc.end <= fn_range.end && *sc != fn_range;
                !strictly_inside_fn || !sc.contains(*pos) || sc.contains(site)
            });
            if in_scope {
                best = Some((*pos, &**sym));
            }
        }
        best
    }

    fn resolve_fmt_expr(
        &self,
        doc: usize,
        syn: &Syntax,
        from: usize,
        expr: &FmtExpr,
        index_depth: usize,
    ) -> Option<&'a str> {
        match expr {
            FmtExpr::Ref(inner) | FmtExpr::Deref(inner) => {
                self.resolve_fmt_expr(doc, syn, from, inner, index_depth)
            }
            FmtExpr::Index(base) => self.resolve_fmt_expr(doc, syn, from, base, index_depth + 1),
            FmtExpr::Shape(shape) => self.resolve_shape(doc, syn, from, shape, index_depth),
            FmtExpr::Other => None,
        }
    }

    fn resolve_shape(
        &self,
        doc: usize,
        syn: &Syntax,
        from: usize,
        shape: &Shape,
        index_depth: usize,
    ) -> Option<&'a str> {
        let d = &self.ctx.ix.documents[doc];
        match shape {
            Shape::Ref(inner) | Shape::Deref(inner) => {
                self.resolve_shape(doc, syn, from, inner, index_depth)
            }
            Shape::Local(pos) => {
                let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                if let Some((_, sym, _)) = d.local_occ.get(i).filter(|(q, _, _)| q == pos) {
                    let def_pos = d
                        .local_occ
                        .iter()
                        .find(|(p, s, is_def)| {
                            *is_def && s == sym && self.defs[from].range.contains(*p)
                        })
                        .map(|(p, _, _)| *p)
                        .unwrap_or(*pos);
                    return self.resolve_local(doc, syn, from, def_pos, sym, index_depth);
                }
                let raw = self.ctx.symbol_at(doc, *pos)?;
                self.resolve_non_local_symbol(doc, from, raw, index_depth)
            }
            Shape::Named(pos) => {
                let raw = self.ctx.symbol_at(doc, *pos)?;
                self.resolve_non_local_symbol(doc, from, raw, index_depth)
            }
            Shape::Field(_base, field_pos) => {
                let field_sym = self.ctx.symbol_at(doc, *field_pos)?;
                let sig = self.ctx.ix.symbols.get(field_sym)?.sig.as_deref()?;
                let ty_text = sig_type_text(sig)?;
                let parsed_ty = syn::parse_str::<syn::Type>(ty_text).ok()?;
                let peeled = peel_syn_type(&parsed_ty, index_depth)?;
                let syn::Type::Path(tp) = peeled else {
                    return None;
                };
                self.resolve_sig_type_path(doc, from, None, tp)
            }
            Shape::CallPath(fn_pos, _) => {
                let raw = self.ctx.symbol_at(doc, *fn_pos)?;
                if index_depth == 0 {
                    match self.ctx.ix.kind(raw) {
                        Kind::Type => return Some(raw),
                        Kind::Variant => return parent_type_of_variant(raw, &self.by_type_key),
                        _ => {}
                    }
                }
                let callee = self.ctx.resolve(raw, doc, *fn_pos)?;
                let callee_doc = self.defs[callee].doc;
                let callee_syn = self.ctx.syntax[callee_doc].as_ref()?;
                let callee_at = self.defs[callee].at;
                let sig = callee_syn.fn_sigs.iter().find(|s| s.at == callee_at)?;
                let ret = sig.output.as_ref()?;
                resolve_ty_raw_sym(
                    self.ctx,
                    callee_doc,
                    callee_syn,
                    callee_at,
                    self.members,
                    ret,
                    index_depth,
                )
            }
            Shape::Cast(_, ty) => resolve_ty_raw_sym(
                self.ctx,
                doc,
                syn,
                self.defs[from].at,
                self.members,
                ty,
                index_depth,
            ),
            Shape::MethodCall(_, _, _) | Shape::Tuple(_) | Shape::Closure(_) | Shape::Other => None,
        }
    }

    fn resolve_non_local_symbol(
        &self,
        doc: usize,
        from: usize,
        raw: &'a str,
        index_depth: usize,
    ) -> Option<&'a str> {
        match self.ctx.ix.kind(raw) {
            Kind::Type if index_depth == 0 => Some(raw),
            Kind::Variant if index_depth == 0 => parent_type_of_variant(raw, &self.by_type_key),
            Kind::Constant | Kind::Static => {
                let sig = self.ctx.ix.symbols.get(raw)?.sig.as_deref()?;
                let head = sig.split('=').next().unwrap_or(sig);
                let ty_text = sig_type_text(head)?;
                let parsed_ty = syn::parse_str::<syn::Type>(ty_text).ok()?;
                let peeled = peel_syn_type(&parsed_ty, index_depth)?;
                let syn::Type::Path(tp) = peeled else {
                    return None;
                };
                self.resolve_sig_type_path(doc, from, None, tp)
            }
            _ => None,
        }
    }

    fn emit_for_macro(
        &self,
        doc: usize,
        syn: &Syntax,
        fm: &FormatMacro,
        from: usize,
        out: &mut Vec<(usize, Site)>,
    ) {
        let placeholders = parse_format_placeholders(&fm.fmt_str);
        if placeholders.is_empty() {
            return;
        }
        let cond = self.ctx.cond_at(doc, fm.at, from);
        let prefix = if is_log_format_macro_name(&fm.name) {
            "log::"
        } else {
            ""
        };
        let mut emitted: HashSet<usize> = HashSet::new();

        for (arg, fmt_trait) in placeholders {
            let target_sym = match arg {
                PlaceholderArg::Positional(idx) => fm
                    .args
                    .get(idx)
                    .and_then(|a| self.resolve_fmt_expr(doc, syn, from, &a.expr, 0)),
                PlaceholderArg::Named(name) => {
                    if let Some(named_arg) = fm
                        .args
                        .iter()
                        .find(|a| a.name.as_deref() == Some(name.as_str()))
                    {
                        self.resolve_fmt_expr(doc, syn, from, &named_arg.expr, 0)
                    } else if let Some((def_pos, local_sym)) =
                        self.find_inline_capture(doc, syn, from, fm.at, &name)
                    {
                        self.resolve_local(doc, syn, from, def_pos, local_sym, 0)
                    } else {
                        None
                    }
                }
            };
            let Some(ty_sym) = target_sym else {
                continue;
            };
            let Some(targets) = self.manual_fmt.get(&(ty_sym, fmt_trait)) else {
                continue;
            };
            let ty_name = Symbol::parse(ty_sym)
                .and_then(|s| {
                    s.descriptors.last().and_then(|d| match d {
                        Desc::Type(n) => Some(n.clone()),
                        _ => None,
                    })
                })
                .unwrap_or_default();
            let tr_label = match fmt_trait {
                FmtTrait::Debug => "Debug",
                FmtTrait::Display => "Display",
            };
            for &to in targets {
                if to == from || !emitted.insert(to) {
                    continue;
                }
                let together = self.defs[from].role != Role::Graph
                    || self.linkable.as_ref().is_none_or(|l| {
                        l.get(self.defs[from].sym.package.as_str())
                            .is_some_and(|s| s.contains(self.defs[to].sym.package.as_str()))
                    });
                if together {
                    out.push((
                        from,
                        Site {
                            to,
                            kind: EdgeKind::Call,
                            cond: cond.clone(),
                            via: Some(format!("{prefix}{}!({tr_label}) {ty_name}", fm.name)),
                            inferred: true,
                        },
                    ));
                }
            }
        }
    }
}

fn self_type_of_ref<'a>(
    ctx: &Ctx<'a>,
    raw: &'a str,
    by_type_key: &HashMap<TypeKey, Vec<&'a str>>,
    seen_type: &HashSet<&'a str>,
) -> Option<&'a str> {
    if seen_type.contains(raw) {
        return Some(raw);
    }
    if ctx.ix.kind(raw) == Kind::Variant
        && let Some(parent) = parent_type_of_variant(raw, by_type_key)
        && seen_type.contains(parent)
    {
        return Some(parent);
    }
    None
}

/// Emits inferred `call` sites from standard formatting and `log` level macros to manual workspace
/// `core::fmt::Debug::fmt` and `core::fmt::Display::fmt` implementations.
pub(crate) fn edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
) -> Vec<(usize, Site)> {
    let idx = FmtIndex::build(ctx, defs, members, skip_doc);
    if idx.manual_fmt.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();

    for (di, _d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
        let mut seen_at: HashSet<Pos> = HashSet::new();
        // Edge folding keeps the first inferred site's via for duplicate calls.
        let macros = syn.format_macros.iter();
        let std_macros = macros
            .clone()
            .filter(|fm| !is_log_format_macro_name(&fm.name));
        let log_macros = macros.filter(|fm| is_log_format_macro_name(&fm.name));
        for fm in std_macros.chain(log_macros) {
            if !seen_at.insert(fm.at) || skip.contains(&(di, fm.at)) {
                continue;
            }
            let Some(raw) = ctx.symbol_at(di, fm.at) else {
                continue;
            };
            let is_format_macro = if is_log_format_macro_name(&fm.name) {
                !members.contains("log") && Symbol::parse(raw).is_some_and(|sym| {
                    sym.package == "log"
                        && matches!(sym.descriptors.last(), Some(Desc::Macro(m)) if m == &fm.name)
                })
            } else {
                is_std_format_macro(raw, &fm.name, members)
            };
            if !is_format_macro {
                continue;
            }
            let Some(from) = ctx.enclosing(di, fm.at) else {
                continue;
            };
            if ctx.in_local_const_init(di, fm.at, from) {
                continue;
            }
            idx.emit_for_macro(di, syn, fm, from, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_format_placeholders_and_distinguishes_debug_display_and_other() {
        assert_eq!(
            parse_format_placeholders("{:?}"),
            vec![(PlaceholderArg::Positional(0), FmtTrait::Debug)]
        );
        assert_eq!(
            parse_format_placeholders("{cmd:?}"),
            vec![(PlaceholderArg::Named("cmd".into()), FmtTrait::Debug)]
        );
        assert_eq!(
            parse_format_placeholders("{cmd:#?}"),
            vec![(PlaceholderArg::Named("cmd".into()), FmtTrait::Debug)]
        );
        assert_eq!(
            parse_format_placeholders("{0:x?} {1:X?} {:>10}"),
            vec![
                (PlaceholderArg::Positional(0), FmtTrait::Debug),
                (PlaceholderArg::Positional(1), FmtTrait::Debug),
                (PlaceholderArg::Positional(0), FmtTrait::Display),
            ]
        );
        assert_eq!(
            parse_format_placeholders("{{literal}} {} {:x} {:p} {val:?}"),
            vec![
                (PlaceholderArg::Positional(0), FmtTrait::Display),
                (PlaceholderArg::Named("val".into()), FmtTrait::Debug),
            ]
        );
        // Star precision consumes positional arg 0, value is positional arg 1.
        assert_eq!(
            parse_format_placeholders("{:.*}"),
            vec![(PlaceholderArg::Positional(1), FmtTrait::Display)]
        );
    }
}
