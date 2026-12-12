use super::*;

/// A closure expression recorded for callable execution analysis.
#[derive(Debug, Clone)]
pub struct ClosureInfo {
    /// Start position of the closure expression (`e.span().start()`).
    pub at: Pos,
    /// Full span of the closure expression.
    pub range: Range,
    /// Span of the closure body expression.
    pub body: Range,
    /// Binding positions for simple parameters, in argument order.
    pub params: Vec<Option<Pos>>,
}

/// Expression form relevant to tracking callable values (function items, function pointers,
/// closures) within a function body.
#[derive(Debug, Clone, PartialEq)]
pub enum CallableExpr {
    /// Single-segment identifier path (`f`, `invoked`, `check`).
    Local(Pos),
    /// Multi-segment or turbofish path (`Type::method`, `mod::func`, `func::<T>`).
    Path(Pos),
    /// Closure expression identified by its start position ([`ClosureInfo::at`]).
    Closure(Pos),
    /// Call expression whose return value may forward a callable (`black_box(f)`, `Some(f)`,
    /// `Box::new(c)`, `pass_only(c)`).
    Call { at: Pos, args: Vec<CallableExpr> },
    /// Method call whose return value may forward a callable (`x.clone()`, `x.as_ref()`,
    /// `x.unwrap()`).
    MethodCall {
        recv: Box<CallableExpr>,
        name: String,
        at: Pos,
    },
    /// Struct literal with fields holding callable-relevant expressions.
    Struct(Vec<(String, CallableExpr)>),
    /// Struct field read (`s.cb`, `self.handler`): `(base, field_name, field_at)`.
    Field(Box<CallableExpr>, String, Pos),
    /// Indexing into an array/slice/vec (`handlers[i]`).
    Index(Box<CallableExpr>),
    /// Tuple expression (`(a, b)`).
    Tuple(Vec<CallableExpr>),
    /// Collection or branch producing any of several candidate callables (`[a, b]`,
    /// `if c { a } else { b }`, `match x { ... }`).
    AnyOf(Vec<CallableExpr>),
    /// Expression that does not directly produce a tracked callable value.
    Other,
}

/// Local variable binding of a callable-relevant expression (`let`, `if let`, `while let`,
/// `for`, `match` arm, assignment).
#[derive(Debug, Clone)]
pub struct CallableBind {
    pub pat: BindPat,
    pub init: CallableExpr,
}

/// A call expression `callee(args)` whose callee is NOT a simple `Expr::Path` (already in
/// `Syntax::calls`), e.g. `(|| body())()`, `black_box(f)()`, `(*f)()`, `(s.cb)()`, `arr[0]()`.
#[derive(Debug, Clone)]
pub struct IndirectCall {
    /// Position of the call expression (`e.span().start()`).
    pub at: Pos,
    pub callee: CallableExpr,
}

/// A call site's receiver and arguments in [`CallableExpr`] form.
#[derive(Debug, Clone)]
pub struct CallArgs {
    pub at: Pos,
    pub method: bool,
    pub recv: Option<CallableExpr>,
    pub args: Vec<(usize, CallableExpr)>,
}

/// A field assignment (`s.cb = f`) within a function body.
#[derive(Debug, Clone)]
pub struct CallableFieldAssign {
    pub base_at: Pos,
    pub field_at: Pos,
    pub field: String,
    pub value: CallableExpr,
}

/// A struct-literal field initializer (`Deps { make_meter: Some(Box::new(|..| ..)) }`).
#[derive(Debug, Clone)]
pub struct CallableFieldWrite {
    pub field_at: Pos,
    pub value: CallableExpr,
}

/// A closure found inside a macro invocation token stream.
#[derive(Debug, Clone)]
pub struct MacroClosure {
    pub range: Range,
    /// Position of the enclosing call identifier if the closure is passed as a call argument
    /// (e.g. `cli.from.map(|l| l.tag())` inside `log::info!`).
    pub arg_of: Option<Pos>,
    /// True if the closure is immediately invoked inside the macro (e.g. `(|| f())()`).
    pub immediately_called: bool,
}

#[derive(Debug, Default)]
pub struct CallableSyntax {
    pub closures: Vec<ClosureInfo>,
    pub binds: Vec<CallableBind>,
    pub indirect_calls: Vec<IndirectCall>,
    pub call_args: Vec<CallArgs>,
    pub field_assigns: Vec<CallableFieldAssign>,
    pub field_writes: Vec<CallableFieldWrite>,
    pub returns: Vec<(Pos, CallableExpr)>,
    /// Direct call heads (`ident(...)` / `ident::<...>(...)`) found inside macro invocations.
    pub macro_call_heads: Vec<Pos>,
    /// Operator token start positions (`!`, `-`, `*`, `+`, `==`, `+=`, …) from `Expr::Unary` and
    /// `Expr::Binary`, matched strictly on the token start (ignoring surrounding whitespace).
    pub operator_calls: Vec<Pos>,
    /// `(callee_pos, arg_pos)` for bare function/path arguments passed to a call inside a macro
    /// (e.g. `assert!(items.iter().any(check))`).
    pub macro_callback_refs: Vec<(Pos, Pos)>,
    /// Closures found inside macro invocations.
    pub macro_closures: Vec<MacroClosure>,
    /// Outermost method-call position of an expression whose value is discarded:
    /// `None` for `;`-terminated expression statements and `let _ = …;`, or `Some(ident_pos)`
    /// for `let x = …;` (discarded when `x` is never referenced after definition).
    pub discarded_method_roots: Vec<(Pos, Option<Pos>)>,
    /// `(arg_pos, bind_pos)`: a bare identifier call argument naming a `let name = |…| …;`
    /// closure bound earlier in an enclosing block of the same function, sorted.
    pub local_closure_args: Vec<(Pos, Pos)>,
}

impl CallableSyntax {
    pub(super) fn shrink(&mut self) {
        let Self {
            closures,
            binds,
            indirect_calls,
            call_args,
            field_assigns,
            field_writes,
            returns,
            macro_call_heads,
            operator_calls,
            macro_callback_refs,
            macro_closures,
            discarded_method_roots,
            local_closure_args,
        } = self;
        closures.shrink_to_fit();
        binds.shrink_to_fit();
        indirect_calls.shrink_to_fit();
        call_args.shrink_to_fit();
        field_assigns.shrink_to_fit();
        field_writes.shrink_to_fit();
        returns.shrink_to_fit();
        macro_call_heads.shrink_to_fit();
        operator_calls.shrink_to_fit();
        macro_callback_refs.shrink_to_fit();
        macro_closures.shrink_to_fit();
        discarded_method_roots.shrink_to_fit();
        local_closure_args.shrink_to_fit();
    }
}

impl Walker<'_> {
    pub(super) fn callable_expr(&self, e: &syn::Expr) -> CallableExpr {
        match e {
            syn::Expr::Path(p) => self.callable_path(p),
            syn::Expr::Closure(c) => CallableExpr::Closure(self.pos(c.span().start())),
            syn::Expr::Paren(p) => self.callable_expr(&p.expr),
            syn::Expr::Group(g) => self.callable_expr(&g.expr),
            syn::Expr::Reference(r) => self.callable_expr(&r.expr),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                self.callable_expr(&u.expr)
            }
            syn::Expr::Try(t) => self.callable_expr(&t.expr),
            syn::Expr::Await(a) => self.callable_expr(&a.base),
            syn::Expr::Cast(c) => self.callable_expr(&c.expr),
            syn::Expr::Unsafe(u) => self.callable_tail(&u.block),
            syn::Expr::Block(b) => self.callable_tail(&b.block),
            _ => self.callable_value(e),
        }
    }

    fn callable_path(&self, p: &syn::ExprPath) -> CallableExpr {
        if p.qself.is_none() && p.path.segments.len() == 1 && p.path.segments[0].arguments.is_none()
        {
            CallableExpr::Local(self.pos(p.path.segments[0].ident.span().start()))
        } else if let Some(last) = p.path.segments.last() {
            CallableExpr::Path(self.pos(last.ident.span().start()))
        } else {
            CallableExpr::Other
        }
    }

    fn callable_tail(&self, b: &syn::Block) -> CallableExpr {
        match b.stmts.last() {
            Some(syn::Stmt::Expr(inner, None)) => self.callable_expr(inner),
            _ => CallableExpr::Other,
        }
    }

    fn callable_value(&self, e: &syn::Expr) -> CallableExpr {
        match e {
            syn::Expr::Call(c) => self.callable_call(c),
            syn::Expr::MethodCall(m) => {
                let recv = self.callable_expr(&m.receiver);
                if recv == CallableExpr::Other {
                    CallableExpr::Other
                } else {
                    CallableExpr::MethodCall {
                        recv: Box::new(recv),
                        name: m.method.to_string(),
                        at: self.pos(m.method.span().start()),
                    }
                }
            }
            syn::Expr::Struct(s) => self.callable_struct(s),
            syn::Expr::Field(f) => self.callable_field(f),
            syn::Expr::Index(ix) if !matches!(&*ix.index, syn::Expr::Range(_)) => {
                let base = self.callable_expr(&ix.expr);
                if base == CallableExpr::Other {
                    CallableExpr::Other
                } else {
                    CallableExpr::Index(Box::new(base))
                }
            }
            syn::Expr::If(i) => self.callable_if(i),
            syn::Expr::Match(m) => {
                Self::alternatives(m.arms.iter().map(|a| self.callable_expr(&a.body)))
            }
            _ => self.callable_sequence(e),
        }
    }

    fn callable_call(&self, c: &syn::ExprCall) -> CallableExpr {
        match peel_parens(&c.func) {
            syn::Expr::Path(p) => p.path.segments.last().map_or(CallableExpr::Other, |l| {
                let args: Vec<CallableExpr> =
                    c.args.iter().map(|a| self.callable_expr(a)).collect();
                if args.iter().all(|a| *a == CallableExpr::Other) {
                    CallableExpr::Other
                } else {
                    CallableExpr::Call {
                        at: self.pos(l.ident.span().start()),
                        args,
                    }
                }
            }),
            _ => CallableExpr::Other,
        }
    }

    fn callable_struct(&self, s: &syn::ExprStruct) -> CallableExpr {
        let fields: Vec<(String, CallableExpr)> = s
            .fields
            .iter()
            .filter_map(|fv| {
                let val = self.callable_expr(&fv.expr);
                if val == CallableExpr::Other {
                    return None;
                }
                let name = match &fv.member {
                    syn::Member::Named(i) => i.to_string(),
                    syn::Member::Unnamed(i) => i.index.to_string(),
                };
                Some((name, val))
            })
            .collect();
        if fields.is_empty() {
            CallableExpr::Other
        } else {
            CallableExpr::Struct(fields)
        }
    }

    fn callable_field(&self, f: &syn::ExprField) -> CallableExpr {
        let base = self.callable_expr(&f.base);
        let (name, field_at) = match &f.member {
            syn::Member::Named(i) => (i.to_string(), self.pos(i.span().start())),
            syn::Member::Unnamed(i) => (i.index.to_string(), self.pos(i.span().start())),
        };
        CallableExpr::Field(Box::new(base), name, field_at)
    }

    fn callable_sequence(&self, e: &syn::Expr) -> CallableExpr {
        match e {
            syn::Expr::Tuple(t) => {
                let elems: Vec<CallableExpr> =
                    t.elems.iter().map(|x| self.callable_expr(x)).collect();
                if elems.iter().all(|e| *e == CallableExpr::Other) {
                    CallableExpr::Other
                } else {
                    CallableExpr::Tuple(elems)
                }
            }
            syn::Expr::Array(a) => {
                Self::alternatives(a.elems.iter().map(|x| self.callable_expr(x)))
            }
            syn::Expr::Repeat(r) => self.callable_expr(&r.expr),
            _ => CallableExpr::Other,
        }
    }

    fn callable_if(&self, i: &syn::ExprIf) -> CallableExpr {
        let mut opts = Vec::new();
        if let Some(syn::Stmt::Expr(inner, None)) = i.then_branch.stmts.last() {
            let c = self.callable_expr(inner);
            if c != CallableExpr::Other {
                opts.push(c);
            }
        }
        if let Some((_, else_expr)) = &i.else_branch {
            let c = self.callable_expr(else_expr);
            if c != CallableExpr::Other {
                opts.push(c);
            }
        }
        match opts.len() {
            0 => CallableExpr::Other,
            1 => opts.into_iter().next().expect("one"),
            _ => CallableExpr::AnyOf(opts),
        }
    }

    fn alternatives(values: impl Iterator<Item = CallableExpr>) -> CallableExpr {
        let opts: Vec<_> = values.filter(|c| *c != CallableExpr::Other).collect();
        match opts.len() {
            0 => CallableExpr::Other,
            1 => opts.into_iter().next().expect("one"),
            _ => CallableExpr::AnyOf(opts),
        }
    }

    pub(super) fn callable_bind_pat(&self, pat: &syn::Pat) -> Option<BindPat> {
        match pat {
            syn::Pat::Type(t) => self.callable_bind_pat(&t.pat),
            syn::Pat::Reference(r) => self.callable_bind_pat(&r.pat),
            syn::Pat::Paren(p) => self.callable_bind_pat(&p.pat),
            syn::Pat::TupleStruct(ts) if ts.elems.len() == 1 => {
                self.callable_bind_pat(ts.elems.first()?)
            }
            syn::Pat::Tuple(t) => {
                let elems: Vec<Option<Pos>> =
                    t.elems.iter().map(|p| self.bind_pat_ident(p)).collect();
                elems
                    .iter()
                    .any(Option::is_some)
                    .then_some(BindPat::Tuple(elems))
            }
            _ => self.bind_pat_ident(pat).map(BindPat::Single),
        }
    }

    pub(super) fn discarded_local_pat(&self, pat: &syn::Pat) -> Option<Option<Pos>> {
        match pat {
            syn::Pat::Wild(_) => Some(None),
            syn::Pat::Ident(i) if i.subpat.is_none() => {
                Some(Some(self.pos(i.ident.span().start())))
            }
            syn::Pat::Type(t) => self.discarded_local_pat(&t.pat),
            syn::Pat::Paren(p) => self.discarded_local_pat(&p.pat),
            _ => None,
        }
    }

    pub(super) fn record_discarded_method_root(
        &mut self,
        expr: &syn::Expr,
        bind_ident: Option<Pos>,
    ) {
        if let syn::Expr::MethodCall(m) = peel_parens(expr) {
            self.out
                .callable
                .discarded_method_roots
                .push((self.pos(m.method.span().start()), bind_ident));
        }
    }

    pub(super) fn record_call_args(
        &mut self,
        at: Pos,
        method: bool,
        recv: Option<&syn::Expr>,
        args: &[&syn::Expr],
    ) {
        let recv_expr = recv
            .map(|r| self.callable_expr(r))
            .filter(|e| *e != CallableExpr::Other);
        let arg_exprs: Vec<(usize, CallableExpr)> = args
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                let ce = self.callable_expr(a);
                (ce != CallableExpr::Other).then_some((i, ce))
            })
            .collect();
        if recv_expr.is_some() || !arg_exprs.is_empty() {
            self.out.callable.call_args.push(CallArgs {
                at,
                method,
                recv: recv_expr,
                args: arg_exprs,
            });
        }
    }
}
