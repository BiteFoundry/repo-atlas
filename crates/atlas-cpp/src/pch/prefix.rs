use super::{BTreeMap, Path, PathBuf, Scope, Unit};
use regex::Regex;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

type Header = (bool, String);
type Wrapper = (PathBuf, Option<String>);
type HeaderLead = Option<(Option<String>, Vec<Header>)>;
type PreorderHit = (usize, Vec<Header>, Vec<Wrapper>);
type RecursiveGroup = (usize, Vec<usize>, HashMap<usize, Vec<Wrapper>>);

/// A matched unit's leading prefix selection and any zero-declaration wrapper headers traversed
/// before the shared prefix header (empty for verbatim leading prefixes).
pub(super) struct PrefixMatch {
    pub(super) text: String,
    pub(super) matches: Vec<usize>,
    /// unit index -> `(normalized_wrapper_path, optional_ifndef_guard_name)` passed through
    /// before the shared prefix header.
    pub(super) wrappers: HashMap<usize, Vec<Wrapper>>,
}

// A block comment is one space, even when it spans physical lines. Keep quoted
// text intact so that comment delimiters inside literals don't consume directives.
pub(super) fn lines(source: &str) -> impl Iterator<Item = String> + '_ {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\x22(?:\\.|[^\x22\\\n])*\x22|'(?:\\.|[^'\\\n])*'|//[^\n]*|(?s:/\*.*?\*/)|\n|\z",
        )
        .unwrap()
    });
    let mut tokens = TOKENS.find_iter(source);
    let mut pos = 0;
    std::iter::from_fn(move || {
        while pos < source.len() {
            let start = pos;
            let mut line = String::new();
            for token in tokens.by_ref() {
                line.push_str(&source[pos..token.start()]);
                pos = token.end();
                match token.as_str() {
                    "\n" | "" => break,
                    t if t.starts_with('/') => line.push(' '),
                    t => line.push_str(t),
                }
            }
            let continued = |l: &str| l.trim_ascii_end().ends_with('\\');
            if source[start..pos].lines().any(continued) {
                return None;
            }
            if !line.trim_ascii().is_empty() {
                return Some(line);
            }
        }
        None
    })
}

pub(super) fn directive(line: &str) -> Option<&str> {
    Some(line.trim_ascii().strip_prefix('#')?.trim_ascii_start())
}

pub(super) fn include_literal(line: &str) -> Option<Header> {
    let arg = directive(line)?.strip_prefix("include")?.trim_ascii_start();
    let quoted = arg.starts_with('"');
    let close = if quoted { '"' } else { '>' };
    (arg.starts_with(['"', '<']) && arg[1..].find(close)? + 2 == arg.len())
        .then(|| (quoted, arg.to_owned()))
}

fn leading_includes(path: &Path, scope: &Scope) -> Vec<Header> {
    let source = scope.read_to_string(path).unwrap_or_default();
    lines(&source).map_while(|l| include_literal(&l)).collect()
}

fn words(line: &str) -> Vec<&str> {
    directive(line)
        .unwrap_or("")
        .split_ascii_whitespace()
        .collect()
}

/// Returns `None` when `source` is not safely guarded against repeat inclusion or uses
/// inclusion-context magic macros; otherwise `Some(None)` for `#pragma once` or
/// `Some(Some(guard))` for an outer `#ifndef GUARD / #define GUARD ... #endif`.
pub(super) fn guard_macro(source: &str) -> Option<Option<String>> {
    if ["__COUNTER__", "__BASE_FILE__", "__INCLUDE_LEVEL__"]
        .iter()
        .any(|m| source.contains(m))
    {
        return None;
    }
    let source = source.replace("\\\r\n", "").replace("\\\n", "");
    let mut lines = lines(&source);
    let first = lines.next().unwrap_or_default();
    let first = words(&first);
    if first == ["pragma", "once"] {
        return Some(None);
    }
    let ["ifndef", guard] = first.as_slice() else {
        return None;
    };
    let guard = (*guard).to_owned();
    if words(&lines.next().unwrap_or_default()) != ["define", guard.as_str()] {
        return None;
    }
    closes_guard(lines, &guard).then_some(Some(guard))
}

pub(super) fn guarded(source: &str) -> bool {
    guard_macro(source).is_some()
}

fn closes_guard(mut lines: impl Iterator<Item = String>, guard: &str) -> bool {
    let mut depth = 1;
    while let Some(line) = lines.next() {
        let Some(d) = directive(&line) else {
            continue;
        };
        let name = d.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap();
        let arg = d[name.len()..].trim_ascii();
        match name {
            "if" | "ifdef" | "ifndef" => depth += 1,
            "elif" | "else" if depth == 1 => return false,
            "undef" if arg == guard => return false,
            "endif" if depth == 1 => return arg.is_empty() && lines.next().is_none(),
            "endif" => depth -= 1,
            _ => {}
        }
    }
    false
}

/// Leading `#include` lines of a guarded header immediately after its outer guard, before any
/// declaration, macro definition, `#undef`, or conditional directive.
fn header_leading_after_guard(path: &Path, scope: &Scope) -> Option<(Option<String>, Vec<Header>)> {
    let source = scope.read_to_string(path).ok()?;
    let guard = guard_macro(&source)?;
    let skip = if guard.is_some() { 2 } else { 1 };
    let includes = lines(&source)
        .skip(skip)
        .map_while(|l| include_literal(&l))
        .collect();
    Some((guard, includes))
}

fn resolve_quoted(from: &Path, name: &str, dirs: &[PathBuf], scope: &Scope) -> Option<PathBuf> {
    let inner = &name[1..name.len() - 1];
    std::iter::once(from.parent()?.to_path_buf())
        .chain(dirs.iter().cloned())
        .map(|d| d.join(inner))
        .find(|p| scope.exists(p))
        .map(|p| scope.normalize(&p))
}

pub(super) fn valid_header(
    name: &str,
    units: &[Unit],
    matches: &[usize],
    dirs: &[PathBuf],
    scope: &Scope,
) -> bool {
    let name = &name[1..name.len() - 1];
    let Some(header) = dirs.iter().map(|d| d.join(name)).find(|p| scope.exists(p)) else {
        return false;
    };
    let header = scope.normalize(&header);
    matches.iter().all(|&i| {
        let local = units[i].file.parent().unwrap().join(name);
        !scope.exists(&local) || scope.normalize(&local) == header
    }) && scope.read_to_string(&header).is_ok_and(|s| guarded(&s))
}

fn is_assert_sys(header: &Header) -> bool {
    !header.0 && matches!(header.1.as_str(), "<cassert>" | "<assert.h>")
}

/// Zero-declaration exact-preorder chain of leading local headers for one unit (depth <= 4).
/// Each entry is `(depth, exact_include_sequence, traversed_wrappers)`.
fn preorder_chain(
    unit_file: &Path,
    dirs: &[PathBuf],
    scope: &Scope,
    cache: &mut HashMap<PathBuf, HeaderLead>,
) -> Vec<PreorderHit> {
    const MAX_DEPTH: usize = 4;
    let mut out = Vec::new();
    let mut cur = unit_file.to_path_buf();
    let mut incs = leading_includes(unit_file, scope);
    let mut sys_prefix: Vec<Header> = Vec::new();
    let mut visited: BTreeSet<PathBuf> = BTreeSet::from([scope.normalize(unit_file)]);
    let mut wrappers: Vec<Wrapper> = Vec::new();

    for depth in 0..=MAX_DEPTH {
        let Some(pos) = incs.iter().position(|h| h.0) else {
            break;
        };
        if incs[..pos].iter().any(is_assert_sys) {
            break;
        }
        sys_prefix.extend(incs[..pos].iter().cloned());
        let local = incs[pos].clone();
        let Some(resolved) = resolve_quoted(&cur, &local.1, dirs, scope) else {
            break;
        };
        if !visited.insert(resolved.clone()) {
            break;
        }
        let mut seq = sys_prefix.clone();
        seq.push(local);
        out.push((depth, seq, wrappers.clone()));
        let entry = cache
            .entry(resolved.clone())
            .or_insert_with(|| header_leading_after_guard(&resolved, scope));
        let Some((guard, next_incs)) = entry.clone() else {
            break;
        };
        wrappers.push((resolved.clone(), guard));
        cur = resolved;
        incs = next_incs;
    }
    out
}

/// Whether `<x.h>` names a header of the project through the `-I` folders `angled`.
fn angled_project(name: &str, angled: &[PathBuf], scope: &Scope) -> bool {
    let inner = &name[1..name.len() - 1];
    (angled.iter().map(|d| d.join(inner)))
        .find(|p| scope.exists(p))
        .is_some_and(|p| super::is_in_scope(&p, scope))
}

/// A run of leading includes shared by enough units, up to a project header: one spelled
/// `"x.h"`, or `<x.h>` found in a `-I` folder of the project (`angled`).
fn select_verbatim(
    units: &[Unit],
    indices: &[usize],
    dirs: &[PathBuf],
    angled: &[PathBuf],
    scope: &Scope,
) -> Option<PrefixMatch> {
    let project = |h: &Header| h.0 || angled_project(&h.1, angled, scope);
    let sequences: Vec<_> = indices
        .iter()
        .map(|&i| leading_includes(&units[i].file, scope))
        .collect();
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (&i, seq) in indices.iter().zip(&sequences) {
        if let Some(first) = seq.iter().position(project) {
            for len in first + 1..=seq.len() {
                groups.entry(&seq[..len]).or_default().push(i);
            }
        }
    }
    let thresholds = super::PERCENTAGES.map(|p| (p * indices.len()).div_ceil(100).max(2));
    let mut prefixes: Vec<_> = groups
        .into_iter()
        .filter(|(_, m)| thresholds.iter().any(|&n| m.len() >= n))
        .collect();
    prefixes.sort_by_key(|(seq, m)| std::cmp::Reverse((seq.len(), m.len())));
    let (seq, matches) = prefixes.into_iter().find(|(seq, matches)| {
        seq.iter().all(|h| {
            let searched = if h.0 { dirs } else { angled };
            !project(h) || valid_header(&h.1, units, matches, searched, scope)
        })
    })?;
    let text = seq.iter().map(|(_, h)| format!("#include {h}\n")).collect();
    Some(PrefixMatch {
        text,
        matches,
        wrappers: HashMap::new(),
    })
}

/// Whether unit `i`'s leading includes start with those of `text` (a stored prefix PCH's), each
/// `"x.h"` the header the unit reads.
pub(super) fn leads_with(
    units: &[Unit],
    i: usize,
    text: &str,
    dirs: &[PathBuf],
    scope: &Scope,
) -> bool {
    let seq = leading_includes(&units[i].file, scope);
    let want: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("#include "))
        .collect();
    want.len() <= seq.len()
        && (seq.iter().zip(&want))
            .all(|(h, w)| h.1 == *w && (!h.0 || valid_header(&h.1, units, &[i], dirs, scope)))
}

fn select_recursive(
    units: &[Unit],
    indices: &[usize],
    dirs: &[PathBuf],
    scope: &Scope,
) -> Option<PrefixMatch> {
    let mut header_cache = HashMap::new();
    let mut groups: BTreeMap<Vec<Header>, RecursiveGroup> = BTreeMap::new();
    for &i in indices {
        for (depth, seq, wrappers) in preorder_chain(&units[i].file, dirs, scope, &mut header_cache)
        {
            let entry = groups
                .entry(seq)
                .or_insert_with(|| (depth, Vec::new(), HashMap::new()));
            if entry.1.last() != Some(&i) {
                entry.0 = entry.0.max(depth);
                entry.1.push(i);
                if !wrappers.is_empty() {
                    entry.2.insert(i, wrappers);
                }
            }
        }
    }
    let min_matches = (super::PERCENTAGES[3] * indices.len()).div_ceil(100).max(2);
    let mut candidates: Vec<_> = groups
        .into_iter()
        .filter(|(_, (_, m, _))| m.len() >= min_matches)
        .collect();
    // Prefer shallower max wrapper depth first so umbrella headers (`common.h` at depth 1) beat
    // narrower leaf dependencies (`git2_util.h` at depth 2), breaking ties by coverage & length.
    candidates
        .sort_by_key(|(seq, (max_d, m, _))| (*max_d, std::cmp::Reverse((m.len(), seq.len()))));
    let (seq, (_, matches, wrappers)) = candidates.into_iter().find(|(seq, (_, matches, _))| {
        seq.iter()
            .all(|(quoted, h)| !quoted || valid_header(h, units, matches, dirs, scope))
    })?;
    let text = seq.iter().map(|(_, h)| format!("#include {h}\n")).collect();
    Some(PrefixMatch {
        text,
        matches,
        wrappers,
    })
}

/// Filters out any unit whose traversed wrapper header appears inside the compiled PCH's inputs
/// (cycle back to wrapper) or whose `#ifndef` guard macro is referenced by any in-scope PCH input.
pub(super) fn filter_safe_wrappers(
    matches: &[usize],
    wrappers: &HashMap<usize, Vec<Wrapper>>,
    deps: &[PathBuf],
    scope: &Scope,
) -> Vec<usize> {
    if wrappers.is_empty() {
        return matches.to_vec();
    }
    let dep_set: BTreeSet<PathBuf> = deps.iter().map(|p| scope.normalize(p)).collect();
    let dep_texts: Vec<String> = deps
        .iter()
        .filter(|p| super::is_in_scope(p, scope))
        .filter_map(|p| scope.read_to_string(p).ok())
        .collect();
    matches
        .iter()
        .copied()
        .filter(|i| {
            let Some(ws) = wrappers.get(i) else {
                return true;
            };
            ws.iter().all(|(path, guard)| {
                !dep_set.contains(path)
                    && guard
                        .as_deref()
                        .is_none_or(|g| !dep_texts.iter().any(|t| t.contains(g)))
            })
        })
        .collect()
}

pub(super) fn select_leading_prefix(
    units: &[Unit],
    indices: &[usize],
    dirs: &[PathBuf],
    angled: &[PathBuf],
    scope: &Scope,
) -> Option<PrefixMatch> {
    select_verbatim(units, indices, dirs, angled, scope)
        .or_else(|| select_recursive(units, indices, dirs, scope))
}
