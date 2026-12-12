use super::*;

pub(super) fn peel_parens(mut e: &syn::Expr) -> &syn::Expr {
    loop {
        match e {
            syn::Expr::Paren(p) => e = &p.expr,
            syn::Expr::Group(g) => e = &g.expr,
            _ => return e,
        }
    }
}

pub(super) fn direct_closure_range(
    expr: &syn::Expr,
    range_of: &dyn Fn(Span) -> Range,
) -> Option<Range> {
    let mut cur = expr;
    loop {
        match cur {
            syn::Expr::Paren(p) => cur = &p.expr,
            syn::Expr::Group(g) => cur = &g.expr,
            syn::Expr::Reference(r) => cur = &r.expr,
            syn::Expr::Closure(c) => return Some(range_of(c.span())),
            _ => return None,
        }
    }
}

/// The type an expression names, for guessing what goes into a channel.
pub(super) fn named_type(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Struct(s) => {
            let segs = path_segments(&s.path);
            if segs.len() >= 2
                && starts_uppercase(&segs[segs.len() - 2])
                && segs[segs.len() - 2] != "Self"
            {
                Some(segs[segs.len() - 2].clone())
            } else {
                segs.last().cloned()
            }
        }
        syn::Expr::Call(c) => match &*c.func {
            syn::Expr::Path(p) => constructor_type(&p.path),
            _ => None,
        },
        syn::Expr::Path(p) => {
            let segs = path_segments(&p.path);
            (segs.len() >= 2)
                .then(|| segs[segs.len() - 2].clone())
                .filter(|s| starts_uppercase(s))
        }
        syn::Expr::Reference(r) => named_type(&r.expr),
        syn::Expr::Paren(p) => named_type(&p.expr),
        _ => None,
    }
}

fn starts_uppercase(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_uppercase)
}

fn constructor_type(path: &syn::Path) -> Option<String> {
    let segs = path_segments(path);
    match segs.len() {
        0 => None,
        1 => segs.first().filter(|s| starts_uppercase(s)).cloned(),
        n => segs.get(n - 2).filter(|s| starts_uppercase(s)).cloned(),
    }
}

impl Walker<'_> {
    pub(super) fn shape(&self, e: &syn::Expr) -> Shape {
        match e {
            syn::Expr::Path(p) if p.qself.is_none() => self.path_shape(&p.path),
            syn::Expr::Field(f) => {
                let at = match &f.member {
                    syn::Member::Named(i) => self.pos(i.span().start()),
                    syn::Member::Unnamed(i) => self.pos(i.span.start()),
                };
                Shape::Field(Box::new(self.shape(&f.base)), at)
            }
            syn::Expr::Reference(r) => Shape::Ref(Box::new(self.shape(&r.expr))),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                Shape::Deref(Box::new(self.shape(&u.expr)))
            }
            syn::Expr::Paren(p) => self.shape(&p.expr),
            syn::Expr::Group(g) => self.shape(&g.expr),
            syn::Expr::Try(t) => Shape::Try(Box::new(self.shape(&t.expr))),
            syn::Expr::Await(a) => self.shape(&a.base),
            _ => self.value_shape(e),
        }
    }

    fn path_shape(&self, path: &syn::Path) -> Shape {
        let last = path.segments.last();
        match (path.segments.len(), last) {
            (1, Some(s)) if s.arguments.is_none() => Shape::Local(self.pos(s.ident.span().start())),
            (_, Some(s)) => Shape::Named(self.pos(s.ident.span().start())),
            _ => Shape::Other,
        }
    }

    fn value_shape(&self, e: &syn::Expr) -> Shape {
        match e {
            syn::Expr::Block(b) if b.label.is_none() => self.block_shape(&b.block),
            syn::Expr::Return(_) | syn::Expr::Continue(_) => Shape::Alternatives(Vec::new()),
            syn::Expr::Match(m) => {
                Shape::Alternatives(m.arms.iter().map(|arm| self.shape(&arm.body)).collect())
            }
            syn::Expr::Struct(s) if s.qself.is_none() => {
                s.path.segments.last().map_or(Shape::Other, |l| {
                    Shape::Named(self.pos(l.ident.span().start()))
                })
            }
            syn::Expr::Call(c) => self.call_shape(c),
            syn::Expr::MethodCall(m) => Shape::MethodCall(
                Box::new(self.shape(&m.receiver)),
                m.method.to_string(),
                self.pos(m.method.span().start()),
            ),
            syn::Expr::Cast(c) => {
                Shape::Cast(Box::new(self.shape(&c.expr)), Box::new(self.ty(&c.ty)))
            }
            syn::Expr::Tuple(t) => Shape::Tuple(t.elems.iter().map(|x| self.shape(x)).collect()),
            syn::Expr::Closure(c) => Shape::Closure(self.pos(c.span().start())),
            _ => Shape::Other,
        }
    }

    fn block_shape(&self, b: &syn::Block) -> Shape {
        match b.stmts.last() {
            Some(syn::Stmt::Expr(inner, None)) => self.shape(inner),
            Some(syn::Stmt::Expr(syn::Expr::Return(_) | syn::Expr::Continue(_), _)) => {
                Shape::Alternatives(Vec::new())
            }
            _ => Shape::Other,
        }
    }

    fn call_shape(&self, c: &syn::ExprCall) -> Shape {
        match &*c.func {
            syn::Expr::Path(p) => p.path.segments.last().map_or(Shape::Other, |l| {
                Shape::CallPath(
                    self.pos(l.ident.span().start()),
                    c.args.first().map(|a| Box::new(self.shape(a))),
                )
            }),
            _ => Shape::Other,
        }
    }

    pub(super) fn record_block_tail(&mut self, block: &syn::Block) {
        self.record_return_tails(block);
        if let Some(syn::Stmt::Expr(expr, None)) = block.stmts.last()
            && !matches!(expr, syn::Expr::Return(_))
        {
            let at = self.pos(expr.span().start());
            let ce = self.callable_expr(expr);
            if ce != CallableExpr::Other {
                self.out.callable.returns.push((at, ce));
            }
        }
    }

    fn record_return_tails(&mut self, block: &syn::Block) {
        let mut tails = block.stmts.iter().rev();
        let Some(syn::Stmt::Expr(last, None)) = tails.next() else {
            return;
        };
        self.record_return_shapes(last);
        if matches!(last, syn::Expr::Block(b) if !cfg::from_syn_attrs(&b.attrs).is_empty()) {
            for stmt in tails {
                let syn::Stmt::Expr(expr @ syn::Expr::Block(b), None) = stmt else {
                    break;
                };
                if cfg::from_syn_attrs(&b.attrs).is_empty() {
                    break;
                }
                self.record_return_shapes(expr);
            }
        }
    }

    pub(super) fn record_return_shapes(&mut self, expr: &syn::Expr) {
        match peel_parens(expr) {
            syn::Expr::Return(_) => {}
            syn::Expr::Block(b) if b.label.is_none() => self.record_return_tails(&b.block),
            syn::Expr::If(i) if i.else_branch.is_some() => {
                self.record_return_tails(&i.then_branch);
                if let Some((_, branch)) = &i.else_branch {
                    self.record_return_shapes(branch);
                }
            }
            syn::Expr::Match(m) => {
                for arm in &m.arms {
                    self.record_return_shapes(&arm.body);
                }
            }
            _ => self
                .out
                .returns
                .push((self.pos(expr.span().start()), self.shape(expr))),
        }
    }
}
