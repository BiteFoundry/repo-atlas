use super::*;

/// A tool route written by hand: `ToolRoute::new_dyn(Tool::new("x", "…", schema), |c| …)`,
/// `with_route((tool, Self::x))`, `with_route(Self::x.name("x").description("…"))`.
#[derive(Debug)]
pub(super) struct ManualRoute {
    /// where the route is made: the name of `new`, `new_dyn` or `with_route`
    at: Pos,
    name: String,
    desc: Option<String>,
    /// the code that runs the tool
    call: Range,
    /// that code names a function (`Self::x`, `run_x`) rather than being a closure
    path: bool,
}

/// A tool registered by its type: `with_async_tool::<T>()`, `with_sync_tool::<T>()`.
#[derive(Debug)]
pub(super) struct TypeRoute {
    /// where `with_async_tool` is written
    at: Pos,
    /// where the type's last segment is written, and that segment
    ty_at: Pos,
    ty: String,
}

/// `impl ToolBase for T` (the literals of `name()` and `description()`) or
/// `impl AsyncTool<S> for T` (where `invoke` is written).
#[derive(Debug)]
pub(super) struct ToolImpl {
    ty_at: Pos,
    ty: String,
    name: Option<String>,
    desc: Option<String>,
    invoke: Option<Pos>,
}

struct Manual<'ast, 't> {
    lines: &'t [&'t str],
    /// per function being visited: the `let` names seen so far and what they are set to
    lets: Vec<HashMap<String, Vec<(Pos, &'ast syn::Expr)>>>,
    routes: Vec<ManualRoute>,
    types: Vec<TypeRoute>,
    impls: Vec<ToolImpl>,
}

impl AstFacts {
    pub(super) fn collect_manual(&mut self, file: &syn::File, lines: &[&str]) {
        use syn::visit::Visit as _;
        let mut v = Manual {
            lines,
            lets: Vec::new(),
            routes: Vec::new(),
            types: Vec::new(),
            impls: Vec::new(),
        };
        v.visit_file(file);
        self.routes = v.routes;
        self.types = v.types;
        self.impls = v.impls;
    }
}

/// The text of a string literal, also when it is converted on the spot: `"x"`, `"x".into()`,
/// `Cow::Borrowed("x")`, `Some("x".to_string())`, a block whose value is one of these.
pub(super) fn lit_str(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Paren(p) => lit_str(&p.expr),
        syn::Expr::Group(g) => lit_str(&g.expr),
        syn::Expr::Reference(r) => lit_str(&r.expr),
        syn::Expr::Block(b) => block_value(&b.block).and_then(lit_str),
        syn::Expr::MethodCall(m)
            if m.args.is_empty()
                && ["into", "to_string", "to_owned", "into_owned"]
                    .contains(&m.method.to_string().as_str()) =>
        {
            lit_str(&m.receiver)
        }
        syn::Expr::Call(c) if c.args.len() == 1 => match &*c.func {
            syn::Expr::Path(p)
                if p.path.segments.last().is_some_and(|s| {
                    ["Some", "Borrowed", "Owned", "from"].contains(&s.ident.to_string().as_str())
                }) =>
            {
                lit_str(&c.args[0])
            }
            _ => None,
        },
        _ => None,
    }
}

/// The last expression of a block, its value.
fn block_value(b: &syn::Block) -> Option<&syn::Expr> {
    match b.stmts.last()? {
        syn::Stmt::Expr(e, None) => Some(e),
        _ => None,
    }
}

/// The last segment of a path expression: `ToolRoute::<S>::new_dyn` → `new_dyn`.
fn path_segs(e: &syn::Expr) -> Vec<String> {
    match e {
        syn::Expr::Path(p) => p
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// The last segment of a type's path and where it is written.
fn type_last(t: &syn::Type) -> Option<&syn::Ident> {
    match t {
        syn::Type::Path(p) => p.path.segments.last().map(|s| &s.ident),
        syn::Type::Reference(r) => type_last(&r.elem),
        syn::Type::Paren(p) => type_last(&p.elem),
        syn::Type::Group(g) => type_last(&g.elem),
        _ => None,
    }
}

impl<'ast> Manual<'ast, '_> {
    fn pos(&self, lc: proc_macro2::LineColumn) -> Pos {
        span_pos(self.lines, lc)
    }

    fn range(&self, e: &impl syn::spanned::Spanned) -> Range {
        let s = e.span();
        Range {
            start: self.pos(s.start()),
            end: self.pos(s.end()),
        }
    }

    /// The name and description of a tool's attributes: `Tool::new("x", "…", schema)` or any call
    /// whose first arguments are literals (`make_tool::<P>("x", "…")`), `Tool { name: …, description:
    /// … }`, a `let` name set to one of these earlier in the function, and methods on them
    /// (`Tool::new(…).with_annotations(…)`).
    fn tool_attr(&self, e: &syn::Expr, at: Pos, depth: usize) -> Option<(String, Option<String>)> {
        if depth > 4 {
            return None;
        }
        match e {
            syn::Expr::Paren(p) => self.tool_attr(&p.expr, at, depth),
            syn::Expr::Group(g) => self.tool_attr(&g.expr, at, depth),
            syn::Expr::Reference(r) => self.tool_attr(&r.expr, at, depth),
            syn::Expr::MethodCall(m) => self.tool_attr(&m.receiver, at, depth),
            syn::Expr::Call(c) => {
                let mut args = c.args.iter();
                let name = lit_str(args.next()?)?;
                Some((name, args.next().and_then(lit_str)))
            }
            syn::Expr::Struct(s) if s.path.segments.last()?.ident == "Tool" => {
                let field = |n: &str| {
                    s.fields.iter().find_map(|f| match &f.member {
                        syn::Member::Named(i) if i == n => lit_str(&f.expr),
                        _ => None,
                    })
                };
                Some((field("name")?, field("description")))
            }
            syn::Expr::Path(p) => {
                let id = p.path.get_ident()?.to_string();
                let (_, init) = self
                    .lets
                    .last()?
                    .get(&id)?
                    .iter()
                    .rev()
                    .find(|(p, _)| *p < at)?;
                self.tool_attr(init, at, depth + 1)
            }
            _ => None,
        }
    }

    fn with_route(&mut self, at: Pos, arg: &syn::Expr) {
        match arg {
            // `(Tool::new("x", …), Self::x)`
            syn::Expr::Tuple(t) if t.elems.len() == 2 => {
                if let Some((name, desc)) = self.tool_attr(&t.elems[0], at, 0) {
                    self.routes.push(ManualRoute {
                        at,
                        name,
                        desc,
                        call: self.range(&t.elems[1]),
                        path: matches!(t.elems[1], syn::Expr::Path(_)),
                    });
                }
            }
            // `Self::x.name("x").description("…")`
            e @ syn::Expr::MethodCall(_) => {
                let (mut name, mut desc, mut e) = (None, None, e);
                while let syn::Expr::MethodCall(c) = e {
                    let lit = c.args.first().and_then(lit_str);
                    match c.method.to_string().as_str() {
                        "name" => name = lit,
                        "description" => desc = lit,
                        _ => {}
                    }
                    e = &c.receiver;
                }
                if let (Some(name), syn::Expr::Path(_)) = (name, e) {
                    self.routes.push(ManualRoute {
                        at,
                        name,
                        desc,
                        call: self.range(e),
                        path: true,
                    });
                }
            }
            _ => {}
        }
    }

    fn in_fn(&mut self, visit: impl FnOnce(&mut Self)) {
        self.lets.push(HashMap::new());
        visit(self);
        self.lets.pop();
    }
}

impl<'ast> syn::visit::Visit<'ast> for Manual<'ast, '_> {
    fn visit_item_fn(&mut self, i: &'ast syn::ItemFn) {
        self.in_fn(|v| syn::visit::visit_item_fn(v, i));
    }

    fn visit_impl_item_fn(&mut self, i: &'ast syn::ImplItemFn) {
        self.in_fn(|v| syn::visit::visit_impl_item_fn(v, i));
    }

    fn visit_local(&mut self, l: &'ast syn::Local) {
        syn::visit::visit_local(self, l);
        let mut pat = &l.pat;
        if let syn::Pat::Type(t) = pat {
            pat = &t.pat;
        }
        if let (syn::Pat::Ident(id), Some(init)) = (pat, &l.init) {
            use syn::spanned::Spanned;
            let at = self.pos(l.span().end());
            if let Some(m) = self.lets.last_mut() {
                m.entry(id.ident.to_string())
                    .or_default()
                    .push((at, &init.expr));
            }
        }
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        let segs = path_segs(&c.func);
        if let [.., route, new] = segs.as_slice()
            && route == "ToolRoute"
            && (new == "new" || new == "new_dyn")
            && c.args.len() == 2
            && let syn::Expr::Path(p) = &*c.func
            && let Some(last) = p.path.segments.last()
        {
            let at = self.pos(last.ident.span().start());
            if let Some((name, desc)) = self.tool_attr(&c.args[0], at, 0) {
                self.routes.push(ManualRoute {
                    at,
                    name,
                    desc,
                    call: self.range(&c.args[1]),
                    path: matches!(c.args[1], syn::Expr::Path(_)),
                });
            }
        }
        syn::visit::visit_expr_call(self, c);
    }

    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        let method = m.method.to_string();
        let at = self.pos(m.method.span().start());
        if method == "with_route" && m.args.len() == 1 {
            self.with_route(at, &m.args[0]);
        }
        if (method == "with_async_tool" || method == "with_sync_tool")
            && let Some(tf) = &m.turbofish
            && let Some(syn::GenericArgument::Type(t)) = tf.args.first()
            && let Some(id) = type_last(t)
        {
            self.types.push(TypeRoute {
                at,
                ty_at: self.pos(id.span().start()),
                ty: id.to_string(),
            });
        }
        syn::visit::visit_expr_method_call(self, m);
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        let tr = i
            .trait_
            .as_ref()
            .and_then(|(_, p, _)| p.segments.last())
            .map(|s| s.ident.to_string());
        if let (Some(tr), Some(id)) = (tr, type_last(&i.self_ty))
            && ["ToolBase", "AsyncTool", "SyncTool"].contains(&tr.as_str())
        {
            let fns = || {
                i.items.iter().filter_map(|it| match it {
                    syn::ImplItem::Fn(f) => Some(f),
                    _ => None,
                })
            };
            let lit = |n: &str| {
                fns()
                    .find(|f| f.sig.ident == n)
                    .and_then(|f| block_value(&f.block))
                    .and_then(lit_str)
            };
            let invoke = fns()
                .find(|f| f.sig.ident == "invoke")
                .map(|f| self.pos(f.sig.ident.span().start()));
            self.impls.push(ToolImpl {
                ty_at: self.pos(id.span().start()),
                ty: id.to_string(),
                name: lit("name"),
                desc: lit("description"),
                invoke,
            });
        }
        syn::visit::visit_item_impl(self, i);
    }
}

/// A tool [`manual`] found: the handler (none: the tool runs in place) and where it is registered.
struct HandTool {
    name: String,
    root: Option<usize>,
    desc: Option<String>,
    reg: String,
}

fn route_tool(ctx: &Ctx, doc: usize, r: &ManualRoute) -> HandTool {
    let mut fns: Vec<usize> = Vec::new();
    for (_, i) in ctx.functions_in(doc, r.call) {
        if !fns.contains(&i) {
            fns.push(i);
        }
    }
    // a closure that does more than call one function runs the tool in place
    let root = match fns.as_slice() {
        [i] => Some(*i),
        [i, ..] if r.path => Some(*i),
        _ => None,
    };
    let file = &ctx.ix.documents[doc].path;
    let reg = format!("{file}:{}", r.at.line + 1);
    let (name, desc) = (r.name.clone(), r.desc.clone());
    HandTool {
        name,
        root,
        desc,
        reg,
    }
}

fn type_tool(
    ctx: &Ctx,
    doc: usize,
    t: &TypeRoute,
    impls: &[(usize, &ToolImpl)],
) -> Option<HandTool> {
    // the impls of the same type: by its SCIP symbol, by name when either has none
    let sym = ctx.symbol_at(doc, t.ty_at);
    let same: Vec<_> = impls
        .iter()
        .filter(|(d, i)| match (sym, ctx.symbol_at(*d, i.ty_at)) {
            (Some(a), Some(b)) => a == b,
            _ => i.ty == t.ty,
        })
        .collect();
    let name = same.iter().find_map(|(_, i)| i.name.clone())?;
    let desc = same.iter().find_map(|(_, i)| i.desc.clone());
    let root = same
        .iter()
        .find_map(|(d, i)| i.invoke.and_then(|at| ctx.def_at(*d, at)));
    let file = &ctx.ix.documents[doc].path;
    let reg = format!("{file}:{}", t.at.line + 1);
    Some(HandTool {
        name,
        root,
        desc,
        reg,
    })
}

/// Tools added to an rmcp `ToolRouter` by hand (docs/BUILD-GUIDE.md 2.2). A route counts where it
/// is made, outside tests; its name has to be a literal.
pub(super) fn manual(ctx: &Ctx, f: &mut Found, seen: &mut HashSet<String>) {
    let mut routes = Vec::new();
    let mut types = Vec::new();
    let mut impls = Vec::new();
    for (doc, syn) in ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(doc, s)| Some((doc, s.as_ref()?)))
    {
        routes.extend(syn.mcp.routes.iter().map(|r| (doc, r)));
        types.extend(syn.mcp.types.iter().map(|t| (doc, t)));
        impls.extend(syn.mcp.impls.iter().map(|i| (doc, i)));
    }
    let in_graph = |doc: usize, at: Pos| ctx.enclosing(doc, at).is_some_and(|i| ctx.is_graph(i));
    // by (doc, where), so that they come in source order
    let mut out: Vec<((usize, Pos), HandTool)> = Vec::new();
    for (doc, r) in routes {
        if !in_graph(doc, r.at) {
            continue;
        }
        out.push(((doc, r.at), route_tool(ctx, doc, r)));
    }
    for (doc, t) in types {
        if !in_graph(doc, t.at) {
            continue;
        }
        if let Some(tool) = type_tool(ctx, doc, t, &impls) {
            out.push(((doc, t.at), tool));
        }
    }
    out.sort_by_key(|(at, _)| *at);
    for (
        _,
        HandTool {
            name,
            root,
            desc,
            reg,
        },
    ) in out
    {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(root) = root else {
            f.report.inline_handlers.push(format!("MCP {name} {reg}"));
            continue;
        };
        let desc = desc
            .as_deref()
            .and_then(atlas_common::source::first_sentence)
            .or_else(|| ctx.summary(root));
        push(ctx, f, name, root, desc, reg);
    }
}
