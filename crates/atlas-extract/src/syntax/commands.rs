use super::*;

fn literal_str(e: &syn::Expr) -> Option<String> {
    match peel_parens(e) {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Reference(r) => literal_str(&r.expr),
        _ => None,
    }
}

fn literal_str_slice(e: &syn::Expr) -> Option<Vec<String>> {
    match peel_parens(e) {
        syn::Expr::Reference(r) => literal_str_slice(&r.expr),
        syn::Expr::Array(a) => a.elems.iter().map(literal_str).collect(),
        _ => None,
    }
}

fn apply_cmd_method(
    m: &syn::ExprMethodCall,
    args: &mut Vec<String>,
    method_ats: &mut Vec<(Pos, String)>,
    pos_of: &dyn Fn(Span) -> Pos,
) -> bool {
    let name = m.method.to_string();
    let at = pos_of(m.method.span());
    if matches!(name.as_str(), "arg" | "raw_arg") && m.args.len() == 1 {
        let Some(s) = literal_str(&m.args[0]) else {
            return false;
        };
        args.push(s);
        method_ats.push((at, name));
        true
    } else if name == "args" && m.args.len() == 1 {
        let Some(xs) = literal_str_slice(&m.args[0]) else {
            return false;
        };
        args.extend(xs);
        method_ats.push((at, name));
        true
    } else if matches!(
        name.as_str(),
        "env"
            | "envs"
            | "env_remove"
            | "env_clear"
            | "current_dir"
            | "stdin"
            | "stdout"
            | "stderr"
            | "uid"
            | "gid"
            | "groups"
            | "creation_flags"
    ) {
        method_ats.push((at, name));
        true
    } else {
        false
    }
}

fn apply_cmd_stmt(
    e: &syn::Expr,
    var: &str,
    args: &mut Vec<String>,
    method_ats: &mut Vec<(Pos, String)>,
    pos_of: &dyn Fn(Span) -> Pos,
) -> bool {
    let mut chain: Vec<&syn::ExprMethodCall> = Vec::new();
    let mut cur = peel_parens(e);
    while let syn::Expr::MethodCall(m) = cur {
        chain.push(m);
        cur = peel_parens(&m.receiver);
    }
    if chain.is_empty() || plain_ident(cur).as_deref() != Some(var) {
        return false;
    }
    for m in chain.into_iter().rev() {
        if !apply_cmd_method(m, args, method_ats, pos_of) {
            return false;
        }
    }
    true
}

/// `Command::new(…)`, `clap::Command::new(…)`, `App::new(…)`, `SubCommand::with_name(…)`; not
/// `std::process::Command::new`
fn builder_new(c: &syn::ExprCall) -> bool {
    let syn::Expr::Path(p) = &*c.func else {
        return false;
    };
    let segs = path_segments(&p.path);
    let [.., t, f] = segs.as_slice() else {
        return false;
    };
    ((f == "new" && (t == "Command" || t == "App")) || (f == "with_name" && t == "SubCommand"))
        && !segs.iter().any(|s| s == "process")
}

/// The bottom of a method chain: `Command::new("a").about(…).arg(…)` → `Command::new("a")`
fn chain_base(mut e: &syn::Expr) -> &syn::Expr {
    loop {
        match e {
            syn::Expr::MethodCall(m) => e = &m.receiver,
            syn::Expr::Paren(p) => e = &p.expr,
            _ => return e,
        }
    }
}

fn lit_str(e: Option<&syn::Expr>) -> Option<String> {
    match e? {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        _ => None,
    }
}

/// A variable's name: `app`
pub(super) fn plain_ident(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Path(p) if p.qself.is_none() => p.path.get_ident().map(ToString::to_string),
        _ => None,
    }
}

impl Walker<'_> {
    /// The builder command a `Command::new(…)` call makes (added on first sight).
    fn builder_node(&mut self, c: &syn::ExprCall) -> Pos {
        let at = self.pos(c.span().start());
        if !self.builder_at.contains_key(&at) {
            self.builder_at.insert(at, self.out.builders.len());
            self.out.builders.push(BuilderCmd {
                at,
                name: lit_str(c.args.first()),
                about: None,
                subs: Vec::new(),
            });
        }
        at
    }

    /// The builder command an expression stands for: a chain from `Command::new(…)` or a variable
    /// that holds one.
    pub(super) fn builder_of(&mut self, e: &syn::Expr) -> Option<Pos> {
        match chain_base(e) {
            syn::Expr::Call(c) if builder_new(c) => Some(self.builder_node(c)),
            base => {
                let n = plain_ident(base)?;
                self.builder_vars
                    .iter()
                    .rev()
                    .find(|(v, _)| *v == n)
                    .map(|&(_, at)| at)
            }
        }
    }

    /// What `.subcommand(e)` adds.
    fn builder_sub(&mut self, e: &syn::Expr) -> Option<BuilderSub> {
        if let syn::Expr::Call(c) = chain_base(e)
            && !builder_new(c)
        {
            let syn::Expr::Path(p) = &*c.func else {
                return None;
            };
            let last = p.path.segments.last()?;
            return Some(BuilderSub::Call(self.pos(last.ident.span().start())));
        }
        self.builder_of(e).map(BuilderSub::Here)
    }

    /// What a method call adds to a builder command: `.subcommand`, `.subcommands`, `.name`,
    /// `.about`.
    pub(super) fn builder_method(&mut self, e: &syn::ExprMethodCall) {
        match e.method.to_string().as_str() {
            "subcommand" | "subcommands" => {
                self.builder_subcommands(e);
            }
            m @ ("name" | "about") => {
                if let Some(v) = lit_str(e.args.first())
                    && let Some(at) = self.builder_of(&e.receiver)
                {
                    let b = &mut self.out.builders[self.builder_at[&at]];
                    if m == "name" {
                        b.name = Some(v);
                    } else {
                        b.about.get_or_insert_with(|| one_line(&v));
                    }
                }
            }
            _ => {}
        }
    }

    fn builder_subcommands(&mut self, e: &syn::ExprMethodCall) {
        if let Some(parent) = self.builder_of(&e.receiver) {
            let parsed: Vec<syn::Expr> = match e.args.first() {
                Some(syn::Expr::Macro(m)) if e.method == "subcommands" => m
                    .mac
                    .parse_body_with(
                        syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
                    )
                    .map(|p| p.into_iter().collect())
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            // the visitor does not walk a macro's body: `.name` and `.subcommand` there
            for x in &parsed {
                self.builder_chain(x);
            }
            let args: Vec<&syn::Expr> = match e.args.first() {
                Some(syn::Expr::Array(a)) if e.method == "subcommands" => a.elems.iter().collect(),
                Some(syn::Expr::Macro(_)) if e.method == "subcommands" => parsed.iter().collect(),
                Some(a) => vec![a],
                None => Vec::new(),
            };
            for a in args {
                if let Some(s) = self.builder_sub(a) {
                    let k = self.builder_at[&parent];
                    if !self.out.builders[k].subs.contains(&s) {
                        self.out.builders[k].subs.push(s);
                    }
                }
            }
        }
    }

    /// [`Walker::builder_method`] for every call of a chain and of the chains in its arguments.
    fn builder_chain(&mut self, e: &syn::Expr) {
        match e {
            syn::Expr::MethodCall(m) => {
                self.builder_method(m);
                self.builder_chain(&m.receiver);
                for a in &m.args {
                    self.builder_chain(a);
                }
            }
            syn::Expr::Paren(p) => self.builder_chain(&p.expr),
            _ => {}
        }
    }

    /// `if let Some(m) = x.subcommand_matches("name") { … } else if let …`: one arm per `if` of
    /// the chain
    pub(super) fn sub_ifs(&mut self, e: &syn::ExprIf) {
        let start = self.pos(e.if_token.span.start());
        if self.else_ifs.contains(&start) {
            return;
        }
        let mut cur = e;
        loop {
            if let syn::Expr::Let(l) = &*cur.cond
                && let syn::Expr::MethodCall(m) = &*l.expr
                && m.method == "subcommand_matches"
                && let Some(name) = lit_str(m.args.first())
            {
                let stmts = &cur.then_branch.stmts;
                let n = stmts.len();
                let then = self.range(cur.then_branch.span());
                self.out.sub_ifs.push(Arm {
                    scrutinee: one_line(&self.text(l.expr.span())),
                    pat_str: Some(name),
                    alts: Vec::new(),
                    body: then,
                    range: Range {
                        start: self.pos(cur.if_token.span.start()),
                        end: then.end,
                    },
                    inline: n > 1,
                    match_at: start,
                    binds: pat_names(&l.pat),
                    stmts: if n > 1 {
                        stmts
                            .iter()
                            .enumerate()
                            .map(|(k, s)| self.arm_stmt(s, k + 1 == n))
                            .collect()
                    } else {
                        Vec::new()
                    },
                    pat_none: false,
                    pat_some: false,
                });
            }
            let Some((_, other)) = &cur.else_branch else {
                break;
            };
            let syn::Expr::If(next) = &**other else {
                break;
            };
            self.else_ifs.insert(self.pos(next.if_token.span.start()));
            cur = next;
        }
    }

    /// Recognizes a strict straight-line 0-arg closure that builds and returns a `Command::new(exe)`
    /// with only verified literal `.arg(...)`/`.args([...])` and non-argv command statements.
    /// Any other statement, unknown side effect, dynamic arg, or execution inside the closure is
    /// rejected conservatively.
    pub(super) fn cmd_factory_of(&self, e: &syn::ExprClosure) -> Option<CmdFactory> {
        if !e.inputs.is_empty() {
            return None;
        }
        let at = self.pos(e.span().start());
        let body = peel_parens(&e.body);
        if let syn::Expr::Block(b) = body {
            return self.cmd_block(at, b);
        }
        self.extract_cmd_chain(at, body)
    }

    fn cmd_block(&self, at: Pos, b: &syn::ExprBlock) -> Option<CmdFactory> {
        let stmts = &b.block.stmts;
        let (last_expr, prefix_stmts) = match stmts.last()? {
            syn::Stmt::Expr(ex, None) => (peel_parens(ex), &stmts[..stmts.len() - 1]),
            syn::Stmt::Expr(syn::Expr::Return(r), _) => {
                (peel_parens(r.expr.as_deref()?), &stmts[..stmts.len() - 1])
            }
            _ => return None,
        };
        if prefix_stmts.is_empty() {
            return self.extract_cmd_chain(at, last_expr);
        }
        let var = plain_ident(last_expr)?;
        // First statement must bind `var = Command::new(exe)...`; every subsequent statement
        // before the returned `var` must be a plain whitelisted method call statement on `var`.
        let syn::Stmt::Local(first_local) = &prefix_stmts[0] else {
            return None;
        };
        let lhs = match &first_local.pat {
            syn::Pat::Ident(i) => Some(i.ident.to_string()),
            syn::Pat::Type(t) => match &*t.pat {
                syn::Pat::Ident(i) => Some(i.ident.to_string()),
                _ => None,
            },
            _ => None,
        };
        if lhs.as_deref() != Some(var.as_str()) {
            return None;
        }
        let init = first_local.init.as_ref()?;
        if init.diverge.is_some() {
            return None;
        }
        let mut cf = self.extract_cmd_chain(at, &init.expr)?;
        for stmt in &prefix_stmts[1..] {
            let syn::Stmt::Expr(ex, _) = stmt else {
                return None;
            };
            if !apply_cmd_stmt(ex, &var, &mut cf.args, &mut cf.method_ats, &|s| {
                self.pos(s.start())
            }) {
                return None;
            }
        }
        Some(cf)
    }

    fn extract_cmd_chain(&self, at: Pos, expr: &syn::Expr) -> Option<CmdFactory> {
        let mut chain: Vec<&syn::ExprMethodCall> = Vec::new();
        let mut cur = peel_parens(expr);
        while let syn::Expr::MethodCall(m) = cur {
            chain.push(m);
            cur = peel_parens(&m.receiver);
        }
        let syn::Expr::Call(c) = cur else {
            return None;
        };
        if c.args.len() != 1 {
            return None;
        }
        let syn::Expr::Path(p) = &*c.func else {
            return None;
        };
        let last = p.path.segments.last()?;
        if last.ident != "new" {
            return None;
        }
        let cmd_new_at = self.pos(last.ident.span().start());
        let exe = self.shape(&c.args[0]);
        let mut args = Vec::new();
        let mut method_ats = Vec::new();
        for m in chain.into_iter().rev() {
            if !apply_cmd_method(m, &mut args, &mut method_ats, &|s| self.pos(s.start())) {
                return None;
            }
        }
        Some(CmdFactory {
            at,
            cmd_new_at,
            exe,
            args,
            method_ats,
        })
    }
}
