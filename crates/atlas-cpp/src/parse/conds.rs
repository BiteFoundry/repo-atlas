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
    // whitespace or a comment since the last character kept: one space before the next one
    let mut gap = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let (len, kept) = if rest.starts_with("//") {
            (rest.find('\n').unwrap_or(rest.len()), false)
        } else if let Some(body) = rest.strip_prefix("/*") {
            (body.find("*/").map_or(rest.len(), |i| i + 4), false)
        } else if c == '"'
            || c == '\'' && (gap || !out.ends_with(|p: char| p.is_ascii_alphanumeric()))
        {
            // a digit separator (`1'000`) follows a digit
            (literal_end(rest, c), true)
        } else {
            (c.len_utf8(), true)
        };
        gap |= !kept;
        if kept {
            push_folded(&mut out, &rest[..len], &mut gap);
        }
        rest = &rest[len..];
    }
    out
}

/// Appends `s` to `out` with each run of whitespace one space, none first.
fn push_folded(out: &mut String, s: &str, gap: &mut bool) {
    for c in s.chars() {
        if c.is_whitespace() {
            *gap = true;
            continue;
        }
        if std::mem::take(gap) && !out.is_empty() {
            out.push(' ');
        }
        out.push(c);
    }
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

/// Whether the last word of the source from `a` to `b` is `else`: `a` is where the branch before
/// ends, or where it starts (`from`) when that end is not before `b` in its file.
fn says_else(scope: &Scope, from: Location, a: Location, b: Location) -> bool {
    let a = if a.file == b.file && a.offset <= b.offset {
        a
    } else {
        from
    };
    let Some(file) = a
        .file
        .filter(|f| Some(*f) == b.file && a.offset <= b.offset)
    else {
        return false;
    };
    with_file(scope.resolve_disk_path(&file.get_path()), |bytes| {
        let gap = bytes.get(a.offset as usize..b.offset as usize)?;
        Some(ends_with_else(&String::from_utf8_lossy(gap)))
    })
    .unwrap_or(false)
}

/// Whether the last token of `text`, past its comments, is the word `else`.
fn ends_with_else(text: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut last, mut rest) = (None, text);
    while let Some(c) = rest.chars().next() {
        let len = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if let Some(body) = rest.strip_prefix("/*") {
            body.find("*/").map_or(rest.len(), |i| i + 4)
        } else if c.is_whitespace() {
            c.len_utf8()
        } else if word(c) {
            let len = rest.find(|c| !word(c)).unwrap_or(rest.len());
            last = Some(&rest[..len]);
            len
        } else {
            last = None;
            let before = &text[..text.len() - rest.len()];
            // a digit separator (`1'000`) follows a digit
            if c == '"' || c == '\'' && !before.ends_with(|p: char| p.is_ascii_alphanumeric()) {
                literal_end(rest, c)
            } else {
                c.len_utf8()
            }
        };
        rest = &rest[len..];
    }
    last == Some("else")
}

/// A place in a macro's argument: written inside the invocation, expanded in the macro's body.
fn in_macro_argument(loc: SourceLocation) -> bool {
    let (file, expansion) = (loc.get_file_location(), loc.get_expansion_location());
    !same(file, expansion)
}

/// Whether `next`, the statement after `then`, is the `else` branch. None when a macro hides the
/// gap between them (including pre-LLVM 19 libclang collapsing both to one invocation location).
fn else_branch(then: &Entity, next: &Entity, scope: &Scope) -> Option<bool> {
    let r = then.get_range()?;
    let (a, z, b) = (r.get_start(), r.get_end(), next.get_range()?.get_start());
    let (af, bf) = (a.get_file_location(), b.get_file_location());
    let (asp, bsp) = (a.get_spelling_location(), b.get_spelling_location());
    // at the invocations, or inside one macro body that wrote both
    let spelled_apart = !same(asp, af) && !same(bsp, bf);
    if says_else(scope, af, z.get_file_location(), bf)
        || spelled_apart && says_else(scope, asp, z.get_spelling_location(), bsp)
    {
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

/// The guarded children of a branching node: `(then index, else index, condition)`.
pub(super) fn branch<'tu>(
    e: &Entity<'tu>,
    kids: &[Entity<'tu>],
    scope: &Scope,
) -> Option<(usize, Option<usize>, Entity<'tu>)> {
    match e.get_kind() {
        K::IfStmt => unpack_if(kids, scope).map(|(cond, then, other)| (then, other, cond)),
        K::ConditionalOperator if kids.len() == 3 => Some((1, Some(2), kids[0])),
        _ => None,
    }
}

/// The branches around the calls of one body. A guard's text is read from the source once a
/// call under it needs it.
#[derive(Default)]
pub(super) struct Frames<'tu>(Vec<Frame<'tu>>);

struct Frame<'tu> {
    /// the frame around this one
    up: Option<usize>,
    of: Of<'tu>,
    /// `Then`: the condition's text, once read (None inside: it has none); `Case`: the guard
    text: Option<Option<String>>,
}

#[derive(Clone, Copy)]
enum Of<'tu> {
    /// the first branch of a node, `[c]` for its condition
    Then(Entity<'tu>, Entity<'tu>),
    /// the second branch of the `Then` frame before it, `[!(c)]`
    Else,
    /// a `switch` case
    Case,
}

impl<'tu> Frames<'tu> {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    /// The frames of a branching `node`'s two branches inside `up`: the first one's, the second's
    /// after it.
    pub(super) fn branch(
        &mut self,
        up: Option<usize>,
        node: Entity<'tu>,
        cond: Entity<'tu>,
    ) -> usize {
        for of in [Of::Then(node, cond), Of::Else] {
            self.0.push(Frame { up, of, text: None });
        }
        self.0.len() - 2
    }

    /// The frame of a `switch` case inside `up`; None for a case without a guard.
    pub(super) fn case(&mut self, up: Option<usize>, guard: Option<String>) -> Option<usize> {
        let text = Some(Some(guard?));
        self.0.push(Frame {
            up,
            of: Of::Case,
            text,
        });
        Some(self.0.len() - 1)
    }

    /// The guards of frame `at` and those around it, outermost first.
    pub(super) fn guards(&mut self, mut at: Option<usize>, scope: &Scope) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(i) = at {
            out.extend(self.guard(i, scope));
            at = self.0[i].up;
        }
        out.reverse();
        out
    }

    fn guard(&mut self, i: usize, scope: &Scope) -> Option<String> {
        match self.0[i].of {
            Of::Then(..) => self.text(i, scope).map(|c| format!("[{c}]")),
            Of::Else => self.text(i - 1, scope).map(|c| format!("[!({c})]")),
            Of::Case => self.text(i, scope).map(str::to_owned),
        }
    }

    fn text(&mut self, i: usize, scope: &Scope) -> Option<&str> {
        let f = &mut self.0[i];
        if f.text.is_none()
            && let Of::Then(node, cond) = f.of
        {
            f.text = Some(text_of(&node, &cond, scope));
        }
        f.text.as_ref()?.as_deref()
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

#[cfg(test)]
mod tests {
    use super::{guards_at, settle_guards};
    use crate::indirect::tests::resolved_graph;
    use crate::parse::Tu;

    fn def<'a>(tu: &'a Tu, name: &str) -> &'a crate::parse::Def {
        tu.defs.iter().find(|d| d.name == name).expect("function")
    }

    /// The guards of each call `func` makes to `callee`.
    fn guards(tu: &Tu, func: &str, callee: &str) -> Vec<Vec<String>> {
        let at = format!("@F@{callee}#");
        let calls = def(tu, func).calls.iter();
        calls
            .filter(|c| c.usr.ends_with(&at))
            .map(|c| c.cond.clone())
            .collect()
    }

    fn clang_major() -> u32 {
        crate::libclang_version()
            .unwrap()
            .split_whitespace()
            .find_map(|w| {
                w.split('.')
                    .next()?
                    .parse::<u32>()
                    .ok()
                    .filter(|_| w.contains('.'))
            })
            .unwrap()
    }

    #[test]
    fn else_after_a_null_statement_a_comment_or_in_a_macro() {
        let src = "void g(); void h(); int k();
#define CHECK(c) if (c) g(); else h()
void null_then(int x) { if (x) ; else g(); }
void block_comment() { if (int v = k()) /* else */ g(); }
void line_comment() { if (int v = k()) // else
  g(); }
void in_macro(int x) { CHECK(x); }
";
        let (tu, _) = resolved_graph("else-branch", src);
        assert_eq!(guards(&tu, "null_then", "g"), [["[!(x)]"]]);
        for f in ["block_comment", "line_comment"] {
            let g = guards(&tu, f, "g");
            assert!(
                g.len() == 1 && g[0].len() == 1 && !g[0][0].starts_with("[!"),
                "{f}: {g:?}"
            );
        }
        // pre-LLVM 19 libclang collapses macro-body `Stmt` spelling locations onto the invocation
        if clang_major() >= 19 {
            assert_eq!(guards(&tu, "in_macro", "g"), [["[x]"]]);
            assert_eq!(guards(&tu, "in_macro", "h"), [["[!(x)]"]]);
        } else {
            let empty: [Vec<String>; 1] = [Vec::new()];
            assert_eq!(guards(&tu, "in_macro", "g"), empty);
            assert_eq!(guards(&tu, "in_macro", "h"), empty);
        }
    }

    #[test]
    fn an_unguarded_unit_clears_the_guard_of_another() {
        let src = |on: u8| {
            format!(
                "void (*hook)();\nvoid f(bool debug) {{\n#if {on}\n  if (debug)\n#endif\n  hook();\n}}\n"
            )
        };
        let (one, _) = resolved_graph("cond-at-1", &src(1));
        let (two, _) = resolved_graph("cond-at-0", &src(0));
        let (a, b) = (
            def(&one, "f").cond_at.clone(),
            def(&two, "f").cond_at.clone(),
        );
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0].1, ["[debug]"]);
        // the unguarded place stays, so the units share no guard there
        assert_eq!(b, [(a[0].0, Vec::new())]);
        let merged = settle_guards([a.clone(), b].concat());
        assert!(guards_at(&merged, a[0].0).is_empty());
    }
}
