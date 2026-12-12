use super::*;

/// Extracts the base type path from a MIR parameter type like `&'a mut sub::Foo<T>`.
fn strip_receiver_ty(raw: &str) -> String {
    let mut s = raw.trim();
    while let Some(rest) = s.strip_prefix('&') {
        s = rest.trim_start();
        if let Some(after_lt) = s.strip_prefix('\'') {
            let end = after_lt
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after_lt.len());
            s = after_lt[end..].trim_start();
        }
        if let Some(after_mut) = s.strip_prefix("mut ") {
            s = after_mut.trim_start();
        }
    }
    strip_mir_generics(s)
}

fn find_matching_angle(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_as(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' | b')' | b']' => depth = depth.saturating_sub(1),
            b' ' if depth == 0 && s[i..].starts_with(" as ") => {
                return Some((&s[..i], &s[i + 4..]));
            }
            _ => {}
        }
    }
    None
}

fn strip_mir_generics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.replace("::::", "::")
        .trim_matches(':')
        .trim()
        .to_string()
}

fn qualify_crate_path(path: &str, crate_name: Option<&str>) -> String {
    let path = path.trim_start_matches("::");
    let Some(c) = crate_name else {
        return path.to_string();
    };
    if path.is_empty()
        || path == c
        || path
            .strip_prefix(c)
            .is_some_and(|rest| rest.starts_with("::"))
        || matches!(
            path.split("::").next(),
            Some("std" | "core" | "alloc" | "proc_macro")
        )
    {
        path.to_string()
    } else {
        format!("{c}::{path}")
    }
}

/// Parses a MIR call callee into either a `<Ty as Clone>::clone` type path or a normal path key.
enum ParsedCalleeKind {
    CloneTy(String),
    Path(String),
}

fn parse_mir_callee_kind(callee: &str) -> Option<ParsedCalleeKind> {
    let s = callee.trim();
    let s = s.strip_prefix("const ").unwrap_or(s).trim();
    if s.starts_with('<') {
        let close = find_matching_angle(s)?;
        let inner = s[1..close].trim();
        let tail = s[close + 1..].trim().strip_prefix("::")?;
        let method = mir_turbofish(tail).0.trim();
        if method.is_empty() {
            return None;
        }
        if let Some((ty, trait_part)) = split_top_level_as(inner) {
            if matches!(
                trait_part.trim(),
                "Clone" | "std::clone::Clone" | "core::clone::Clone"
            ) && method == "clone"
            {
                return Some(ParsedCalleeKind::CloneTy(ty.trim().into()));
            }
            return None;
        }
        let ty_base = strip_mir_generics(inner.strip_prefix("impl ").unwrap_or(inner).trim());
        return (!ty_base.is_empty())
            .then(|| ParsedCalleeKind::Path(format!("{ty_base}::{method}")));
    }
    if let Some(ty) = s.strip_suffix("::clone")
        && known_rc_clone(ty)
    {
        return Some(ParsedCalleeKind::CloneTy(ty.into()));
    }
    let path = strip_mir_generics(s);
    (!path.is_empty()).then_some(ParsedCalleeKind::Path(path))
}

fn known_rc_clone(ty: &str) -> bool {
    let (base, args) = ty.split_once('<').unwrap_or((ty, ""));
    matches!(
        base.trim_end_matches("::"),
        "std::sync::Arc" | "alloc::sync::Arc" | "std::rc::Rc" | "alloc::rc::Rc"
    ) && (args.is_empty()
        || matches!(
            split_top_level_commas(args.strip_suffix('>').unwrap_or(args)).as_slice(),
            [_] | [_, "std::alloc::Global" | "alloc::alloc::Global"]
        ))
}

fn known_clone(ty: &str) -> bool {
    ty.starts_with('&')
        || ty.starts_with("*const ")
        || ty.starts_with("*mut ")
        || is_primitive(ty)
        || matches!(ty, "()" | "std::string::String" | "alloc::string::String")
        || known_rc_clone(ty)
}

pub(super) fn is_infallible_clone_callee_standalone(callee: &str) -> bool {
    matches!(parse_mir_callee_kind(callee), Some(ParsedCalleeKind::CloneTy(ty)) if known_clone(&ty))
}

/// Keys describing one parsed workspace MIR function for nounwind lookup.
struct MirFnIdentity {
    /// Inherent or free-function key (`crate::mod::Ty::method` or `crate::mod::func`).
    path_key: String,
    /// `(prev_seg_or_empty, last_seg)` tail for matching omitted intermediate modules.
    path_tail: (String, String),
    /// When `method == "clone"` on `&Ty`, `(ty_last_seg, full_ty_qual)`.
    clone_ty: Option<(String, String)>,
}

fn mir_fn_identity(func: &ParsedMirFn<'_>, crate_name: Option<&str>) -> Option<MirFnIdentity> {
    match &func.header {
        MirFnHeader::PathFn { segments } => {
            let last = segments.last()?.clone();
            let prev = segments
                .len()
                .checked_sub(2)
                .map(|i| segments[i].clone())
                .unwrap_or_default();
            let path_key = qualify_crate_path(&segments.join("::"), crate_name);
            Some(MirFnIdentity {
                path_key,
                path_tail: (prev, last),
                clone_ty: None,
            })
        }
        MirFnHeader::ImplMethod {
            module_prefix,
            method,
            ..
        } => {
            let (_, first_ty) = func.params.first()?;
            let ty_base = strip_receiver_ty(first_ty);
            if ty_base.is_empty() {
                return None;
            }
            let ty_last = ty_base.rsplit("::").next().unwrap_or(&ty_base).to_string();
            let full_ty = if !module_prefix.is_empty() && !ty_base.contains("::") {
                format!("{}::{ty_base}", module_prefix.join("::"))
            } else {
                ty_base
            };
            let full_ty_qual = qualify_crate_path(&full_ty, crate_name);
            let clone_ty = (method == "clone"
                && func.params.len() == 1
                && first_ty.trim_start().starts_with('&'))
            .then(|| (ty_last.clone(), full_ty_qual.clone()));
            Some(MirFnIdentity {
                path_key: format!("{full_ty_qual}::{method}"),
                path_tail: (ty_last, method.clone()),
                clone_ty,
            })
        }
    }
}

pub(super) struct NounwindSummary {
    nounwind_paths: FxHashSet<String>,
    by_tail: FxHashMap<(String, String), Vec<(String, bool)>>,
    clones_by_ty: FxHashMap<String, Vec<(String, bool)>>,
}

impl NounwindSummary {
    pub(super) fn is_infallible(&self, callee: &str, caller_crate: Option<&str>) -> bool {
        if is_infallible_vec_method(callee) || is_infallible_option_method(callee) {
            return true;
        }
        match parse_mir_callee_kind(callee) {
            Some(ParsedCalleeKind::CloneTy(ty)) => self.clone_infallible(ty, caller_crate),
            Some(ParsedCalleeKind::Path(path)) => self.path_infallible(path, caller_crate),
            None => false,
        }
    }

    fn clone_infallible(&self, ty_base: String, caller_crate: Option<&str>) -> bool {
        if known_clone(&ty_base) {
            return true;
        }
        let ty_last = ty_base.rsplit("::").next().unwrap_or(&ty_base);
        let Some(entries) = self.clones_by_ty.get(ty_last) else {
            return false;
        };
        let ty_qual = qualify_crate_path(&ty_base, caller_crate);
        all_infallible(entries, &ty_qual, &ty_base)
    }

    fn path_infallible(&self, path: String, caller_crate: Option<&str>) -> bool {
        let qual = qualify_crate_path(&path, caller_crate);
        if self.nounwind_paths.contains(&qual) || self.nounwind_paths.contains(&path) {
            return true;
        }
        let mut parts = path.rsplit("::");
        let Some(last) = parts.next() else {
            return false;
        };
        let prev = parts.next().unwrap_or("");
        let Some(entries) = self.by_tail.get(&(prev.to_string(), last.to_string())) else {
            return false;
        };
        all_infallible(entries, &qual, &path)
    }
}

fn all_infallible(entries: &[(String, bool)], qual: &str, path: &str) -> bool {
    let mut matched_any = false;
    for (full_key, is_nw) in entries {
        if mir_base::matches_path(full_key, qual) || mir_base::matches_path(full_key, path) {
            matched_any = true;
            if !*is_nw {
                return false;
            }
        }
    }
    matched_any
}

struct Candidate<'a> {
    id: MirFnIdentity,
    crate_name: Option<&'a str>,
    callees: Vec<&'a str>,
    tail_idx: usize,
    clone_idx: Option<usize>,
}

fn harmless_terminator(term: &str) -> bool {
    term.starts_with("goto -> ")
        || term.starts_with("switchInt(")
        || term.starts_with("falseEdge")
        || term.starts_with("falseUnwind")
        || term == "return;"
        || term == "unreachable;"
}

fn normal_callees<'a>(func: &ParsedMirFn<'a>) -> Option<Vec<&'a str>> {
    let mut callees = Vec::new();
    for bb in func.blocks.values() {
        if bb.is_cleanup {
            continue;
        }
        let Some(term) = bb.terminator.map(str::trim) else {
            continue;
        };
        if harmless_terminator(term) {
            continue;
        }
        if term.starts_with("assert(")
            || term.starts_with("drop(")
            || term == "resume;"
            || term.starts_with("terminate(")
        {
            return None;
        }
        let (before_arrow, _) = term.rsplit_once("->")?;
        let (_, rhs) = mir_call_rhs(before_arrow);
        callees.push(bb.call_rhs(rhs)?.callee);
    }
    Some(callees)
}

/// Bottom-up fixed point over parsed workspace MIR: marks workspace functions (getters,
/// `#[derive(Clone)]`, etc.) whose normal blocks have no `assert`, `drop`, indirect call, or
/// fallible callee as `nounwind`.
pub(super) fn compute_nounwind_summary<'a, 'mir: 'a>(
    units: impl IntoIterator<Item = (Option<&'a str>, &'a [ParsedMirFn<'mir>])>,
) -> NounwindSummary {
    let mut summary = NounwindSummary {
        nounwind_paths: FxHashSet::default(),
        by_tail: FxHashMap::default(),
        clones_by_ty: FxHashMap::default(),
    };
    let mut candidates: Vec<Candidate<'a>> = Vec::new();
    for (cname, fns) in units {
        for func in fns {
            let Some(id) = mir_fn_identity(func, cname) else {
                continue;
            };
            let tail_vec = summary.by_tail.entry(id.path_tail.clone()).or_default();
            let tail_idx = tail_vec.len();
            tail_vec.push((id.path_key.clone(), false));
            let clone_idx = id.clone_ty.as_ref().map(|(ty_last, full_ty)| {
                let cv = summary.clones_by_ty.entry(ty_last.clone()).or_default();
                let idx = cv.len();
                cv.push((full_ty.clone(), false));
                idx
            });

            if let Some(callees) = normal_callees(func) {
                candidates.push(Candidate {
                    id,
                    crate_name: cname,
                    callees,
                    tail_idx,
                    clone_idx,
                });
            }
        }
    }
    for _ in 0..8 {
        let mut changed = false;
        for cand in &candidates {
            if summary.nounwind_paths.contains(&cand.id.path_key) {
                continue;
            }
            if cand
                .callees
                .iter()
                .all(|callee| summary.is_infallible(callee, cand.crate_name))
            {
                summary.nounwind_paths.insert(cand.id.path_key.clone());
                if let Some(vec) = summary.by_tail.get_mut(&cand.id.path_tail) {
                    vec[cand.tail_idx].1 = true;
                }
                if let (Some((ty_last, _)), Some(cidx)) = (&cand.id.clone_ty, cand.clone_idx)
                    && let Some(vec) = summary.clones_by_ty.get_mut(ty_last)
                {
                    vec[cidx].1 = true;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    summary
}
