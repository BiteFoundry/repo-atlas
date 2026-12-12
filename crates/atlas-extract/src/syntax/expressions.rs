use super::*;
use syn::visit;

/// A whole number written with literals only: `600`, `10 * 60`.
fn literal_number(e: &syn::Expr) -> Option<u64> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(i),
            ..
        }) => i.base10_parse().ok(),
        syn::Expr::Paren(p) => literal_number(&p.expr),
        syn::Expr::Group(g) => literal_number(&g.expr),
        syn::Expr::Binary(b) => {
            let (l, r) = (literal_number(&b.left)?, literal_number(&b.right)?);
            match b.op {
                syn::BinOp::Mul(_) => l.checked_mul(r),
                syn::BinOp::Add(_) => l.checked_add(r),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The length of `Duration::from_secs(n)` (also `from_millis`, `from_mins`, `from_hours` and
/// `Duration::new(s, ns)`) in milliseconds, when it is written with literals.
pub(super) fn literal_duration(c: &syn::ExprCall) -> Option<u64> {
    let syn::Expr::Path(p) = &*c.func else {
        return None;
    };
    let segs = path_segments(&p.path);
    let [.., ty, f] = segs.as_slice() else {
        return None;
    };
    if ty != "Duration" {
        return None;
    }
    let args: Vec<u64> = c.args.iter().map(literal_number).collect::<Option<_>>()?;
    match (f.as_str(), args.as_slice()) {
        ("from_millis", [n]) => Some(*n),
        ("from_secs", [n]) => n.checked_mul(1_000),
        ("from_mins", [n]) => n.checked_mul(60_000),
        ("from_hours", [n]) => n.checked_mul(3_600_000),
        ("new", [s, ns]) if ns.is_multiple_of(1_000_000) => {
            s.checked_mul(1_000)?.checked_add(ns / 1_000_000)
        }
        _ => None,
    }
}

pub(super) fn deadline_condition(expr: &syn::Expr) -> bool {
    fn clock(expr: &syn::Expr) -> bool {
        match peel_parens(expr) {
            syn::Expr::Path(p) => p
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "deadline"),
            syn::Expr::Field(f) => matches!(&f.member, syn::Member::Named(id) if id == "deadline"),
            syn::Expr::Call(c) => matches!(&*c.func, syn::Expr::Path(p)
                if p.path.segments.iter().rev().take(2).map(|s| &s.ident).eq(["now", "Instant"])),
            syn::Expr::MethodCall(m) => {
                matches!(m.method.to_string().as_str(), "elapsed" | "duration_since")
                    || clock(&m.receiver)
            }
            _ => false,
        }
    }
    let syn::Expr::Binary(b) = peel_parens(expr) else {
        return false;
    };
    match b.op {
        syn::BinOp::And(_) | syn::BinOp::Or(_) => {
            deadline_condition(&b.left) || deadline_condition(&b.right)
        }
        syn::BinOp::Lt(_)
        | syn::BinOp::Le(_)
        | syn::BinOp::Gt(_)
        | syn::BinOp::Ge(_)
        | syn::BinOp::Eq(_)
        | syn::BinOp::Ne(_) => clock(&b.left) || clock(&b.right),
        _ => false,
    }
}

pub(super) fn has_deadline_exit(block: &syn::Block) -> bool {
    struct Exits(bool);
    impl<'ast> Visit<'ast> for Exits {
        fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
            let exits = |s: &syn::Stmt| {
                matches!(
                    s,
                    syn::Stmt::Expr(syn::Expr::Break(_) | syn::Expr::Return(_), _)
                )
            };
            if deadline_condition(&e.cond)
                && (e.then_branch.stmts.iter().any(exits)
                    || matches!(e.else_branch.as_ref().map(|(_, e)| &**e), Some(syn::Expr::Block(b)) if b.block.stmts.iter().any(exits)))
            {
                self.0 = true;
            } else {
                visit::visit_expr_if(self, e);
            }
        }
        fn visit_expr(&mut self, e: &'ast syn::Expr) {
            if !self.0
                && !matches!(
                    e,
                    syn::Expr::Loop(_)
                        | syn::Expr::While(_)
                        | syn::Expr::ForLoop(_)
                        | syn::Expr::Async(_)
                        | syn::Expr::Closure(_)
                )
            {
                visit::visit_expr(self, e);
            }
        }
        fn visit_item(&mut self, _: &'ast syn::Item) {}
    }
    let mut exits = Exits(false);
    exits.visit_block(block);
    exits.0
}

/// The predicate of a condition that is the built-in `cfg!(…)` (also `core::cfg!`, `std::cfg!`).
pub(super) fn builtin_cfg_macro(e: &syn::Expr) -> Option<CfgExpr> {
    let syn::Expr::Macro(m) = peel_parens(e) else {
        return None;
    };
    let path: Vec<_> = m.mac.path.segments.iter().map(|s| &s.ident).collect();
    let builtin = match path[..] {
        [name] => name == "cfg",
        [krate, name] => (krate == "core" || krate == "std") && name == "cfg",
        _ => false,
    };
    builtin.then(|| cfg::parse_cfg_tokens(m.mac.tokens.clone()))
}

/// The body span of a deferred closure or `async` block expression, peeling parentheses, groups
/// and a block whose tail expression is such a closure or `async` block.
fn deferred_body(e: &syn::Expr) -> Option<Span> {
    match e {
        syn::Expr::Closure(c) => Some(c.body.span()),
        syn::Expr::Async(a) => Some(a.block.span()),
        syn::Expr::Paren(p) => deferred_body(&p.expr),
        syn::Expr::Group(g) => deferred_body(&g.expr),
        syn::Expr::Block(b) => match b.block.stmts.last() {
            Some(syn::Stmt::Expr(tail, None)) => deferred_body(tail),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn first_str(t: &TokenTree) -> Option<String> {
    match t {
        TokenTree::Group(g) => g.stream().into_iter().find_map(|t| first_str(&t)),
        TokenTree::Literal(l) => syn::parse_str::<syn::LitStr>(&l.to_string())
            .ok()
            .map(|s| s.value()),
        _ => None,
    }
}

impl Walker<'_> {
    pub(super) fn call(
        &mut self,
        name: &syn::Ident,
        whole: Span,
        args: Vec<&syn::Expr>,
    ) -> &mut Call {
        let at = self.pos(name.span().start());
        for (idx, arg) in args.iter().enumerate() {
            if let Some(body) = deferred_body(arg) {
                self.out.deferred_args.push((at, idx, self.range(body)));
            } else if let Some(name) = plain_ident(arg)
                && let Some((_, Some((bind, body)))) =
                    self.local_names.iter().rfind(|(n, _)| *n == name)
            {
                self.out.deferred_args.push((at, idx, *body));
                let arg_at = self.pos(arg.span().start());
                self.out.callable.local_closure_args.push((arg_at, *bind));
            }
        }
        let arg_type = args.first().and_then(|e| named_type(e));
        let shapes = args.iter().map(|a| self.shape(a)).collect();
        let args = args.iter().map(|a| self.range(a.span())).collect();
        self.out.calls.push(Call {
            name: name.to_string(),
            at,
            range: self.range(whole),
            args,
            arg_type,
            method: false,
            recv: None,
            shapes,
            qual: None,
            turbofish: Vec::new(),
        });
        self.out.calls.last_mut().expect("just pushed")
    }

    pub(super) fn record_let_cond(&mut self, cond: &syn::Expr) {
        match cond {
            syn::Expr::Let(el) => {
                if let Some(pat) = self.bind_pat(&el.pat) {
                    let init = self.shape(&el.expr);
                    self.out.locals.push(LocalBind { pat, init });
                }
                if let Some(pat) = self.callable_bind_pat(&el.pat) {
                    let init = self.callable_expr(&el.expr);
                    if init != CallableExpr::Other {
                        self.out.callable.binds.push(CallableBind { pat, init });
                    }
                }
            }
            syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
                self.record_let_cond(&b.left);
                self.record_let_cond(&b.right);
            }
            syn::Expr::Paren(p) => self.record_let_cond(&p.expr),
            _ => {}
        }
    }

    pub(super) fn walk_local(&mut self, l: &syn::Local) {
        let l_range = self.range(l.span());
        for expr in cfg::from_syn_attrs(&l.attrs) {
            self.out.cfg_scopes.push((l_range, expr));
        }
        self.local_bindings(l);
        self.local_aliases(l, l_range);
        visit::visit_local(self, l);
        if let syn::Pat::Ident(i) = &l.pat
            && i.subpat.is_none()
            && let Some(init) = l.init.as_ref().filter(|init| init.diverge.is_none())
            && let syn::Expr::Closure(c) = peel_parens(&init.expr)
        {
            let bind = (self.pos(i.ident.span().start()), self.range(c.body.span()));
            self.local_names.push((i.ident.to_string(), Some(bind)));
        }
    }

    fn local_bindings(&mut self, l: &syn::Local) {
        if let Some(init) = &l.init
            && let Some(pat) = self.bind_pat(&l.pat)
        {
            let sh = self.shape(&init.expr);
            self.out.locals.push(LocalBind { pat, init: sh });
        }
        if let Some(init) = &l.init {
            let ce = if let syn::Expr::Async(task) = peel_parens(&init.expr) {
                let range = self.range(task.span());
                self.out.callable.closures.push(ClosureInfo {
                    at: range.start,
                    range,
                    body: self.range(task.block.span()),
                    params: Vec::new(),
                });
                CallableExpr::Closure(range.start)
            } else {
                self.callable_expr(&init.expr)
            };
            if ce != CallableExpr::Other
                && let Some(pat) = self.callable_bind_pat(&l.pat)
            {
                self.out.callable.binds.push(CallableBind { pat, init: ce });
            }
        }
        if let Some(init) = &l.init
            && init.diverge.is_none()
            && let Some(bind_ident) = self.discarded_local_pat(&l.pat)
        {
            self.record_discarded_method_root(&init.expr, bind_ident);
        }
        if let Some(init) = &l.init
            && let Some(cl_range) = direct_closure_range(&init.expr, &|s| self.range(s))
        {
            self.out.let_closure_ranges.push(cl_range);
        }
    }

    fn local_aliases(&mut self, l: &syn::Local, l_range: Range) {
        let (ident, explicit_ty) = match &l.pat {
            syn::Pat::Ident(i) => (Some(&i.ident), None),
            syn::Pat::Type(t) => match &*t.pat {
                syn::Pat::Ident(i) => (Some(&i.ident), Some(self.ty(&t.ty))),
                _ => (None, None),
            },
            _ => (None, None),
        };
        if let Some(ident) = ident {
            self.out.local_lets.push(LocalLet {
                at: self.pos(ident.span().start()),
                ty: explicit_ty,
                range: l_range,
            });
        }
        if let (Some(ident), Some(init)) = (ident, &l.init) {
            if let Some(at) = self.builder_of(&init.expr) {
                self.builder_vars.push((ident.to_string(), at));
            }
            let lhs = self.pos(ident.span().start());
            match self.shape(&init.expr).without_try() {
                Shape::Local(rhs) => self.out.local_aliases.push((lhs, *rhs, None)),
                Shape::CallPath(wrap, Some(inner)) => {
                    if let Shape::Local(rhs) = inner.without_try() {
                        self.out.local_aliases.push((lhs, *rhs, Some(*wrap)));
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn walk_expr_match(&mut self, e: &syn::ExprMatch) {
        let e_range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        let scrutinee = one_line(&self.text(e.expr.span()));
        let scrutinee_callable = self.callable_expr(&e.expr);
        let match_at = self.pos(e.span().start());
        for arm in &e.arms {
            if let Some(pat @ BindPat::Destructure(_)) = self.bind_pat(&arm.pat) {
                self.out.locals.push(LocalBind {
                    pat,
                    init: self.shape(&e.expr),
                });
            }
            if scrutinee_callable != CallableExpr::Other
                && let Some(pat) = self.callable_bind_pat(&arm.pat)
            {
                self.out.callable.binds.push(CallableBind {
                    pat,
                    init: scrutinee_callable.clone(),
                });
            }
            let arm_range = self.range(arm.span());
            self.out.lexical_scopes.push(arm_range);
            for expr in cfg::from_syn_attrs(&arm.attrs) {
                self.out.cfg_scopes.push((arm_range, expr));
            }
            self.match_arm(arm, &scrutinee, match_at);
        }
        visit::visit_expr_match(self, e);
    }

    fn match_arm(&mut self, arm: &syn::Arm, scrutinee: &str, match_at: Pos) {
        let mut pat = one_line(&self.text(arm.pat.span()));
        if let Some((_, g)) = &arm.guard {
            pat = format!("{pat} if {}", one_line(&self.text(g.span())));
        }
        let (label, full) = if scrutinee.chars().count() <= 24 {
            (format!("[{scrutinee} = {pat}]"), None)
        } else {
            (format!("[{pat}]"), Some(format!("[{scrutinee} = {pat}]")))
        };
        let body = self.range(arm.body.span());
        self.out.conds.push(make_cond(body, label, full));
        let pat_str = arm
            .pat
            .to_token_stream()
            .into_iter()
            .find_map(|t| first_str(&t));
        let alts = self.pat_alts(&arm.pat);
        let range = self.range(arm.span());
        let stmts = match &*arm.body {
            syn::Expr::Block(b) if b.block.stmts.len() > 1 => {
                let n = b.block.stmts.len();
                b.block
                    .stmts
                    .iter()
                    .enumerate()
                    .map(|(k, s)| self.arm_stmt(s, k + 1 == n))
                    .collect()
            }
            _ => Vec::new(),
        };
        let inline = match &*arm.body {
            syn::Expr::Closure(_) => true,
            syn::Expr::Block(b) => b.block.stmts.len() > 1,
            syn::Expr::Call(c) => {
                matches!(&*c.func, syn::Expr::Closure(_))
                    || matches!(&*c.func, syn::Expr::Paren(p) if matches!(&*p.expr, syn::Expr::Closure(_)))
            }
            _ => false,
        };
        self.out.arms.push(Arm {
            scrutinee: scrutinee.to_owned(),
            pat_str,
            alts,
            body,
            range,
            inline,
            match_at,
            binds: pat_names(&arm.pat),
            stmts,
            pat_none: is_none_pat(&arm.pat),
            pat_some: is_some_pat(&arm.pat),
        });
    }
}
