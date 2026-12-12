use super::*;
use syn::visit;

/// A statement or arm body that is a call, under `?`, `.await`, `return` and parentheses. A
/// constructor (`Ok(…)`, `Self::Query(…)`) builds a value around its arguments: it is a call only
/// when one of them is (`Ok(run(x)?)`).
fn is_call(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Call(c) if is_constructor(&c.func) => c.args.iter().any(is_call),
        syn::Expr::Call(_) | syn::Expr::MethodCall(_) => true,
        syn::Expr::Try(t) => is_call(&t.expr),
        syn::Expr::Await(a) => is_call(&a.base),
        syn::Expr::Paren(p) => is_call(&p.expr),
        syn::Expr::Return(r) => r.expr.as_deref().is_some_and(is_call),
        _ => false,
    }
}

/// The call a statement's value hangs on when the statement is not a call itself: the scrutinee
/// of `match c.create(&req).await { Ok(d) => d, Err(e) => … }` and of
/// `if let Err(e) = c.assign(&key).await { … }` (the call whose error the statement handles).
fn scrutinee_call(e: &syn::Expr) -> Option<&syn::Expr> {
    match e {
        syn::Expr::Match(m) if is_call(&m.expr) => Some(&m.expr),
        syn::Expr::If(i) => match &*i.cond {
            syn::Expr::Let(l)
                if is_call(&l.expr)
                    && matches!(&*l.pat, syn::Pat::TupleStruct(t)
                        if t.path.segments.last().is_some_and(|s| s.ident == "Err")) =>
            {
                Some(&l.expr)
            }
            _ => None,
        },
        _ => None,
    }
}

/// `x`, `x.y`, `&x`, `x.f().g(…)?`: a name, or a method chain on one.
fn on_name(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Path(_) => true,
        syn::Expr::Field(f) => on_name(&f.base),
        syn::Expr::Reference(r) => on_name(&r.expr),
        syn::Expr::Paren(p) => on_name(&p.expr),
        syn::Expr::Try(t) => on_name(&t.expr),
        syn::Expr::MethodCall(m) => on_name(&m.receiver),
        _ => false,
    }
}

/// See [`ArmStmt::returns`].
fn returns_value(s: &syn::Stmt) -> bool {
    struct Returns(bool);
    impl<'ast> Visit<'ast> for Returns {
        fn visit_expr_return(&mut self, r: &'ast syn::ExprReturn) {
            let err = matches!(r.expr.as_deref(), Some(syn::Expr::Call(c))
                if matches!(&*c.func, syn::Expr::Path(p) if p.path.is_ident("Err")));
            if !err {
                self.0 = true;
            }
            visit::visit_expr_return(self, r);
        }
        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
        fn visit_expr_async(&mut self, _: &'ast syn::ExprAsync) {}
        fn visit_item(&mut self, _: &'ast syn::Item) {}
    }
    let mut v = Returns(false);
    v.visit_stmt(s);
    v.0
}

/// Where the names a call statement calls are written (see [`ArmStmt::heads`]).
fn call_heads(e: &syn::Expr, out: &mut Vec<Span>) {
    match e {
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func
                && let Some(s) = p.path.segments.last()
            {
                out.push(s.ident.span());
            }
            for a in &c.args {
                call_heads(a, out);
            }
        }
        syn::Expr::MethodCall(m) => {
            call_heads(&m.receiver, out);
            out.push(m.method.span());
            for a in &m.args {
                call_heads(a, out);
            }
        }
        syn::Expr::Try(t) => call_heads(&t.expr, out),
        syn::Expr::Await(a) => call_heads(&a.base, out),
        syn::Expr::Paren(p) => call_heads(&p.expr, out),
        syn::Expr::Reference(r) => call_heads(&r.expr, out),
        syn::Expr::Field(f) => call_heads(&f.base, out),
        syn::Expr::Return(r) => {
            if let Some(x) = &r.expr {
                call_heads(x, out);
            }
        }
        _ => {}
    }
}

/// The names a pattern binds (`x`, `ref mut y`, `v @ …`); a capitalized one is a constant.
pub(super) fn pat_names(p: &syn::Pat) -> Vec<String> {
    struct Names(Vec<String>);
    impl<'ast> Visit<'ast> for Names {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            let n = i.ident.to_string();
            if !n.starts_with(|c: char| c.is_ascii_uppercase()) {
                self.0.push(n);
            }
            visit::visit_pat_ident(self, i);
        }
    }
    let mut v = Names(Vec::new());
    v.visit_pat(p);
    v.0
}

/// Whether a pattern matches `None` (or `Option::None`).
pub(super) fn is_none_pat(p: &syn::Pat) -> bool {
    match p {
        syn::Pat::Ident(i) => i.subpat.is_none() && i.ident == "None",
        syn::Pat::Path(p) => {
            let segs = path_segments(&p.path);
            matches!(segs.as_slice(), [n] if n == "None")
                || matches!(segs.as_slice(), [.., o, n] if o == "Option" && n == "None")
        }
        syn::Pat::Reference(r) => is_none_pat(&r.pat),
        syn::Pat::Paren(p) => is_none_pat(&p.pat),
        syn::Pat::Or(o) => o.cases.iter().any(is_none_pat),
        _ => false,
    }
}

/// Whether a pattern wraps a value in `Some(…)` (or `Option::Some(…)`).
pub(super) fn is_some_pat(p: &syn::Pat) -> bool {
    match p {
        syn::Pat::TupleStruct(t) => {
            let segs = path_segments(&t.path);
            t.elems.len() == 1
                && (matches!(segs.as_slice(), [w] if w == "Some")
                    || matches!(segs.as_slice(), [.., o, s] if o == "Option" && s == "Some"))
        }
        syn::Pat::Reference(r) => is_some_pat(&r.pat),
        syn::Pat::Paren(p) => is_some_pat(&p.pat),
        syn::Pat::Ident(i) => i.subpat.as_ref().is_some_and(|(_, sub)| is_some_pat(sub)),
        syn::Pat::Or(o) => o.cases.iter().any(is_some_pat),
        _ => false,
    }
}

/// Every identifier in some code, with the names a format string reads (`format!("{n} {key:?}")`).
pub(super) fn idents(ts: TokenStream, out: &mut Vec<String>) {
    fn add(out: &mut Vec<String>, s: String) {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    for t in ts {
        match t {
            TokenTree::Group(g) => idents(g.stream(), out),
            TokenTree::Ident(i) => add(out, i.to_string()),
            TokenTree::Literal(l) => {
                let Some(s) = first_str(&TokenTree::Literal(l)) else {
                    continue;
                };
                for part in s.replace("{{", "").split('{').skip(1) {
                    let name: String = part
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty()
                        && !name.starts_with(|c: char| c.is_ascii_digit())
                        && part[name.len()..].starts_with(['}', ':'])
                    {
                        add(out, name);
                    }
                }
            }
            _ => {}
        }
    }
}

/// A path whose last segment is capitalized: a tuple struct or an enum variant.
fn is_constructor(f: &syn::Expr) -> bool {
    matches!(f, syn::Expr::Path(p) if p.path.segments.last().is_some_and(|s| {
        s.ident.to_string().starts_with(|c: char| c.is_ascii_uppercase())
    }))
}

/// Most alternatives kept for one pattern.
const ALTS_MAX: usize = 16;

/// Every pairing of one alternative from each part, the parts' paths joined in order.
fn product(parts: Vec<Vec<Vec<PatPath>>>) -> Vec<Vec<PatPath>> {
    let mut out: Vec<Vec<PatPath>> = vec![Vec::new()];
    for alts in parts {
        if alts.iter().all(Vec::is_empty) {
            continue;
        }
        let mut next = Vec::new();
        for a in &out {
            for b in &alts {
                if next.len() < ALTS_MAX {
                    next.push(a.iter().chain(b).cloned().collect());
                }
            }
        }
        out = next;
    }
    out
}

impl Walker<'_> {
    fn pat_path(&self, p: &syn::Path) -> PatPath {
        let mut segs = path_segments(p);
        // `Self::GenProto` inside `impl Command` names `Command::GenProto`
        if segs.len() > 1
            && segs[0] == "Self"
            && let Some(t) = self.self_types.last()
        {
            segs[0] = t.clone();
        }
        let at = p.segments.last().map_or(Pos { line: 0, col: 0 }, |s| {
            self.pos(s.ident.span().start())
        });
        PatPath { segs, at }
    }

    /// The paths a pattern names, one list per alternative (see [`Arm::alts`]). A pattern wrapped
    /// in `Some(…)` or `Ok(…)` gives the paths inside (`Some(Cmd::Gen)`, where the subcommand is
    /// optional).
    pub(super) fn pat_alts(&self, p: &syn::Pat) -> Vec<Vec<PatPath>> {
        let parts = |head: Option<PatPath>, inner: Vec<&syn::Pat>| {
            let mut parts = vec![vec![head.into_iter().collect()]];
            parts.extend(inner.into_iter().map(|p| self.pat_alts(p)));
            product(parts)
        };
        match p {
            syn::Pat::Path(p) => vec![vec![self.pat_path(&p.path)]],
            syn::Pat::TupleStruct(t) => {
                let head = self.pat_path(&t.path);
                if let ([w], 1) = (head.segs.as_slice(), t.elems.len())
                    && (w == "Some" || w == "Ok")
                {
                    return self.pat_alts(&t.elems[0]);
                }
                parts(Some(head), t.elems.iter().collect())
            }
            syn::Pat::Struct(s) => parts(
                Some(self.pat_path(&s.path)),
                s.fields.iter().map(|f| &*f.pat).collect(),
            ),
            syn::Pat::Tuple(t) => parts(None, t.elems.iter().collect()),
            syn::Pat::Reference(r) => self.pat_alts(&r.pat),
            syn::Pat::Paren(p) => self.pat_alts(&p.pat),
            syn::Pat::Ident(i) => match &i.subpat {
                Some((_, sub)) => self.pat_alts(sub),
                None => vec![Vec::new()],
            },
            syn::Pat::Or(o) => self.or_alts(o),
            _ => vec![Vec::new()],
        }
    }

    fn or_alts(&self, o: &syn::PatOr) -> Vec<Vec<PatPath>> {
        let mut out: Vec<Vec<PatPath>> = Vec::new();
        for c in &o.cases {
            for a in self.pat_alts(c) {
                if out.len() < ALTS_MAX {
                    out.push(a);
                }
            }
        }
        out
    }

    fn arm_local(
        l: &syn::Local,
        heads: &mut Vec<Span>,
        uses: &mut Vec<String>,
        shows: &mut bool,
    ) -> StmtKind {
        if let Some(init) = &l.init {
            if is_call(&init.expr) {
                call_heads(&init.expr, heads);
            } else if let Some(c) = scrutinee_call(&init.expr) {
                call_heads(c, heads);
            }
            *shows = init.diverge.is_none()
                && (matches!(&*init.expr, syn::Expr::Macro(_)) || on_name(&init.expr));
            idents(init.expr.to_token_stream(), uses);
            if let Some((_, e)) = &init.diverge {
                idents(e.to_token_stream(), uses);
            }
        }
        let names: Vec<String> = pat_names(&l.pat)
            .into_iter()
            .filter(|n| !n.starts_with('_'))
            .collect();
        if names.is_empty() {
            StmtKind::Dropped
        } else {
            StmtKind::Let(names)
        }
    }

    pub(super) fn arm_stmt(&self, s: &syn::Stmt, last: bool) -> ArmStmt {
        let mut heads = Vec::new();
        let mut uses = Vec::new();
        let mut shows = false;
        let kind = match s {
            syn::Stmt::Local(l) => Self::arm_local(l, &mut heads, &mut uses, &mut shows),
            syn::Stmt::Expr(e, semi) => {
                let value = matches!(e, syn::Expr::Return(_)) || (last && semi.is_none());
                if is_call(e) {
                    call_heads(e, &mut heads);
                } else if !value && let Some(c) = scrutinee_call(e) {
                    call_heads(c, &mut heads);
                }
                idents(e.to_token_stream(), &mut uses);
                if value {
                    StmtKind::Value
                } else {
                    StmtKind::Dropped
                }
            }
            syn::Stmt::Macro(m) => {
                idents(m.mac.tokens.clone(), &mut uses);
                StmtKind::Dropped
            }
            syn::Stmt::Item(_) => StmtKind::Dropped,
        };
        ArmStmt {
            range: self.range(s.span()),
            heads: heads.into_iter().map(|h| self.pos(h.start())).collect(),
            kind,
            uses,
            shows,
            returns: returns_value(s),
        }
    }

    pub(super) fn bind_pat_ident(&self, pat: &syn::Pat) -> Option<Pos> {
        match pat {
            syn::Pat::Ident(i) => Some(self.pos(i.ident.span().start())),
            syn::Pat::Type(t) => self.bind_pat_ident(&t.pat),
            syn::Pat::Reference(r) => self.bind_pat_ident(&r.pat),
            syn::Pat::Paren(p) => self.bind_pat_ident(&p.pat),
            syn::Pat::TupleStruct(ts) if ts.elems.len() == 1 => {
                self.bind_pat_ident(ts.elems.first()?)
            }
            _ => None,
        }
    }

    pub(super) fn bind_pat(&self, pat: &syn::Pat) -> Option<BindPat> {
        let positional = |elems: &syn::punctuated::Punctuated<syn::Pat, syn::Token![,]>,
                          variant: Option<Pos>| {
            elems
                .iter()
                .take_while(|p| !matches!(p, syn::Pat::Rest(_)))
                .enumerate()
                .filter_map(|(idx, p)| {
                    let projection = variant.map_or(BindProjection::Tuple(idx), |at| {
                        BindProjection::Variant(at, idx)
                    });
                    Some((projection, self.bind_pat(p)?))
                })
                .collect::<Vec<_>>()
        };
        match pat {
            syn::Pat::Type(t) => self.bind_pat(&t.pat),
            syn::Pat::Reference(r) => self.bind_pat(&r.pat),
            syn::Pat::Paren(p) => self.bind_pat(&p.pat),
            syn::Pat::Tuple(t) => Some(BindPat::Destructure(positional(&t.elems, None))),
            syn::Pat::TupleStruct(t) => {
                let at = self.pos(t.path.segments.last()?.ident.span().start());
                Some(BindPat::Destructure(positional(&t.elems, Some(at))))
            }
            syn::Pat::Struct(s) => Some(BindPat::Destructure(
                s.fields
                    .iter()
                    .filter_map(|f| {
                        let at = self.pos(f.member.span().start());
                        Some((BindProjection::Field(at), self.bind_pat(&f.pat)?))
                    })
                    .collect(),
            )),
            syn::Pat::Ident(i) => Some(BindPat::Single(self.pos(i.ident.span().start()))),
            _ => None,
        }
    }
}
