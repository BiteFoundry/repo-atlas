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
        let product = self.body.rule == Rule::CurrentExe;
        self.facts.callee(self.symbol(at)?, self.doc, at, product)
    }

    /// Lowers the whole of `function`.
    fn function(&mut self, function: usize, sig: &syn::Signature, block: &syn::Block) {
        self.function = function;
        if self.facts.ctx.is_graph(function) {
            self.body.rule = Rule::CurrentExe;
        }
        self.body.arity = sig.inputs.len();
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
                    self.locals.insert("self".into(), local);
                }
                syn::FnArg::Typed(t) => self.bind(&t.pat, local, &mut Vec::new()),
            }
        }
        let tail = self.block(block);
        extend(&mut self.body.returns, tail);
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

/// The bodies [`targets::resolve`] needs: those of the functions that may run a process, of
/// their callers, and of the functions whose return values these pass on to what runs or to
/// each other. Any other body has no process to give and nothing that reaches one.
pub(super) fn lower_bodies(facts: &Facts<'_, '_>) -> HashMap<usize, Body> {
    let items = Items::new(facts);
    let runs = items.running(facts);
    let mut bodies = items.lower(facts, &runs);
    let mut returned = HashSet::new();
    let mut queue: Vec<_> = runs.iter().copied().collect();
    loop {
        let mut missing = HashSet::new();
        while let Some(f) = queue.pop() {
            let Some(body) = bodies.get(&f) else {
                missing.insert(f);
                continue;
            };
            for callee in body.returns_read(returned.contains(&f), &runs) {
                if returned.insert(callee) {
                    queue.push(callee);
                }
            }
        }
        let found = items.lower(facts, &missing);
        if found.is_empty() {
            return bodies;
        }
        queue.extend(found.keys());
        bodies.extend(found);
    }
}

#[cfg(test)]
pub(super) fn lower_all(facts: &Facts<'_, '_>) -> HashMap<usize, Body> {
    Items::new(facts).lower(facts, &facts.funcs)
}

/// The functions to choose from by where their names are, with the ranges of their items.
struct Items {
    at: HashMap<(usize, Pos), usize>,
    ranges: HashMap<usize, Range>,
}

impl Items {
    fn new(facts: &Facts<'_, '_>) -> Self {
        let ctx = facts.ctx;
        let at: HashMap<_, _> = facts
            .funcs
            .iter()
            .map(|&f| ((ctx.defs[f].doc, ctx.defs[f].at), f))
            .collect();
        let ranges = at
            .iter()
            .filter_map(|(&(doc, at), &f)| Some((f, ctx.syntax[doc].as_ref()?.fn_item_at(at)?)))
            .collect();
        Self { at, ranges }
    }

    /// The functions whose code may run a process, and all that may call one of them.
    fn running(&self, facts: &Facts<'_, '_>) -> HashSet<usize> {
        let ctx = facts.ctx;
        let mut named = HashMap::new();
        let mut callers: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut queue = Vec::new();
        for (&f, &range) in &self.ranges {
            let doc = ctx.defs[f].doc;
            let product = ctx.is_graph(f);
            let named: &Vec<(Pos, &str)> = named
                .entry(doc)
                .or_insert_with(|| ctx.text(doc).map(exec_names).unwrap_or_default());
            let start = named.partition_point(|&(at, _)| at < range.start);
            let runs = named[start..]
                .iter()
                .take_while(|(at, _)| range.contains(*at))
                .any(|&(at, name)| {
                    let symbol = ctx.symbol_at(doc, at).and_then(ProcessSymbol::parse);
                    facts.runs(symbol.as_ref(), name, product)
                });
            if runs {
                queue.push(f);
            }
            let refs = &ctx.ix.documents[doc].refs;
            let start = refs.partition_point(|r| r.at < range.start);
            for r in refs[start..].iter().take_while(|r| range.contains(r.at)) {
                if let Some(callee) = facts.callee(&r.symbol, doc, r.at, product) {
                    callers.entry(callee).or_default().push(f);
                }
            }
        }
        let mut found: HashSet<_> = queue.iter().copied().collect();
        while let Some(f) = queue.pop() {
            for &caller in callers.get(&f).into_iter().flatten() {
                if found.insert(caller) {
                    queue.push(caller);
                }
            }
        }
        found
    }

    fn lower(&self, facts: &Facts<'_, '_>, wanted: &HashSet<usize>) -> HashMap<usize, Body> {
        let ctx = facts.ctx;
        let docs: BTreeSet<_> = wanted
            .iter()
            .filter(|f| self.ranges.contains_key(f))
            .map(|&f| ctx.defs[f].doc)
            .collect();
        let docs: Vec<_> = docs.into_iter().collect();
        atlas_common::par::map(
            docs.len(),
            |i| ctx.ix.documents[docs[i]].refs.len(),
            |i| self.lower_doc(facts, docs[i], wanted),
        )
        .into_iter()
        .flatten()
        .collect()
    }

    fn lower_doc(
        &self,
        facts: &Facts<'_, '_>,
        doc: usize,
        wanted: &HashSet<usize>,
    ) -> Vec<(usize, Body)> {
        let ctx = facts.ctx;
        let mut result = Vec::new();
        let Some(text) = ctx.text(doc) else {
            return result;
        };
        let wanted_at = |at| self.at.get(&(doc, at)).filter(|f| wanted.contains(f));
        let functions = ctx.syntax[doc].iter().flat_map(|s| &s.fn_items);
        let items = functions.map(|&(at, range)| (range, wanted_at(at).is_some()));
        let kept = without_items(text, items.collect(), |at| ctx.offset(doc, at));
        let Ok(file) = syn::parse_file(&kept).or_else(|_| syn::parse_file(text)) else {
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
            if let Some(&function) = wanted_at(lower.pos(sig.ident.span())) {
                lower.function(function, sig, block);
                result.push((function, lower.body));
            }
        }
        drop(file);
        proc_macro2::extra::invalidate_current_thread_spans();
        result
    }
}

/// Where a name of a method that runs a process is written in `text`, in source order.
pub(super) fn exec_names(text: &str) -> Vec<(Pos, &str)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut names: Vec<_> = EXECS
        .iter()
        .flat_map(|name| text.match_indices(name))
        .filter(|&(at, name)| {
            !text[..at].ends_with(word) && !text[at + name.len()..].starts_with(word)
        })
        .collect();
    names.sort_unstable();
    let (mut line, mut start) = (0, 0);
    let at = |(at, name)| {
        while let Some(end) = text[start..at].find('\n') {
            line += 1;
            start += end + 1;
        }
        let col = (at - start) as u32;
        (Pos { line, col }, name)
    };
    names.into_iter().map(at).collect()
}

/// `text` without the function items that are neither wanted (the flag), nor in or around a wanted
/// one: the lines stay, and what follows an item keeps its column.
pub(super) fn without_items(
    text: &str,
    mut items: Vec<(Range, bool)>,
    offset: impl Fn(Pos) -> usize,
) -> String {
    items.sort_unstable_by_key(|&(r, _)| (r.start, std::cmp::Reverse(r.end)));
    let wanted: Vec<_> = items.iter().filter(|i| i.1).map(|i| i.0.start).collect();
    let mut kept = String::with_capacity(text.len());
    let mut from = 0;
    let mut done = Pos { line: 0, col: 0 };
    for (range, keep) in items {
        if range.start < done {
            continue;
        }
        if keep {
            done = range.end;
            continue;
        }
        let inside = wanted.partition_point(|&at| at < range.start);
        if wanted.get(inside).is_some_and(|&at| at < range.end) {
            continue;
        }
        done = range.end;
        let (start, end) = (offset(range.start), offset(range.end));
        kept.push_str(&text[from..start]);
        let mut last = &text[start..end];
        while let Some((_, rest)) = last.split_once('\n') {
            kept.push('\n');
            last = rest;
        }
        kept.extend(last.chars().map(|_| ' '));
        from = end;
    }
    kept.push_str(&text[from..]);
    kept
}

impl Body {
    /// The functions whose return values matter to what this one runs, to what it passes to the
    /// functions in `runs` and, when its own is `returned`, to that.
    fn returns_read(&self, returned: bool, runs: &HashSet<usize>) -> Vec<usize> {
        let mut queue: Vec<&Flows> = self.execs.iter().map(|(_, flow, _)| flow).collect();
        queue.extend(returned.then_some(&self.returns));
        for call in self.calls.iter().filter(|c| runs.contains(&c.callee)) {
            queue.extend(call.args.iter().map(|a| &a.flow));
        }
        let mut read = BTreeSet::new();
        while let Some(flows) = queue.pop() {
            for flow in flows {
                match flow {
                    Flow::Exe(_) | Flow::Param(_) => {}
                    Flow::Return(call) => {
                        if read.insert(*call) {
                            queue.extend(self.calls[*call].args.iter().map(|a| &a.flow));
                        }
                    }
                    Flow::Command(f)
                    | Flow::Arg(f, ..)
                    | Flow::Factory(f)
                    | Flow::Invoke(f)
                    | Flow::Field(f, _)
                    | Flow::Filter(f, _) => queue.push(f),
                    Flow::Record(fields) => queue.extend(fields.iter().map(|(_, f)| f)),
                }
            }
        }
        read.into_iter().map(|i| self.calls[i].callee).collect()
    }
}
