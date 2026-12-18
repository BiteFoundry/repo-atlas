use super::*;
use crate::parse::file_cache::with_file_id;

/// The tokens of an expression as written in the file. The range is rebuilt from file offsets:
/// clang lexes a range of macro locations from the macro's definition onward (thousands of
/// tokens for each expression that uses a macro in lz4).
pub(crate) fn tokens(e: &Entity) -> Vec<String> {
    let Some(r) = e.get_range() else {
        return Vec::new();
    };
    let (a, b) = (
        r.get_start().get_file_location(),
        r.get_end().get_file_location(),
    );
    match a.file {
        Some(f) if a.file == b.file && a.offset <= b.offset => {
            // Rebuilding a location in a header is slow (a scan of the unit's locations). When
            // lexing starts at the file location and stops at its end, the range reads the same.
            let s = r.get_start();
            let plain = clang::source::SourceRange::new(s, s)
                .tokenize()
                .first()
                .is_some_and(|t| t.get_location().get_file_location() == a);
            if plain {
                let toks = r.tokenize();
                let n = toks.len();
                let end = |i: usize| toks[i].get_range().get_end().get_file_location().offset;
                if n > 0 && end(n - 1) >= b.offset && (n == 1 || end(n - 2) < b.offset) {
                    return toks.iter().map(|t| t.get_spelling()).collect();
                }
            }
            clang::source::SourceRange::new(
                f.get_offset_location(a.offset),
                f.get_offset_location(b.offset),
            )
            .tokenize()
            .iter()
            .map(|t| t.get_spelling())
            .collect()
        }
        _ => Vec::new(),
    }
}

thread_local! {
    static FILE_BYTES: RefCell<HashMap<PathBuf, Option<Vec<u8>>>> = RefCell::default();
}

// A worker reuses its parser across units. In-process builds can edit the same files between jobs.
impl Drop for crate::parse::Parser {
    fn drop(&mut self) {
        clear_file_bytes();
    }
}

impl Drop for crate::parse::ParseSession<'_> {
    fn drop(&mut self) {
        clear_file_bytes();
    }
}

fn clear_file_bytes() {
    FILE_BYTES.with_borrow_mut(HashMap::clear);
    crate::parse::file_cache::clear_ids();
}

/// Operators longer than one character, longest first; the two unary ones are last.
const OPS: &[&str] = &[
    "<<=", ">>=", "<=>", "->*", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=",
    "&=", "|=", "^=", "<<", ">>", ".*", "++", "--",
];

/// `f` on the bytes of the file at `path`, read once per parser.
pub(crate) fn with_file<T>(path: PathBuf, f: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    FILE_BYTES.with_borrow_mut(|files| {
        let bytes = files
            .entry(path)
            .or_insert_with_key(|p| std::fs::read(p).ok());
        f(bytes.as_ref()?)
    })
}

fn operator(gap: &[u8]) -> Option<String> {
    // C splices physical lines before recognizing comments and operators.
    let joined;
    let mut gap = if gap.contains(&b'\\') {
        joined = gap
            .split_inclusive(|&c| c == b'\n')
            .flat_map(|line| {
                line.strip_suffix(b"\\\r\n")
                    .or_else(|| line.strip_suffix(b"\\\n"))
                    .unwrap_or(line)
            })
            .copied()
            .collect::<Vec<_>>();
        &joined
    } else {
        gap
    };
    loop {
        gap = gap.trim_ascii_start();
        if let Some(rest) = gap.strip_prefix(b")") {
            gap = rest;
        } else if let Some(rest) = gap.strip_prefix(b"//") {
            gap = &rest[rest.iter().position(|&c| c == b'\n' || c == b'\r')?..];
        } else if let Some(rest) = gap.strip_prefix(b"/*") {
            gap = &rest[rest.windows(2).position(|s| s == b"*/")? + 2..];
        } else {
            break;
        }
    }
    // Longest match first. Word tokens include C++ alternatives and macro names.
    let first = *gap.first()?;
    let len = if first.is_ascii_punctuation() && first != b'_' {
        OPS.iter()
            .find(|op| gap.starts_with(op.as_bytes()))
            .map_or(1, |op| op.len())
    } else {
        gap.iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
            .count()
    };
    (len > 0).then(|| String::from_utf8(gap[..len].to_vec()).unwrap())
}

/// The binary operator joining the operands, including inside a macro definition.
pub(crate) fn binop(e: &Entity) -> Option<String> {
    binop_kids(e, &e.get_children())
}

/// The operator that starts the bytes from `a` to `b` of one file.
fn operator_between(a: Location, b: Location) -> Option<String> {
    if a.file != b.file || a.offset >= b.offset {
        return None;
    }
    with_file_id(a.file?, |bytes| {
        operator(bytes.get(a.offset as usize..b.offset as usize)?)
    })
}

/// Operator of a binary expression using already-fetched `kids`.
/// Tries file-location gap, then spelling-location gap; handles `lhs <op> MACRO` where only
/// `rhs` is spelled in another file by checking the operator immediately after `lhs`.
pub(crate) fn binop_kids(e: &Entity, kids: &[Entity]) -> Option<String> {
    let lhs = kids.first()?;
    let rhs = kids.get(1)?;
    let (lr, rr) = (lhs.get_range()?, rhs.get_range()?);
    let a = lr.get_end().get_file_location();
    let b = rr.get_start().get_file_location();
    if let Some(op) = operator_between(a, b) {
        return Some(op);
    }
    let sa = lr.get_start().get_spelling_location();
    let sb = rr.get_start().get_spelling_location();
    if sa.file == sb.file
        && sa.offset < sb.offset
        && let Some(op) = with_file_id(sa.file?, |bytes| {
            let text = bytes
                .get(sa.offset as usize..sb.offset as usize)?
                .trim_ascii_end();
            let long = OPS.iter().find(|op| text.ends_with(op.as_bytes()));
            match long {
                Some(op) if !["++", "--"].contains(op) => Some(op.to_string()),
                _ => text
                    .last()
                    .filter(|c| b"=+-*/%&|^<>,".contains(c))
                    .map(|&c| char::from(c).to_string()),
            }
        })
    {
        return Some(op);
    }
    if sa.file == sb.file {
        if lr.get_start().get_file_location() != b {
            if a.offset > b.offset {
                return tokens(e).into_iter().nth(tokens(lhs).len());
            }
            return None;
        }
        return macro_body_operator(e);
    }

    // `lhs` and `rhs` live in different files (e.g. `p == NULL` inside a macro): read the
    // operator token immediately after `lhs` if it is a binary operator (not `,` or `)`).
    let se = lr.get_end().get_spelling_location();
    with_file_id(se.file?, |bytes| {
        let tail = bytes.get(se.offset as usize..)?;
        let op = operator(&tail[..tail.len().min(64)])?;
        (!matches!(op.as_str(), "," | ")" | ";" | "}" | "]")).then_some(op)
    })
}

fn macro_body_operator(e: &Entity) -> Option<String> {
    // File tokens spell the invocation. The original cursor range starts in the definition.
    use clang::token::TokenKind::{Identifier, Keyword, Literal};
    let mut at = e.get_range()?.get_start();
    let mut body = std::iter::from_fn(|| {
        let t = token_at(at)?;
        at = t.get_range().get_end();
        Some(t)
    })
    .peekable();
    body.next_if(|t| t.get_spelling() == "::");
    let first = body.next()?;
    if first.get_spelling() == "(" {
        let mut depth = 1;
        while depth > 0 {
            match body.next()?.get_spelling().as_str() {
                "(" => depth += 1,
                ")" => depth -= 1,
                "#" | ";" | "{" | "}" => return None,
                _ => {}
            }
        }
    } else if matches!(first.get_kind(), Identifier | Keyword | Literal) {
        while body.next_if(|t| t.get_spelling() == "::").is_some() {
            body.next().filter(|t| t.get_kind() == Identifier)?;
        }
    } else {
        return None;
    }
    let op = body.next()?.get_spelling();
    (OPS[..OPS.len() - 2].contains(&op.as_str()) || (op.len() == 1 && "=+-*/%&|^<>,".contains(&op)))
        .then_some(op)
}

/// Operator of a `UnaryOperator` using already-fetched `kids`.
pub(crate) fn unop_kids(e: &Entity, kids: &[Entity]) -> Option<String> {
    let (r, o) = (e.get_range()?, kids.first()?.get_range()?);
    let at = SourceLocation::get_file_location;
    operator_between(at(&r.get_start()), at(&o.get_start()))
        .or_else(|| operator_between(at(&o.get_end()), at(&r.get_end())))
        .or_else(|| {
            let sp = SourceLocation::get_spelling_location;
            operator_between(sp(&r.get_start()), sp(&o.get_start()))
                .or_else(|| {
                    if at(&r.get_start()) != at(&o.get_start()) {
                        return None;
                    }
                    token_at(r.get_start()).map(|t| t.get_spelling())
                })
                .filter(|op| ["++", "--", "&", "*", "!", "~", "+", "-"].contains(&op.as_str()))
        })
}

/// Lex one definition token without extending the range to the macro call.
fn token_at(at: SourceLocation) -> Option<clang::token::Token> {
    clang::source::SourceRange::new(at, at).tokenize().pop()
}

/// The byte spans of the template arguments written after a template's name (`<int, B, &B::f>`),
/// by position.
pub(super) fn template_args(name: &Entity) -> Option<Vec<(u32, u32)>> {
    let end = name.get_range()?.get_end().get_file_location();
    let path = end.file?.get_path();
    FILE_BYTES.with_borrow_mut(|files| {
        let bytes = files
            .entry(path)
            .or_insert_with_key(|p| std::fs::read(p).ok())
            .as_ref()?;
        let mut i = end.offset as usize;
        while bytes.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        if bytes[i] != b'<' {
            return None;
        }
        let (mut spans, mut start, mut angle, mut paren) = (Vec::new(), i + 1, 0, 0);
        for (j, &c) in bytes.iter().enumerate().skip(i + 1) {
            match c {
                b'(' | b'[' | b'{' => paren += 1,
                b')' | b']' | b'}' => paren -= 1,
                b'<' if paren == 0 => angle += 1,
                b'>' | b',' if paren == 0 && angle == 0 => {
                    spans.push((start as u32, j as u32));
                    if c == b'>' {
                        return Some(spans);
                    }
                    start = j + 1;
                }
                b'>' if paren == 0 => angle -= 1,
                _ => {}
            }
        }
        None
    })
}

/// The name a call is written with: the function, or what a dependent call names.
pub(super) fn callee_name(c: &Entity) -> Option<String> {
    if let Some(n) = c.get_reference().and_then(|r| r.get_name()) {
        return Some(n);
    }
    let first = *c.get_children().first()?;
    let s = strip(first);
    s.get_name()
        .or_else(|| s.get_reference().and_then(|r| r.get_name()))
        .or_else(|| {
            s.get_children()
                .into_iter()
                .find(|k| k.get_kind() == EntityKind::OverloadedDeclRef)
                .and_then(|k| k.get_name())
        })
        .or_else(|| dependent_member(c).map(|(n, _, _)| n))
}

/// The called expression as written (`(*fp)`, `h.on_event`), for the report.
pub(super) fn written(c: &Entity) -> String {
    let mut s = String::new();
    let all = tokens(c);
    let n = c
        .get_children()
        .first()
        .filter(|_| {
            c.get_reference()
                .is_none_or(|r| r.get_kind() != EntityKind::Constructor)
        })
        .map(|f| tokens(f).len())
        .filter(|&n| n > 0 && all.get(n).map(String::as_str) == Some("("))
        .unwrap_or_else(|| all.iter().take_while(|t| *t != "(").count());
    for w in all.iter().take(n.min(8)) {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        if word(s.chars().last()) && word(w.chars().next()) {
            s.push(' ');
        }
        s.push_str(w);
    }
    s
}

/// A field's name with its class (`Handler::on_event`).
pub(super) fn field_name(f: &Entity) -> String {
    let n = f.get_name().unwrap_or_default();
    let rec = f
        .get_semantic_parent()
        .map(|p| {
            p.get_name()
                .filter(|n| !n.is_empty())
                .or_else(|| p.get_type().and_then(|t| short_type(t)))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    if rec.is_empty() || rec.contains('(') {
        n
    } else {
        format!("{rec}::{n}")
    }
}

/// The call is written `callee(args)`: its first child is the called expression (not an operand
/// of an operator a template leaves unresolved, `a && b`).
pub(super) fn called_with_parens(c: &Entity) -> bool {
    let Some(first) = c.get_children().into_iter().next() else {
        return false;
    };
    let n = tokens(&first).len();
    n > 0 && tokens(c).get(n).map(String::as_str) == Some("(")
}

/// A type whose value is called as a function: a function pointer or reference, a member
/// function pointer, a standard function object (not a template parameter's object).
pub(super) fn callable(t: Type) -> bool {
    let c = t.get_canonical_type();
    match c.get_kind() {
        TypeKind::Pointer
        | TypeKind::LValueReference
        | TypeKind::RValueReference
        | TypeKind::MemberPointer => c.get_pointee_type().is_some_and(|p| {
            matches!(
                p.get_canonical_type().get_kind(),
                TypeKind::FunctionPrototype | TypeKind::FunctionNoPrototype
            ) || (c.get_kind() != TypeKind::MemberPointer && callable(p))
        }),
        TypeKind::FunctionPrototype | TypeKind::FunctionNoPrototype => true,
        TypeKind::Record | TypeKind::Elaborated => {
            std_class(t).is_some_and(|n| FN_OBJECTS.contains(&n.as_str()))
        }
        _ => false,
    }
}

/// A standard function object (`std::function`, a bind result): calling it calls what it holds.
pub(super) fn fn_object(e: Entity) -> bool {
    e.get_type()
        .and_then(std_class)
        .is_some_and(|n| FN_OBJECTS.contains(&n.as_str()))
}

/// The parts of a call: the method's object (when it has one) and the arguments.
pub(crate) fn call_parts<'tu>(c: &Entity<'tu>) -> (Option<Entity<'tu>>, Vec<Entity<'tu>>) {
    let kids = c.get_children();
    let args = c.get_arguments().unwrap_or_default();
    let r = c.get_reference();
    // `obj.method(…)`: the member expression names the method (an operator's first operand can be
    // a field: `done_ = f`)
    if let Some(first) = kids.first()
        && first.get_kind() == EntityKind::MemberRefExpr
        && first.get_reference().is_none_or(|m| {
            is_function(m.get_kind()) || m.get_kind() == EntityKind::OverloadedDeclRef
        })
    {
        let obj = first.get_children().into_iter().find(is_expr);
        return (obj, args);
    }

    // an operator written as one (`a = b`, `f(x)`, `v[i]`): the object is the first argument
    if let Some(r) = r
        && r.get_kind() == EntityKind::Method
        && r.get_name().is_some_and(|n| n.starts_with("operator"))
        && !args.is_empty()
    {
        return (Some(args[0]), args[1..].to_vec());
    }
    (None, args)
}

/// The elements of a pair or tuple made in place: `{a, b}`, `std::pair(a, b)`, `std::make_tuple(a, b)`.
pub(super) fn elements(e: Entity) -> Option<Vec<Entity>> {
    let c = strip(e);
    let r = c
        .get_reference()
        .filter(|_| c.get_kind() == EntityKind::CallExpr)?;
    let made = if r.get_kind() == EntityKind::Constructor {
        let class = r.get_semantic_parent()?;
        std_name(&origin(class)).filter(|_| !r.is_copy_constructor() && !r.is_move_constructor())
    } else {
        std_name(&r).and_then(|n| n.strip_prefix("make_").map(str::to_string))
    };
    matches!(made.as_deref(), Some("pair" | "tuple"))
        .then(|| c.get_arguments())
        .flatten()
}

/// The name of a dependent member call (`items_.push_back(x)` in a template) and its object.
pub(super) fn dependent_member<'tu>(
    c: &Entity<'tu>,
) -> Option<(String, Entity<'tu>, Vec<Entity<'tu>>)> {
    let kids = c.get_children();
    let first = kids.first()?;
    if first.get_kind() != EntityKind::MemberRefExpr
        || first.get_reference().is_some_and(|m| {
            !is_function(m.get_kind()) && m.get_kind() != EntityKind::OverloadedDeclRef
        })
    {
        return None;
    }
    let obj = first.get_children().into_iter().find(is_expr)?;
    let name = first
        .get_name()
        .or_else(|| first.get_reference().and_then(|r| r.get_name()))
        .or_else(|| tokens(first).last().cloned())?;
    Some((name, obj, kids[1..].to_vec()))
}

#[test]
fn operators_between_operands() {
    for op in "= == != <= >= && || <<= >>= += -= *= /= %= &= |= ^= << >> <=> ->* .* + - * / % < > & | ^ , and".split_whitespace() {
        assert_eq!(operator(op.as_bytes()).as_deref(), Some(op));
    }
    assert_eq!(operator(b") = ").as_deref(), Some("="));
    assert_eq!(operator(b" /* = */ == (").as_deref(), Some("=="));
    assert_eq!(operator(b" // =\r\n = ").as_deref(), Some("="));
    assert_eq!(operator(b"// =\\\n =\n =\\\r\n=").as_deref(), Some("=="));
}
