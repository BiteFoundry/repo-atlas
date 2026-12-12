use super::*;
use syn::visit;

impl<'ast> Visit<'ast> for Walker<'_> {
    fn visit_expr_unary(&mut self, e: &'ast syn::ExprUnary) {
        self.out
            .callable
            .operator_calls
            .push(self.pos(e.op.span().start()));
        visit::visit_expr_unary(self, e);
    }

    fn visit_expr_binary(&mut self, e: &'ast syn::ExprBinary) {
        if !matches!(e.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) {
            self.out
                .callable
                .operator_calls
                .push(self.pos(e.op.span().start()));
        }
        visit::visit_expr_binary(self, e);
    }

    fn visit_expr_method_call(&mut self, e: &'ast syn::ExprMethodCall) {
        let e_range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        let recv = self.shape(&e.receiver);
        let turbofish: Vec<TyRaw> = e
            .turbofish
            .iter()
            .flat_map(|t| t.args.iter())
            .filter_map(|g| match g {
                syn::GenericArgument::Type(t) => Some(self.ty(t)),
                _ => None,
            })
            .collect();
        let args_refs: Vec<&syn::Expr> = e.args.iter().collect();
        let c = self.call(&e.method, e.span(), args_refs.clone());
        let call_at = c.at;
        c.method = true;
        c.recv = Some(recv);
        c.turbofish = turbofish;
        self.record_call_args(call_at, true, Some(&e.receiver), &args_refs);
        self.builder_method(e);
        if e.method == "about"
            && let Some(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(about),
                ..
            })) = e.args.first()
        {
            // walk down the builder chain to Command::new("name")
            let mut r = &*e.receiver;
            while let syn::Expr::MethodCall(m) = r {
                r = &m.receiver;
            }
            if let syn::Expr::Call(c) = r
                && let syn::Expr::Path(p) = &*c.func
                && p.path.segments.last().is_some_and(|s| s.ident == "new")
                && let Some(syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(name),
                    ..
                })) = c.args.first()
            {
                self.out
                    .abouts
                    .push((name.value(), one_line(&about.value())));
            }
        }
        visit::visit_expr_method_call(self, e);
    }

    fn visit_expr_call(&mut self, e: &'ast syn::ExprCall) {
        let e_range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        if let Some(ms) = literal_duration(e) {
            let r = self.range(e.span());
            self.out.durations.push((r, ms));
        }
        let mut func = &*e.func;
        loop {
            match func {
                syn::Expr::Paren(p) => func = &p.expr,
                syn::Expr::Group(g) => func = &g.expr,
                _ => break,
            }
        }
        if let syn::Expr::Path(p) = func
            && let Some(last) = p.path.segments.last()
        {
            let ident = last.ident.clone();
            let n = p.path.segments.len();
            let qual = (n >= 2).then(|| {
                let q = &p.path.segments[n - 2];
                Box::new(Qual {
                    name: q.ident.to_string(),
                    at: self.pos(q.ident.span().start()),
                    args: self.type_args(&q.arguments),
                    qself: p.qself.as_ref().map(|q| self.ty(&q.ty)),
                })
            });
            let turbofish = self.type_args(&last.arguments);
            let args_refs: Vec<&syn::Expr> = e.args.iter().collect();
            let c = self.call(&ident, e.span(), args_refs.clone());
            let call_at = c.at;
            c.qual = qual;
            c.turbofish = turbofish;
            self.record_call_args(call_at, false, None, &args_refs);
        } else {
            let callee = self.callable_expr(func);
            if callee != CallableExpr::Other {
                self.out.callable.indirect_calls.push(IndirectCall {
                    at: self.pos(e.span().start()),
                    callee,
                });
            }
        }
        visit::visit_expr_call(self, e);
    }

    fn visit_expr_await(&mut self, e: &'ast syn::ExprAwait) {
        let mut base = &*e.base;
        loop {
            match base {
                syn::Expr::Paren(p) => base = &p.expr,
                syn::Expr::Group(g) => base = &g.expr,
                _ => break,
            }
        }
        if let syn::Expr::Path(p) = base
            && p.qself.is_none()
            && let Some(ident) = p.path.get_ident()
        {
            self.out.local_awaits.push(self.pos(ident.span().start()));
        }
        visit::visit_expr_await(self, e);
    }

    fn visit_expr_try(&mut self, e: &'ast syn::ExprTry) {
        let mut inner = &*e.expr;
        loop {
            match inner {
                syn::Expr::Await(a) => inner = &a.base,
                syn::Expr::Paren(p) => inner = &p.expr,
                _ => break,
            }
        }
        let call_at = match inner {
            syn::Expr::Call(c) => match &*c.func {
                syn::Expr::Path(p) => p.path.segments.last().map(|s| s.ident.span().start()),
                _ => None,
            },
            syn::Expr::MethodCall(m) => Some(m.method.span().start()),
            _ => None,
        };
        if let Some(lc) = call_at {
            let t = Try {
                at: self.pos(e.question_token.span.start()),
                call_at: self.pos(lc),
                nested: self.closures > 0,
            };
            self.out.tries.push(t);
        }
        visit::visit_expr_try(self, e);
    }

    fn visit_expr_closure(&mut self, e: &'ast syn::ExprClosure) {
        let range = self.range(e.span());
        self.out.lexical_scopes.push(range);
        self.out.callable.closures.push(ClosureInfo {
            at: self.pos(e.span().start()),
            range,
            body: self.range(e.body.span()),
            params: e
                .inputs
                .iter()
                .map(|pat| self.bind_pat_ident(pat))
                .collect(),
        });
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        if let Some(cf) = self.cmd_factory_of(e) {
            self.out.cmd_factories.push(cf);
        }
        self.closures += 1;
        visit::visit_expr_closure(self, e);
        self.closures -= 1;
    }

    fn visit_expr_async(&mut self, e: &'ast syn::ExprAsync) {
        let range = self.range(e.span());
        self.out.lexical_scopes.push(range);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.closures += 1;
        visit::visit_expr_async(self, e);
        self.closures -= 1;
    }

    fn visit_expr_block(&mut self, e: &'ast syn::ExprBlock) {
        let range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        visit::visit_expr_block(self, e);
    }

    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        let range = self.range(e.span());
        self.out.loops.push(range);
        self.out.bounded_sleep_loops.push(range);
        self.out.lexical_scopes.push(range);
        if let Some(pat) = self.callable_bind_pat(&e.pat) {
            let init = self.callable_expr(&e.expr);
            if init != CallableExpr::Other {
                self.out.callable.binds.push(CallableBind { pat, init });
            }
        }
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        visit::visit_expr_for_loop(self, e);
    }

    fn visit_expr_loop(&mut self, e: &'ast syn::ExprLoop) {
        let r = self.range(e.span());
        if has_deadline_exit(&e.body) {
            self.out.bounded_sleep_loops.push(r);
        }
        self.out.loops.push(r);
        self.out.lexical_scopes.push(r);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((r, expr));
        }
        visit::visit_expr_loop(self, e);
    }

    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.record_let_cond(&e.cond);
        let r = self.range(e.span());
        if deadline_condition(&e.cond) || has_deadline_exit(&e.body) {
            self.out.bounded_sleep_loops.push(r);
        }
        self.out.loops.push(r);
        self.out.lexical_scopes.push(r);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((r, expr));
        }
        visit::visit_expr_while(self, e);
    }

    fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
        self.local_names.push((i.ident.to_string(), None));
        if i.mutability.is_some() {
            self.out.mut_bindings.push(self.pos(i.ident.span().start()));
        }
        visit::visit_pat_ident(self, i);
    }

    fn visit_local(&mut self, l: &'ast syn::Local) {
        self.walk_local(l);
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        let at = field
            .ident
            .as_ref()
            .map_or_else(|| field.ty.span().start(), |ident| ident.span().start());
        self.out
            .field_types
            .push((self.pos(at), self.ty(&field.ty)));
        visit::visit_field(self, field);
    }

    fn visit_expr_struct(&mut self, s: &'ast syn::ExprStruct) {
        let (struct_at, struct_name) = if s.qself.is_none() {
            match s.path.segments.last() {
                Some(seg) => (
                    Some(self.pos(seg.ident.span().start())),
                    Some(seg.ident.to_string()),
                ),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        for fv in &s.fields {
            let (field_at, field_name) = match &fv.member {
                syn::Member::Named(i) => (self.pos(i.span().start()), i.to_string()),
                syn::Member::Unnamed(i) => (self.pos(i.span().start()), i.index.to_string()),
            };
            let value = self.shape(&fv.expr);
            let ce = self.callable_expr(&fv.expr);
            if ce != CallableExpr::Other {
                self.out.callable.field_writes.push(CallableFieldWrite {
                    field_at,
                    value: ce,
                });
            }
            self.out.field_writes.push(FieldWrite {
                field_at,
                struct_at,
                struct_name: struct_name.clone(),
                field_name,
                value,
            });
        }
        visit::visit_expr_struct(self, s);
    }

    fn visit_expr_return(&mut self, r: &'ast syn::ExprReturn) {
        if self.closures == 0
            && let Some(expr) = &r.expr
        {
            let at = self.pos(r.span().start());
            self.record_return_shapes(expr);
            let ce = self.callable_expr(expr);
            if ce != CallableExpr::Other {
                self.out.callable.returns.push((at, ce));
            }
        }
        visit::visit_expr_return(self, r);
    }

    fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
        let rhs = self.shape(&a.right);
        let rhs_callable = self.callable_expr(&a.right);
        match &*a.left {
            syn::Expr::Path(p)
                if p.qself.is_none()
                    && p.path.segments.len() == 1
                    && p.path.segments[0].arguments.is_none() =>
            {
                let at = self.pos(p.path.segments[0].ident.span().start());
                self.out.locals.push(LocalBind {
                    pat: BindPat::Single(at),
                    init: rhs,
                });
                if rhs_callable != CallableExpr::Other {
                    self.out.callable.binds.push(CallableBind {
                        pat: BindPat::Single(at),
                        init: rhs_callable,
                    });
                }
            }
            syn::Expr::Field(f) => {
                let (field_at, field_name) = match &f.member {
                    syn::Member::Named(i) => (self.pos(i.span().start()), i.to_string()),
                    syn::Member::Unnamed(i) => (self.pos(i.span().start()), i.index.to_string()),
                };
                if rhs_callable != CallableExpr::Other
                    && let syn::Expr::Path(base_p) = peel_parens(&f.base)
                    && base_p.qself.is_none()
                    && base_p.path.segments.len() == 1
                    && base_p.path.segments[0].arguments.is_none()
                {
                    self.out.callable.field_assigns.push(CallableFieldAssign {
                        base_at: self.pos(base_p.path.segments[0].ident.span().start()),
                        field_at,
                        field: field_name.clone(),
                        value: rhs_callable,
                    });
                }
                self.out.field_writes.push(FieldWrite {
                    field_at,
                    struct_at: None,
                    struct_name: None,
                    field_name,
                    value: rhs,
                });
            }
            _ => {}
        }
        if let Some(n) = plain_ident(&a.left)
            && let Some(at) = self.builder_of(&a.right)
        {
            self.builder_vars.push((n, at));
        }
        visit::visit_expr_assign(self, a);
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        let e_range = self.range(e.span());
        self.out.lexical_scopes.push(e_range);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        self.record_let_cond(&e.cond);
        self.sub_ifs(e);
        if let Some(pred) = builtin_cfg_macro(&e.cond) {
            if let Some((_, other)) = &e.else_branch {
                let not = CfgExpr::Not(Box::new(pred.clone()));
                self.out.cfg_scopes.push((self.range(other.span()), not));
            }
            let then = self.range(e.then_branch.span());
            self.out.cfg_scopes.push((then, pred));
        }
        let cond = one_line(&self.text(e.cond.span()));
        let then = self.range(e.then_branch.span());
        self.out
            .conds
            .push(make_cond(then, format!("[{cond}]"), None));
        if let Some((_, other)) = &e.else_branch
            && let syn::Expr::Block(b) = &**other
        {
            let r = self.range(b.span());
            self.out
                .conds
                .push(make_cond(r, format!("[{cond} 아님]"), None));
        }
        visit::visit_expr_if(self, e);
    }

    fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
        self.walk_expr_match(e);
    }

    fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
        let at = self.pos(l.span().start());
        self.out.strings.push((at, l.value()));
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if let Some(last) = m.path.segments.last() {
            self.record_macro(&last.ident, m.tokens.clone(), m.path.segments.len() == 1);
        }
        let evaluated = m
            .path
            .segments
            .last()
            .is_some_and(|s| expression_macro(&s.ident.to_string()));
        self.scan_tokens_for_macros(m.tokens.clone(), evaluated);
        if is_select_macro(m) && self.visit_select(m) {
            return;
        }
        if !m.path.is_ident("macro_rules") {
            self.scan_macro_callables(m.tokens.clone(), None, false);
        }
        self.strings_in(m.tokens.clone());
        visit::visit_macro(self, m);
    }

    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        self.walk_item_mod(m);
    }

    fn visit_item_enum(&mut self, e: &'ast syn::ItemEnum) {
        self.walk_item_enum(e);
    }

    fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
        self.walk_item_use(u);
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.walk_item_fn(f);
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        self.walk_item_impl(i);
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        self.walk_impl_item_fn(f);
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        self.walk_trait_item_fn(f);
    }

    fn visit_item_struct(&mut self, s: &'ast syn::ItemStruct) {
        self.walk_item_struct(s);
    }

    fn visit_item_union(&mut self, s: &'ast syn::ItemUnion) {
        self.walk_item_union(s);
    }

    fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
        self.walk_item_trait(t);
    }

    fn visit_item_type(&mut self, t: &'ast syn::ItemType) {
        self.walk_item_type(t);
    }

    fn visit_block(&mut self, b: &'ast syn::Block) {
        let range = self.range(b.span());
        self.out.lexical_scopes.push(range);
        self.blocks.push(range);
        for stmt in &b.stmts {
            if let syn::Stmt::Expr(expr, Some(_)) = stmt {
                self.record_discarded_method_root(expr, None);
            }
        }
        let names = self.local_names.len();
        visit::visit_block(self, b);
        self.local_names.truncate(names);
        self.blocks.pop();
    }

    fn visit_item_const(&mut self, c: &'ast syn::ItemConst) {
        self.walk_item_const(c);
    }

    fn visit_item_static(&mut self, s: &'ast syn::ItemStatic) {
        self.walk_item_static(s);
    }

    fn visit_impl_item_const(&mut self, c: &'ast syn::ImplItemConst) {
        self.walk_impl_item_const(c);
    }

    fn visit_trait_item_const(&mut self, c: &'ast syn::TraitItemConst) {
        self.walk_trait_item_const(c);
    }
}
