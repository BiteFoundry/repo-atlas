use crate::parse::At;
use crate::tables::{self};
use clang::{Entity, EntityKind, EvaluationResult};

// ---------------------------------------------------------------------------------------------
// the parse step

const COMPARE_FNS: [&str; 4] = ["strcmp", "strcasecmp", "_stricmp", "stricmp"];
const EXIT_FNS: [&str; 6] = ["exit", "_exit", "_Exit", "abort", "quick_exit", "errx"];

pub(super) fn pos(e: &Entity) -> At {
    e.get_location()
        .map(|l| l.get_expansion_location())
        .map_or(At { line: 0, col: 0 }, |l| At {
            line: l.line,
            col: l.column,
        })
}

pub(super) fn end_of(e: &Entity) -> At {
    e.get_range()
        .map(|r| r.get_end().get_expansion_location())
        .map_or(At { line: 0, col: 0 }, |l| At {
            line: l.line,
            col: l.column,
        })
}

pub(super) fn start_of(e: &Entity) -> At {
    e.get_range()
        .map(|r| r.get_start().get_expansion_location())
        .map_or(pos(e), |l| At {
            line: l.line,
            col: l.column,
        })
}

/// The range of an expression written in one place (not across a macro); none for a long or
/// split range, so that reading its tokens stays cheap.
fn short_range<'tu>(e: &Entity<'tu>) -> Option<clang::source::SourceRange<'tu>> {
    const LONGEST: u32 = 2000;
    let r = e.get_range()?;
    let (a, b) = (
        r.get_start().get_file_location(),
        r.get_end().get_file_location(),
    );
    let same = match (a.file, b.file) {
        (Some(x), Some(y)) => x.get_path() == y.get_path(),
        _ => false,
    };
    (same && b.offset >= a.offset && b.offset - a.offset <= LONGEST).then_some(r)
}

/// The tokens of [`short_range`] with their offsets.
fn tokens(e: &Entity) -> Vec<(u32, String)> {
    let Some(r) = short_range(e) else {
        return Vec::new();
    };
    r.tokenize()
        .into_iter()
        .map(|t| {
            (
                t.get_range().get_start().get_file_location().offset,
                t.get_spelling(),
            )
        })
        .collect()
}

/// The binary operator's spelling: the first operator token after its left side.
pub(super) fn op_of(e: &Entity) -> Option<String> {
    let kids = e.get_children();
    let lhs = kids.first()?;
    let lhs_end = lhs.get_range()?.get_end().get_file_location().offset;
    let ops = [
        "==", "!=", "&&", "||", "<", ">", "<=", ">=", "=", "+", "-", "*", "/", "%", "&", "|", "^",
        "<<", ">>",
    ];
    // Spell only the tokens after the left side: in a macro the range is lexed from its definition.
    let toks = short_range(e)?.tokenize();
    let i = toks.partition_point(|t| t.get_location().get_file_location().offset < lhs_end);
    toks[i..]
        .iter()
        .map(|t| t.get_spelling())
        .find(|s| ops.contains(&s.as_str()))
}

fn first_token(e: &Entity) -> Option<String> {
    tokens(e).into_iter().next().map(|(_, s)| s)
}

fn is_zero(e: &Entity) -> bool {
    let e = tables::strip(*e);
    e.get_kind() == EntityKind::IntegerLiteral
        && matches!(
            e.evaluate(),
            Some(EvaluationResult::SignedInteger(0) | EvaluationResult::UnsignedInteger(0))
        )
}

pub(super) fn int_value(e: &Entity) -> Option<i64> {
    match e.evaluate()? {
        EvaluationResult::SignedInteger(v) => Some(v),
        EvaluationResult::UnsignedInteger(v) => i64::try_from(v).ok(),
        _ => None,
    }
}

pub(super) fn called<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    (e.get_kind() == EntityKind::CallExpr)
        .then(|| e.get_reference())
        .flatten()
}

pub(super) fn name_of(e: &Entity) -> String {
    e.get_name().unwrap_or_default()
}

/// A method of `ns::class` (by the names of its parents).
pub(super) fn member_of(r: &Entity, ns: &str, class: &str) -> bool {
    let Some(p) = r.get_semantic_parent() else {
        return false;
    };
    p.get_name().as_deref() == Some(class)
        && p.get_semantic_parent()
            .and_then(|n| n.get_name())
            .as_deref()
            == Some(ns)
}

/// The object a member call is made on (`x` in `x.f()`, `x->f()`).
pub(super) fn receiver<'tu>(call: &Entity<'tu>) -> Option<Entity<'tu>> {
    let m = call.get_children().into_iter().next()?;
    let m = tables::strip(m);
    if m.get_kind() != EntityKind::MemberRefExpr {
        return None;
    }
    m.get_children().into_iter().next()
}

/// The arguments of a call (`get_arguments`, else the children after the callee).
pub(super) fn args_of<'tu>(call: &Entity<'tu>) -> Vec<Entity<'tu>> {
    call.get_arguments()
        .unwrap_or_else(|| call.get_children().into_iter().skip(1).collect())
}

/// What a value is, conversions taken off: implicit casts, a string made from a `char *`
/// (`std::string(x)`, `std::string_view{x}`), `x.c_str()`.
pub(super) fn unwrap(e: Entity<'_>) -> Entity<'_> {
    let mut e = tables::strip(e);
    for _ in 0..8 {
        let Some(r) = called(&e) else { break };
        let next = match r.get_kind() {
            EntityKind::Constructor => e.get_children().into_iter().next(),
            EntityKind::Method if matches!(name_of(&r).as_str(), "c_str" | "data") => receiver(&e),
            EntityKind::ConversionFunction => {
                receiver(&e).or_else(|| e.get_children().into_iter().next())
            }
            _ => None,
        };
        match next {
            Some(n) => e = tables::strip(n),
            None => break,
        }
    }
    e
}

/// The string of a literal, conversions taken off.
pub(super) fn literal(e: &Entity) -> Option<String> {
    tables::string_value(&unwrap(*e))
}

/// The other side of a whole-word comparison.
pub(super) enum Other<'tu> {
    Lit(String),
    /// a member (`t->name`, `kApplets[i].name`): a table's string when in a loop over a table
    Field(Entity<'tu>),
}

/// `a` and `b` compared: the word side and the other.
fn sides<'tu>(a: Entity<'tu>, b: Entity<'tu>) -> Option<(Entity<'tu>, Other<'tu>)> {
    if let Some(s) = literal(&a) {
        return Some((b, Other::Lit(s)));
    }
    if let Some(s) = literal(&b) {
        return Some((a, Other::Lit(s)));
    }
    let field = |e: &Entity| unwrap(*e).get_kind() == EntityKind::MemberRefExpr;
    if field(&a) {
        return Some((b, Other::Field(unwrap(a))));
    }
    if field(&b) {
        return Some((a, Other::Field(unwrap(b))));
    }
    None
}

/// `strcmp(a, b)` and the like: its two arguments. `strncmp(a, "x", n)` too when it compares the
/// whole word: `n` counts the literal's NUL (`sizeof("x")`), or `rest` (the other side of the
/// `&&`) checks that the word ends at `n`; a prefix (`"--file="`, `"no-"`) is not a word.
fn compare_call<'tu>(
    e: &Entity<'tu>,
    rest: Option<Entity<'tu>>,
) -> Option<(Entity<'tu>, Entity<'tu>)> {
    let e = tables::strip(*e);
    let r = called(&e)?;
    let name = name_of(&r);
    let a = args_of(&e);
    if COMPARE_FNS.contains(&name.as_str()) {
        return (a.len() == 2).then(|| (a[0], a[1]));
    }
    let ([x, y, n], "strncmp" | "strncasecmp") = (a.as_slice(), name.as_str()) else {
        return None;
    };
    let (word, lit) = match (literal(x), literal(y)) {
        (Some(s), _) => (*y, s),
        (_, Some(s)) => (*x, s),
        _ => return None,
    };
    let n = int_value(&tables::strip(*n)).or_else(|| int_value(n))?;
    let len = i64::try_from(lit.len()).ok()?;
    let whole = n > len || (n == len && rest.is_some_and(|c| ends_at(c, word, n)));
    whole.then_some((*x, *y))
}

/// `w[n] == '\0'`, `!w[n]` or `strlen(w) == n`: the word `w` ends at `n`.
fn ends_at(check: Entity, word: Entity, n: i64) -> bool {
    let spelled = |e: &Entity| tokens(e).into_iter().map(|t| t.1).collect::<Vec<_>>();
    let is_word = |e: &Entity| spelled(e) == spelled(&word);
    let value = |e: &Entity| int_value(&tables::strip(*e));
    let char_at_n = |e: &Entity| {
        let e = tables::strip(*e);
        let k = e.get_children();
        e.get_kind() == EntityKind::ArraySubscriptExpr
            && k.len() == 2
            && is_word(&k[0])
            && value(&k[1]) == Some(n)
    };
    let strlen = |e: &Entity| {
        let e = tables::strip(*e);
        called(&e).is_some_and(|r| name_of(&r) == "strlen")
            && args_of(&e).first().is_some_and(is_word)
    };
    let c = tables::strip(check);
    match (c.get_kind(), c.get_children().as_slice()) {
        (EntityKind::UnaryOperator, [x]) => first_token(&c).as_deref() == Some("!") && char_at_n(x),
        (EntityKind::BinaryOperator, [x, y]) if op_of(&c).as_deref() == Some("==") => {
            (char_at_n(x) && value(y) == Some(0)) || (strlen(x) && value(y) == Some(n))
        }
        _ => false,
    }
}

/// A comparison of a whole string: `strcmp(w, "x") == 0`, `!strcmp(w, "x")`, `w == "x"` on
/// `std::string` or `std::string_view`, `w.compare("x") == 0`.
fn comparison<'tu>(e: Entity<'tu>, rest: Option<Entity<'tu>>) -> Option<(Entity<'tu>, Other<'tu>)> {
    let e = tables::strip(e);
    match e.get_kind() {
        EntityKind::BinaryOperator => {
            // the shape first; the operator (from the tokens) only for what fits
            let k = e.get_children();
            if k.len() != 2 {
                return None;
            }
            let call = if is_zero(&k[1]) {
                k[0]
            } else if is_zero(&k[0]) {
                k[1]
            } else {
                return None;
            };
            let found = match compare_call(&call, rest) {
                Some((a, b)) => sides(a, b),
                None => {
                    let call = tables::strip(call);
                    let r = called(&call)?;
                    if name_of(&r) != "compare" || r.get_kind() != EntityKind::Method {
                        return None;
                    }
                    let a = args_of(&call);
                    let obj = receiver(&call)?;
                    (a.len() == 1).then(|| sides(obj, a[0])).flatten()
                }
            }?;
            (op_of(&e).as_deref() == Some("==")).then_some(found)
        }
        EntityKind::UnaryOperator => {
            let inner = e.get_children().into_iter().next()?;
            let (a, b) = compare_call(&inner, rest)?;
            let found = sides(a, b)?;
            (first_token(&e).as_deref() == Some("!")).then_some(found)
        }
        EntityKind::CallExpr => {
            let r = e.get_reference()?;
            if name_of(&r) != "operator==" {
                return None;
            }
            let k: Vec<Entity> = e
                .get_children()
                .into_iter()
                .filter(|c| {
                    let callee = tables::strip(*c)
                        .get_reference()
                        .is_some_and(|f| name_of(&f) == "operator==");
                    let t = if callee { Vec::new() } else { tokens(c) };
                    !callee && !(t.len() == 1 && t[0].1 == "==")
                })
                .collect();
            (k.len() == 2).then(|| sides(k[0], k[1])).flatten()
        }
        _ => None,
    }
}

/// The comparisons in a condition, through `&&`, `||` and parentheses.
/// `rest`: the other side of the operator around `cond` (an `&&` can bound a `strncmp`).
pub(super) fn comparisons<'tu>(
    cond: Entity<'tu>,
    rest: Option<Entity<'tu>>,
    out: &mut Vec<(Entity<'tu>, Other<'tu>)>,
) {
    let c = tables::strip(cond);
    if let Some(x) = comparison(c, rest) {
        out.push(x);
        return;
    }
    if c.get_kind() == EntityKind::BinaryOperator {
        let mut inner = Vec::new();
        if let [a, b] = c.get_children()[..] {
            comparisons(a, Some(b), &mut inner);
            comparisons(b, Some(a), &mut inner);
        }
        if !inner.is_empty() && matches!(op_of(&c).as_deref(), Some("&&" | "||")) {
            out.extend(inner);
        }
    }
}

/// A function declared not to return (C3-5): `__attribute__((noreturn))` shows in its type;
/// `[[noreturn]]` and `_Noreturn` are attributes of a declaration (written there, or as a macro
/// whose name says it, `NORETURN`); the C library's exits.
pub(super) fn is_noreturn(r: &Entity) -> bool {
    if EXIT_FNS.contains(&name_of(r).as_str()) {
        return true;
    }
    let decls = [Some(*r), Some(r.get_canonical_entity()), r.get_definition()];
    decls.into_iter().flatten().any(|d| {
        d.get_type()
            .is_some_and(|t| t.get_display_name().contains("noreturn"))
            || d.get_children().iter().any(|c| {
                c.get_kind() == EntityKind::UnexposedAttr
                    && tokens(c)
                        .iter()
                        .any(|(_, t)| t.to_ascii_lowercase().replace('_', "").contains("noreturn"))
            })
    })
}

/// Every way through `s` returns or exits.
pub(super) fn ends(s: &Entity) -> bool {
    match s.get_kind() {
        EntityKind::ReturnStmt => true,
        EntityKind::CompoundStmt => s
            .get_children()
            .iter()
            .rev()
            .find(|c| c.get_kind() != EntityKind::NullStmt)
            .is_some_and(ends),
        EntityKind::IfStmt => {
            let (_, then, other) = if_parts(s);
            match (then, other) {
                (Some(t), Some(o)) => ends(&t) && ends(&o),
                _ => false,
            }
        }
        _ => {
            let e = tables::strip(*s);
            e.get_kind() == EntityKind::ThrowExpr || called(&e).is_some_and(|r| is_noreturn(&r))
        }
    }
}

/// An `if`'s condition, body and `else` (the C++17 `if (init; cond)` form has more children).
pub(super) fn if_parts<'tu>(
    s: &Entity<'tu>,
) -> (
    Option<Entity<'tu>>,
    Option<Entity<'tu>>,
    Option<Entity<'tu>>,
) {
    let k = s.get_children();
    match k.len() {
        0 | 1 => (k.first().copied(), None, None),
        2 => (Some(k[0]), Some(k[1]), None),
        3 => (Some(k[0]), Some(k[1]), Some(k[2])),
        n => (Some(k[n - 3]), Some(k[n - 2]), Some(k[n - 1])),
    }
}

/// A condition that checks how many words there are: `argc >= 1`, `!args.empty()`.
pub(super) fn is_count_check(cond: &Entity, params: &[Entity]) -> bool {
    // the names first; the tokens only for a condition that reads a parameter or calls `empty`
    let mut named = false;
    cond.visit_children(|c, _| {
        let hit = match c.get_kind() {
            EntityKind::DeclRefExpr => c
                .get_reference()
                .is_some_and(|r| params.contains(&r) || r.get_name().as_deref() == Some("argc")),
            EntityKind::MemberRefExpr => {
                matches!(c.get_name().as_deref(), Some("empty" | "size"))
            }
            _ => false,
        };
        named |= hit;
        if hit {
            clang::EntityVisitResult::Break
        } else {
            clang::EntityVisitResult::Recurse
        }
    });
    if !named {
        return false;
    }
    let tokens: Vec<String> = tokens(cond).into_iter().map(|(_, s)| s).collect();
    if tokens.iter().any(|t| t == "empty" || t == "size") {
        return true;
    }
    let relational = tokens
        .iter()
        .any(|t| matches!(t.as_str(), "<" | ">" | "<=" | ">="));
    let names: Vec<String> = params.iter().filter_map(|p| p.get_name()).collect();
    relational && tokens.iter().any(|t| t == "argc" || names.contains(t))
}
