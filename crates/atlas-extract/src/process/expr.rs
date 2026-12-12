use super::*;

pub(super) fn transparent_ctor(path: &[String]) -> (bool, bool) {
    match path {
        [.., ty, name] => match (ty.as_str(), name.as_str()) {
            ("Box", "new") | ("Option", "Some") | ("Result", "Ok") => (true, true),
            ("Path" | "OsStr", "new") | ("String" | "PathBuf" | "OsString", "from") => {
                (true, false)
            }
            _ => (false, false),
        },
        [name] if matches!(name.as_str(), "Some" | "Ok") => (true, true),
        _ => (false, false),
    }
}

pub(super) fn bin_passthrough(name: &str) -> bool {
    [
        "unwrap",
        "expect",
        "as_str",
        "as_ref",
        "as_os_str",
        "as_path",
        "to_string",
        "to_owned",
        "to_path_buf",
        "to_os_string",
        "clone",
        "into",
        "ok",
        "map_err",
        "unwrap_or",
        "unwrap_or_else",
    ]
    .contains(&name)
}

fn cmd_passthrough(name: &str) -> bool {
    [
        "env",
        "envs",
        "env_remove",
        "env_clear",
        "current_dir",
        "stdin",
        "stdout",
        "stderr",
        "uid",
        "gid",
        "groups",
        "creation_flags",
    ]
    .contains(&name)
}

impl Lower<'_, '_> {
    fn method(&mut self, m: &syn::ExprMethodCall) -> Flows {
        let recv = self.local(&m.receiver);
        let args: Vec<_> = m.args.iter().map(|a| self.local(a)).collect();
        let name = m.method.to_string();
        let at = self.pos(m.method.span());
        let parsed = self.symbol(at).and_then(ProcessSymbol::parse);
        let symbol = parsed.as_ref();
        let verified = symbol.is_some_and(|s| s.command_exec(&name));
        let external =
            symbol.is_none_or(|s| !self.facts.members.contains(s.symbol.package.as_str()));
        let product = self.body.rule == Rule::CurrentExe;
        if is_exec(&name) && m.args.is_empty() && (verified || (!product && external)) {
            self.record_exec(at, recv.flow, verified, product);
            return vec![];
        }
        if let Some(callee) = self.callee(at) {
            return self.call(callee, std::iter::once(recv).chain(args).collect());
        }
        if product && symbol.is_some_and(|s| s.preserves_receiver(&name)) {
            return recv.flow;
        }
        if (product && !symbol.is_some_and(|s| s.command_method(&name))) || (!product && !external)
        {
            return vec![];
        }
        self.command_step(m, &name, recv, &args, product)
    }

    fn record_exec(&mut self, at: Pos, flow: Flows, verified: bool, product: bool) {
        let latent = product
            && self.facts.ctx.syntax[self.doc]
                .as_ref()
                .is_some_and(|s| s.let_closure_ranges.iter().any(|r| r.contains(at)));
        if !latent {
            self.body.execs.push((at, flow, verified));
        }
    }

    fn command_step(
        &mut self,
        m: &syn::ExprMethodCall,
        name: &str,
        recv: Local,
        args: &[Local],
        product: bool,
    ) -> Flows {
        let step = match (name, args) {
            ("arg" | "raw_arg", [arg]) => Step::Arg(arg.arg.clone()),
            ("args", [arg]) => Step::Args(arg.args.clone()),
            (name, _) if cmd_passthrough(name) => {
                return if product {
                    vec![Flow::Arg(recv.flow, Step::Pass, false)]
                } else {
                    vec![Flow::Filter(recv.flow, true)]
                };
            }
            ("get_program" | "get_args" | "get_envs" | "get_current_dir", _) => return vec![],
            _ if product => return vec![],
            _ => Step::Args(Literal::Dynamic),
        };
        if let Some(local) = root_ident(&m.receiver).and_then(|n| self.locals.get_mut(&n))
            && !local.flow.is_empty()
        {
            local.flow = vec![Flow::Arg(
                std::mem::take(&mut local.flow),
                step.clone(),
                true,
            )];
        }
        let mut output = Vec::new();
        if !product && bin_passthrough(name) {
            output.push(Flow::Filter(recv.flow.clone(), false));
        }
        output.push(Flow::Arg(recv.flow, step, false));
        output
    }

    fn call_expr(&mut self, c: &syn::ExprCall) -> Flows {
        let args: Vec<_> = c.args.iter().map(|a| self.local(a)).collect();
        let product = self.body.rule == Rule::CurrentExe;
        let Expr::Path(p) = &*c.func else {
            let function = self.expr(&c.func);
            return if args.is_empty() {
                vec![Flow::Invoke(function)]
            } else {
                vec![]
            };
        };
        let Some(last) = p.path.segments.last() else {
            return vec![];
        };
        let at = self.pos(last.ident.span());
        let sym = self.symbol(at);
        let parsed = std::cell::LazyCell::new(|| sym.and_then(ProcessSymbol::parse));
        let path = words(&p.path);
        if product && parsed.as_ref().is_some_and(ProcessSymbol::current_exe) {
            return vec![Flow::Exe(Origin::CurrentExe(self.function))];
        }
        if let [arg] = args.as_slice()
            && sym.map_or_else(
                || {
                    !product
                        && (path == ["Command", "new"]
                            || path == ["std", "process", "Command", "new"])
                },
                |_| parsed.as_ref().is_some_and(|s| s.command_method("new")),
            )
        {
            return Self::command(arg);
        }
        if let Some(callee) = self.callee(at) {
            return self.call(callee, args);
        }
        if args.is_empty()
            && let Some(local) = root_ident(&c.func).and_then(|n| self.locals.get(&n))
            && (!product || !local.mutable)
        {
            return vec![Flow::Invoke(local.flow.clone())];
        }
        if let Some(arg) = args.into_iter().next() {
            if product {
                if parsed.as_ref().is_some_and(ProcessSymbol::wrapper_call) {
                    return arg.flow;
                }
            } else {
                match transparent_ctor(&path) {
                    (true, true) => return arg.flow,
                    (true, false) => return vec![Flow::Filter(arg.flow, false)],
                    _ => {}
                }
            }
        }
        vec![]
    }

    fn command(arg: &Local) -> Flows {
        let flow = if arg.flow.is_empty() && matches!(arg.arg, Literal::Known(_)) {
            vec![Flow::Exe(Origin::External)]
        } else {
            arg.flow.clone()
        };
        vec![Flow::Command(flow)]
    }

    pub(super) fn expr(&mut self, expr: &Expr) -> Flows {
        let expr = peeled(expr);
        let product = self.body.rule == Rule::CurrentExe;
        if !product
            && matches!(expr, Expr::Macro(_) | Expr::Call(_))
            && let Some(bin) = cargo_bin(expr)
            && let Some(pkg) = self
                .facts
                .ctx
                .ws
                .package_of(&self.facts.ctx.ix.documents[self.doc].path)
        {
            return vec![Flow::Exe(Origin::CargoBinExe(pkg.name.clone(), bin))];
        }
        self.operand(expr, product)
    }

    fn operand(&mut self, expr: &Expr, product: bool) -> Flows {
        match expr {
            Expr::Path(p) => self.path_flow(p, product),
            Expr::Call(c) => self.call_expr(c),
            Expr::MethodCall(m) => self.method(m),
            Expr::Try(t) => self.expr(&t.expr),
            Expr::Await(a) => self.expr(&a.base),
            Expr::Cast(c) if product => self.expr(&c.expr),
            Expr::Block(b) => self.block(&b.block),
            Expr::Async(a) => self.block(&a.block),
            Expr::Unsafe(u) => self.block(&u.block),
            Expr::Let(l) => {
                let local = self.local(&l.expr);
                self.bind(&l.pat, local, &mut Vec::new());
                vec![]
            }
            _ => self.control_flow(expr, product),
        }
    }

    fn path_flow(&self, p: &syn::ExprPath, product: bool) -> Flows {
        if let Some(local) = p
            .path
            .get_ident()
            .and_then(|i| self.locals.get(&i.to_string()))
        {
            return if product && local.mutable {
                vec![Flow::Filter(local.flow.clone(), true)]
            } else {
                local.flow.clone()
            };
        }
        p.path
            .segments
            .last()
            .and_then(|s| self.symbol(self.pos(s.ident.span())))
            .and_then(|s| self.facts.bins.get(s))
            .map_or_else(Vec::new, |bin| vec![Flow::Exe(bin.clone())])
    }

    fn control_flow(&mut self, expr: &Expr, product: bool) -> Flows {
        match expr {
            Expr::If(i) => {
                self.expr(&i.cond);
                let entry = self.locals.clone();
                let mut vals = self.block(&i.then_branch);
                let taken = std::mem::replace(&mut self.locals, entry);
                if let Some((_, other)) = &i.else_branch {
                    extend(&mut vals, self.expr(other));
                }
                merge_locals(&mut self.locals, taken);
                vals
            }
            Expr::Match(m) => self.match_flow(m),
            Expr::ForLoop(f) => self.for_loop(f),
            Expr::While(w) => {
                self.expr(&w.cond);
                let entry = self.locals.clone();
                self.block(&w.body);
                self.finish_loop(entry, true);
                vec![]
            }
            Expr::Loop(l) => {
                let entry = self.locals.clone();
                self.block(&l.body);
                self.finish_loop(entry, false);
                vec![]
            }
            Expr::Closure(c) => self.closure(c),
            Expr::Return(r) => {
                if let Some(expr) = &r.expr {
                    let vals = self.expr(expr);
                    extend(&mut self.body.returns, vals);
                }
                vec![]
            }
            _ => self.data_flow(expr, product),
        }
    }

    fn match_flow(&mut self, m: &syn::ExprMatch) -> Flows {
        let local = self.local(&m.expr);
        let entry = self.locals.clone();
        let mut exit = Locals::new();
        let mut vals = Vec::new();
        for a in &m.arms {
            self.locals.clone_from(&entry);
            let mut declared = Vec::new();
            self.bind(&a.pat, local.clone(), &mut declared);
            if let Some((_, guard)) = &a.guard {
                self.expr(guard);
            }
            extend(&mut vals, self.expr(&a.body));
            for name in declared {
                restore(&mut self.locals, &entry, name);
            }
            merge_locals(&mut exit, std::mem::take(&mut self.locals));
        }
        self.locals = exit;
        vals
    }

    fn for_loop(&mut self, f: &syn::ExprForLoop) -> Flows {
        let literal = self.literals(&f.expr);
        self.expr(&f.expr);
        let entry = self.locals.clone();
        let mut declared = Vec::new();
        let mut strings = Vec::new();
        if let Literal::Known(rows) = literal {
            extend(&mut strings, rows.into_iter().flatten());
        }
        let arg = if !strings.is_empty() && strings.len() <= ARGV_MAX {
            Literal::Known(strings)
        } else {
            Literal::Dynamic
        };
        self.bind(
            &f.pat,
            Local {
                arg,
                ..Local::default()
            },
            &mut declared,
        );
        self.block(&f.body);
        for name in declared {
            restore(&mut self.locals, &entry, name);
        }
        self.finish_loop(entry, true);
        vec![]
    }

    fn data_flow(&mut self, expr: &Expr, product: bool) -> Flows {
        match expr {
            Expr::Assign(a) => {
                let local = self.local(&a.right);
                self.expr(&a.left);
                if let Expr::Path(_) = &*a.left
                    && let Some(name) = root_ident(&a.left)
                {
                    self.locals.insert(
                        name,
                        Local {
                            mutable: product,
                            ..local
                        },
                    );
                }
                vec![]
            }
            Expr::Struct(s) if product => self.struct_flow(s),
            Expr::Field(f) if product => {
                let base = self.expr(&f.base);
                let key = match &f.member {
                    syn::Member::Named(i) => self
                        .symbol(self.pos(i.span()))
                        .filter(|s| self.facts.ctx.ix.kind(s) == Kind::Field)
                        .map(str::to_owned),
                    syn::Member::Unnamed(i) => Some(i.index.to_string()),
                };
                key.map_or_else(Vec::new, |key| vec![Flow::Field(base, key)])
            }
            Expr::Tuple(t) if product => vec![Flow::Record(
                t.elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| (i.to_string(), self.expr(e)))
                    .collect(),
            )],
            _ => {
                visit::visit_expr(self, expr);
                vec![]
            }
        }
    }

    fn struct_flow(&mut self, s: &syn::ExprStruct) -> Flows {
        let at = self.pos(
            s.path
                .segments
                .last()
                .map_or_else(|| s.path.span(), |s| s.ident.span()),
        );
        let ctx = self.facts.ctx;
        let mut fields = Vec::new();
        for f in &s.fields {
            let pos = self.pos(f.member.span());
            let flow = self.expr(&f.expr);
            let symbol = ctx.syntax[self.doc]
                .as_ref()
                .and_then(|syntax| {
                    syntax
                        .field_writes
                        .iter()
                        .find(|w| w.field_at == pos && w.struct_at == Some(at))
                })
                .and_then(|w| crate::context::resolve_field_write(ctx, self.doc, w));
            if let Some(symbol) = symbol {
                fields.push((symbol.to_owned(), flow));
            }
        }
        if let Some(rest) = &s.rest {
            self.expr(rest);
        }
        vec![Flow::Record(fields)]
    }
}

impl ProcessSymbol<'_> {
    fn preserves_receiver(&self, name: &str) -> bool {
        self.passthrough_method(name)
            || self.command_stdio(name)
            || (matches!(self.symbol.package.as_str(), "core" | "std")
                && matches!(name, "unwrap" | "expect"))
    }
}
