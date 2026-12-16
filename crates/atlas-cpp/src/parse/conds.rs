//! The static branch guards around a call, as the source writes them: `[c]` in an `if`'s or a
//! `?:`'s first branch, `[!(c)]` in its second, `[x == A]` in a `switch` case. A call's
//! guards run from the outermost to the innermost.
use super::{At, Scope};
use crate::indirect::with_file;
use clang::source::{Location, SourceLocation};
use clang::{Entity, EntityKind as K};

/// Keeps the guards of `a` that `b` has too: what two calls of one place share.
pub(crate) fn intersect_guards(a: &mut Vec<String>, b: &[String]) {
    a.retain(|g| b.contains(g));
}

/// `[outer] && [inner]`, or none for an unguarded call.
pub(crate) fn join_guards(g: &[String]) -> Option<String> {
    (!g.is_empty()).then(|| g.join(" && "))
}

/// Sorts `(place, guards)` by place and keeps one per place, guarded by what all there share.
pub(crate) fn settle_guards(mut v: Vec<(At, Vec<String>)>) -> Vec<(At, Vec<String>)> {
    v.sort_by_key(|(at, _)| *at);
    v.dedup_by(|(at, g), (kept_at, kept)| {
        let same = at == kept_at;
        if same {
            intersect_guards(kept, g);
        }
        same
    });
    v
}

/// The guards of the place `at` in a function's `Def::cond_at`.
pub(crate) fn guards_at(cond_at: &[(At, Vec<String>)], at: At) -> Vec<String> {
    cond_at
        .binary_search_by_key(&at, |(a, _)| *a)
        .map(|i| cond_at[i].1.clone())
        .unwrap_or_default()
}

/// Where the literal at the start of `s` ends, after its closing `quote`.
fn literal_end(s: &str, quote: char) -> usize {
    let mut escaped = false;
    for (i, c) in s.char_indices().skip(1) {
        if c == quote && !escaped {
            return i + 1;
        }
        escaped = c == '\\' && !escaped;
    }
    s.len()
}

/// `text` without its comments, each run of whitespace one space.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let len = if rest.starts_with("//") {
            out.push(' ');
            rest.find('\n').unwrap_or(rest.len())
        } else if let Some(body) = rest.strip_prefix("/*") {
            out.push(' ');
            body.find("*/").map_or(rest.len(), |i| i + 4)
        } else if c == '"' || c == '\'' && !out.ends_with(|p: char| p.is_ascii_alphanumeric()) {
            // a digit separator (`1'000`) follows a digit
            let end = literal_end(rest, c);
            out.push_str(&rest[..end]);
            end
        } else {
            out.push(c);
            c.len_utf8()
        };
        rest = &rest[len..];
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The source text from `a` to `b` on one line, when both are in one file in that order.
fn text_between(scope: &Scope, a: Location, b: Location) -> Option<String> {
    let file = a.file?;
    if b.file? != file || a.offset > b.offset {
        return None;
    }
    let path = scope.resolve_disk_path(&file.get_path());
    with_file(path, |bytes| {
        let raw = bytes.get(a.offset as usize..b.offset as usize)?;
        Some(one_line(&String::from_utf8_lossy(raw)))
    })
}

/// Where a place is: in the source as written, in a macro's argument, in a macro's body.
fn place(l: SourceLocation) -> (Location, Location, Location) {
    (
        l.get_spelling_location(),
        l.get_file_location(),
        l.get_expansion_location(),
    )
}

fn same(a: Location, b: Location) -> bool {
    (a.file, a.offset) == (b.file, b.offset)
}

/// Whether `start..end` collapses onto `node`'s own macro invocation (pre-LLVM 19 libclang maps
/// macro-body statement spelling locations onto the invocation's file location).
fn spans_macro_node(node: &Entity, start: Location, end: Location) -> bool {
    let Some(nr) = node.get_range() else {
        return false;
    };
    let n_s = nr.get_start().get_file_location();
    let n_e = nr.get_end().get_file_location();
    same(n_s, start) && (node.get_kind() != K::ConditionalOperator || same(n_e, end))
}

/// The source of `e`, a part of `node`, on one line without comments: as written, inside one
/// macro argument, or from the name of the macro it opens with (`unlikely(x > 0)`). None when a
/// macro's body writes it, or it ends inside a macro argument.
pub(super) fn text_of(node: &Entity, e: &Entity, scope: &Scope) -> Option<String> {
    let r = e.get_range()?;
    let ((s_sp, s_file, s_ex), (t_sp, t_file, t_ex)) = (place(r.get_start()), place(r.get_end()));
    if spans_macro_node(node, s_file, t_file) {
        return None;
    }
    let (s_plain, t_plain) = (same(s_sp, s_ex), same(t_sp, t_ex));
    let in_one_arg = !s_plain && !t_plain && same(s_sp, s_file) && same(s_ex, t_ex);
    let from = if (s_plain && t_plain) || in_one_arg {
        s_sp
    } else if t_plain && !s_plain && !spans_macro_node(node, s_ex, t_file) {
        s_ex
    } else {
        return None;
    };
    let text = text_between(scope, from, t_sp)?;
    (!text.is_empty()).then_some(text)
}

/// Whether the source from `a` to `b` ends with the word `else`.
fn says_else(scope: &Scope, a: Location, b: Location) -> bool {
    text_between(scope, a, b).is_some_and(|t| {
        t.strip_suffix("else")
            .is_some_and(|head| !head.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
    })
}

/// A place in a macro's argument: written inside the invocation, expanded in the macro's body.
fn in_macro_argument(loc: SourceLocation) -> bool {
    let (file, expansion) = (loc.get_file_location(), loc.get_expansion_location());
    !same(file, expansion)
}

/// Whether `next`, the statement after `then`, is the `else` branch. None when a macro hides the
/// gap between them (including pre-LLVM 19 libclang collapsing both to one invocation location).
fn else_branch(then: &Entity, next: &Entity, scope: &Scope) -> Option<bool> {
    let (a, b) = (then.get_range()?.get_start(), next.get_range()?.get_start());
    let (af, bf) = (a.get_file_location(), b.get_file_location());
    let (asp, bsp) = (a.get_spelling_location(), b.get_spelling_location());
    // at the invocations, or inside one macro body that wrote both
    let spelled_apart = !same(asp, af) && !same(bsp, bf);
    if says_else(scope, af, bf) || spelled_apart && says_else(scope, asp, bsp) {
        return Some(true);
    }
    let ordered =
        |x: Location, y: Location| x.file.is_some() && x.file == y.file && x.offset < y.offset;
    let visible = spelled_apart && ordered(asp, bsp)
        || !in_macro_argument(a) && !in_macro_argument(b) && ordered(af, bf);
    visible.then_some(false)
}

/// An `if`'s condition, `then` branch and `else` branch (by child index). clang puts the
/// condition's variable first (`if (int i = f(); auto x = g())` → `x`, `i`, `x`'s use, …).
fn unpack_if<'tu>(
    kids: &[Entity<'tu>],
    scope: &Scope,
) -> Option<(Entity<'tu>, usize, Option<usize>)> {
    let n = kids.len();
    let has_else = match n {
        0 | 1 => return None,
        2 => false,
        // the init statement, the variable, its use, `then` and `else`
        5 => true,
        _ => else_branch(&kids[n - 2], &kids[n - 1], scope)?,
    };
    let then = n - 1 - usize::from(has_else);
    let cond = (kids[..then].iter())
        .find(|k| k.get_kind() == K::VarDecl)
        .copied()
        .unwrap_or(kids[then - 1]);
    Some((cond, then, has_else.then_some(then + 1)))
}

/// The guarded children of a branching node: `(then index, else index, condition text)`.
pub(super) fn branch(
    e: &Entity,
    kids: &[Entity],
    scope: &Scope,
) -> Option<(usize, Option<usize>, String)> {
    let (cond, then, other) = match e.get_kind() {
        K::IfStmt => unpack_if(kids, scope)?,
        K::ConditionalOperator if kids.len() == 3 => (kids[0], 1, Some(2)),
        _ => return None,
    };
    Some((then, other, text_of(e, &cond, scope)?))
}

/// The guard on child `i` of a node whose [`branch`] is `b`.
pub(super) fn guard_of(b: &Option<(usize, Option<usize>, String)>, i: usize) -> Option<String> {
    let (then, other, cond) = b.as_ref()?;
    if i == *then {
        Some(format!("[{cond}]"))
    } else {
        (Some(i) == *other).then(|| format!("[!({cond})]"))
    }
}

/// A `case`'s or `default`'s label: `A`, a GNU range `A..B`, `default`.
pub(super) fn label(stmt: &Entity, values: &[Entity], scope: &Scope) -> Option<String> {
    match values {
        [] if stmt.get_kind() == K::DefaultStmt => Some("default".into()),
        [v] => text_of(stmt, v, scope),
        [lo, hi] => Some(format!(
            "{}..{}",
            text_of(stmt, lo, scope)?,
            text_of(stmt, hi, scope)?
        )),
        _ => None,
    }
}

/// The guard of a `switch` on `subject` in the case whose labels are `labels`.
pub(super) fn case_guard(subject: Option<&str>, labels: Option<&[String]>) -> Option<String> {
    match (subject?, labels?) {
        (_, []) => None,
        (s, [one]) if one == "default" => Some(format!("[{s}: default]")),
        (s, [one]) => Some(format!("[{s} == {one}]")),
        (s, many) => Some(format!("[{s} in {{{}}}]", many.join(", "))),
    }
}
