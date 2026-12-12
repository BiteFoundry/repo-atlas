use super::*;

fn binding(pat: &Pat) -> Option<&syn::PatIdent> {
    match pat {
        Pat::Ident(p) => Some(p),
        Pat::Type(p) => binding(&p.pat),
        Pat::Reference(p) => binding(&p.pat),
        Pat::Paren(p) => binding(&p.pat),
        Pat::TupleStruct(p)
            if p.elems.len() == 1
                && p.path
                    .segments
                    .last()
                    .is_some_and(|s| s.ident == "Some" || s.ident == "Ok") =>
        {
            binding(&p.elems[0])
        }
        _ => None,
    }
}

pub(super) fn root_ident(expr: &Expr) -> Option<String> {
    match peeled(expr) {
        Expr::Path(p) if p.qself.is_none() => p.path.get_ident().map(ToString::to_string),
        Expr::MethodCall(m) => root_ident(&m.receiver),
        _ => None,
    }
}

pub(super) fn merge_locals(dest: &mut Locals, src: Locals) {
    for (name, local) in src {
        match dest.entry(name) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(local);
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let current = entry.get_mut();
                extend(&mut current.flow, local.flow);
                current.arg.merge(local.arg);
                current.args.merge(local.args);
            }
        }
    }
}

pub(super) fn restore(locals: &mut Locals, saved: &Locals, name: String) {
    if let Some(local) = saved.get(&name) {
        locals.insert(name, local.clone());
    } else {
        locals.remove(&name);
    }
}

impl Lower<'_, '_> {
    pub(super) fn pos(&self, span: proc_macro2::Span) -> Pos {
        let loc = span.start();
        let line = loc.line.saturating_sub(1);
        let text = self.lines.get(line).copied().unwrap_or("");
        Pos {
            line: line as u32,
            col: text
                .char_indices()
                .nth(loc.column)
                .map_or(text.len(), |(b, _)| b) as u32,
        }
    }

    pub(super) fn symbol(&self, at: Pos) -> Option<&str> {
        self.facts.ctx.symbol_at(self.doc, at)
    }

    fn literal(&self, expr: &Expr) -> Literal<String> {
        let expr = peeled(expr);
        if let Some(s) = literal_str(expr) {
            return Literal::Known(vec![s]);
        }
        match expr {
            Expr::Path(p) => {
                if let Some(local) = p
                    .path
                    .get_ident()
                    .and_then(|n| self.locals.get(&n.to_string()))
                {
                    return local.arg.clone();
                }
                p.path
                    .segments
                    .last()
                    .and_then(|s| self.symbol(self.pos(s.ident.span())))
                    .and_then(|s| self.facts.strings.get(s))
                    .map_or(Literal::Dynamic, |s| Literal::Known(vec![s.clone()]))
            }
            Expr::Call(c) if matches!(&*c.func, Expr::Path(p) if transparent_ctor(&words(&p.path)).0) => {
                c.args.first().map_or(Literal::Dynamic, |a| self.literal(a))
            }
            Expr::MethodCall(m)
                if matches!(
                    m.method.to_string().as_str(),
                    "as_str" | "as_ref" | "as_os_str" | "to_string" | "to_owned" | "clone" | "into"
                ) =>
            {
                self.literal(&m.receiver)
            }
            _ => Literal::Dynamic,
        }
    }

    fn literal_array<'e>(&self, items: impl IntoIterator<Item = &'e Expr>) -> Literal<Vec<String>> {
        let mut rows = Some(vec![vec![]]);
        for item in items {
            rows = append_args(
                rows,
                strings_as_args(resolve_literal(&self.literal(item), &[], |i| &i.arg)),
            );
        }
        rows.map_or(Literal::Dynamic, Literal::Known)
    }

    pub(super) fn literals(&self, expr: &Expr) -> Literal<Vec<String>> {
        match peeled(expr) {
            Expr::Array(a) => self.literal_array(&a.elems),
            Expr::Macro(m) if m.mac.path.segments.last().is_some_and(|s| s.ident == "vec") => {
                macro_args(&m.mac).map_or(Literal::Dynamic, |a| self.literal_array(&a))
            }
            Expr::Path(p) => p
                .path
                .get_ident()
                .and_then(|n| self.locals.get(&n.to_string()))
                .map_or(Literal::Dynamic, |l| l.args.clone()),
            Expr::MethodCall(m)
                if matches!(
                    m.method.to_string().as_str(),
                    "iter" | "into_iter" | "as_slice" | "as_ref" | "clone" | "copied"
                ) =>
            {
                self.literals(&m.receiver)
            }
            Expr::Call(c)
                if matches!(&*c.func, Expr::Path(p) if p.path.segments.last()
                .is_some_and(|s| s.ident == "Some" || s.ident == "once"))
                    && c.args.len() == 1 =>
            {
                strings_as_args(resolve_literal(&self.literal(&c.args[0]), &[], |i| &i.arg))
                    .map_or(Literal::Dynamic, Literal::Known)
            }
            _ => Literal::Dynamic,
        }
    }

    pub(super) fn local(&mut self, expr: &Expr) -> Local {
        Local {
            arg: self.literal(expr),
            args: self.literals(expr),
            flow: self.expr(expr),
            mutable: false,
        }
    }

    pub(super) fn bind(&mut self, pat: &Pat, mut local: Local, declared: &mut Vec<String>) {
        if let Some(p) = binding(pat) {
            let name = p.ident.to_string();
            declared.push(name.clone());
            local.mutable = p.mutability.is_some();
            self.locals.insert(name, local);
        } else if self.body.rule == Rule::CurrentExe
            && let Pat::Tuple(tuple) = pat
        {
            for (i, pat) in tuple.elems.iter().enumerate() {
                self.bind(
                    pat,
                    Local {
                        flow: vec![Flow::Field(local.flow.clone(), i.to_string())],
                        ..Local::default()
                    },
                    declared,
                );
            }
        }
    }

    pub(super) fn block(&mut self, block: &syn::Block) -> Flows {
        let saved = self.locals.clone();
        let mut declared = Vec::new();
        let mut tail = Vec::new();
        for (idx, stmt) in block.stmts.iter().enumerate() {
            match stmt {
                Stmt::Local(l) => {
                    let local = l.init.as_ref().map_or_else(Local::default, |init| {
                        let local = self.local(&init.expr);
                        if let Some((_, diverge)) = &init.diverge {
                            self.expr(diverge);
                        }
                        local
                    });
                    self.bind(&l.pat, local, &mut declared);
                }
                Stmt::Item(item) => {
                    let (name, expr) = match item {
                        syn::Item::Const(c) => (&c.ident, &c.expr),
                        syn::Item::Static(c) => (&c.ident, &c.expr),
                        _ => continue,
                    };
                    let name = name.to_string();
                    declared.push(name.clone());
                    let local = self.local(expr);
                    self.locals.insert(name, local);
                }
                Stmt::Expr(expr, semi) => {
                    let val = self.expr(expr);
                    if idx + 1 == block.stmts.len() && semi.is_none() {
                        tail = val;
                    }
                }
                Stmt::Macro(m) => self.visit_macro(&m.mac),
            }
        }
        for name in declared {
            restore(&mut self.locals, &saved, name);
        }
        tail
    }

    pub(super) fn callee(&self, at: Pos) -> Option<usize> {
        let sym = self.symbol(at)?;
        self.facts.ctx.resolve(sym, self.doc, at).filter(|&f| {
            self.facts.funcs.contains(&f)
                && self.facts.ctx.is_graph(f) == (self.body.rule == Rule::CurrentExe)
        })
    }

    pub(super) fn call(&mut self, callee: usize, args: Vec<Local>) -> Flows {
        let index = self.body.calls.len();
        self.body.calls.push(Call { callee, args });
        vec![Flow::Return(index)]
    }

    pub(super) fn closure(&mut self, c: &syn::ExprClosure) -> Flows {
        let saved = self.locals.clone();
        for p in &c.inputs {
            self.bind(p, Local::default(), &mut Vec::new());
        }
        let is_factory = self.body.rule == Rule::CurrentExe
            && self.facts.ctx.syntax[self.doc]
                .as_ref()
                .and_then(|s| s.cmd_factories.iter().find(|f| f.at == self.pos(c.span())))
                .is_some_and(|f| {
                    self.symbol(f.cmd_new_at)
                        .and_then(ProcessSymbol::parse)
                        .is_some_and(|s| s.command_method("new"))
                        && f.method_ats.iter().all(|(at, name)| {
                            self.symbol(*at)
                                .and_then(ProcessSymbol::parse)
                                .is_some_and(|s| s.command_method(name))
                        })
                });
        let returns = std::mem::take(&mut self.body.returns);
        let mut values = self.expr(&c.body);
        extend(
            &mut values,
            std::mem::replace(&mut self.body.returns, returns),
        );
        self.locals = saved;
        if is_factory {
            vec![Flow::Factory(values)]
        } else {
            vec![]
        }
    }

    pub(super) fn finish_loop(&mut self, entry: Locals, may_skip: bool) {
        for (name, prev) in &entry {
            if let Some(cur) = self.locals.get_mut(name)
                && cur.flow != prev.flow
            {
                cur.flow = vec![Flow::Arg(
                    std::mem::take(&mut cur.flow),
                    Step::Args(Literal::Dynamic),
                    true,
                )];
            }
        }
        if may_skip {
            merge_locals(&mut self.locals, entry);
        }
    }
}

impl<'ast> Visit<'ast> for Lower<'_, '_> {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        self.expr(expr);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if let Some(args) = macro_args(mac) {
            for arg in &args {
                self.expr(arg);
            }
        }
    }

    fn visit_item(&mut self, _: &'ast syn::Item) {}
}

#[derive(Default)]
struct Bodies<'a>(Vec<(&'a syn::Signature, &'a syn::Block)>);

impl<'a> Visit<'a> for Bodies<'a> {
    fn visit_item_fn(&mut self, item: &'a syn::ItemFn) {
        self.0.push((&item.sig, &item.block));
        visit::visit_block(self, &item.block);
    }

    fn visit_impl_item_fn(&mut self, item: &'a syn::ImplItemFn) {
        self.0.push((&item.sig, &item.block));
        visit::visit_block(self, &item.block);
    }
}

pub(super) fn lower_bodies(facts: &Facts<'_, '_>) -> HashMap<usize, Body> {
    let ctx = facts.ctx;
    let positions: HashMap<_, _> = facts
        .funcs
        .iter()
        .map(|&f| {
            let d = &ctx.defs[f];
            ((d.doc, d.at), f)
        })
        .collect();
    let docs: BTreeSet<_> = positions.keys().map(|&(doc, _)| doc).collect();
    let docs: Vec<_> = docs.into_iter().collect();
    let lower_doc = |index: usize| {
        let doc = docs[index];
        let mut result = Vec::new();
        let Some(text) = ctx.text(doc) else {
            return result;
        };
        let Ok(file) = syn::parse_file(text) else {
            return result;
        };
        let lines: Vec<_> = text.lines().collect();
        let mut bodies = Bodies::default();
        bodies.visit_file(&file);
        for (sig, block) in bodies.0 {
            let mut lower = Lower {
                facts,
                doc,
                lines: &lines,
                function: 0,
                locals: Locals::new(),
                body: Body::default(),
            };
            let at = lower.pos(sig.ident.span());
            let Some(&function) = positions.get(&(doc, at)) else {
                continue;
            };
            lower.function = function;
            if ctx.is_graph(function) {
                lower.body.rule = Rule::CurrentExe;
            }
            lower.body.arity = sig.inputs.len();
            for (i, arg) in sig.inputs.iter().enumerate() {
                let mut local = Local {
                    flow: vec![Flow::Param(i)],
                    arg: Literal::Param(i),
                    args: Literal::Param(i),
                    mutable: false,
                };
                match arg {
                    syn::FnArg::Receiver(r) => {
                        local.mutable = r.reference.is_none() && r.mutability.is_some();
                        lower.locals.insert("self".into(), local);
                    }
                    syn::FnArg::Typed(t) => lower.bind(&t.pat, local, &mut Vec::new()),
                }
            }
            let tail = lower.block(block);
            extend(&mut lower.body.returns, tail);
            result.push((function, lower.body));
        }
        drop(file);
        proc_macro2::extra::invalidate_current_thread_spans();
        result
    };
    let result: HashMap<_, _> = atlas_common::par::map(
        docs.len(),
        |i| ctx.ix.documents[docs[i]].refs.len(),
        lower_doc,
    )
    .into_iter()
    .flatten()
    .collect();
    #[cfg(test)]
    assert_eq!(result, (0..docs.len()).flat_map(lower_doc).collect());
    result
}
