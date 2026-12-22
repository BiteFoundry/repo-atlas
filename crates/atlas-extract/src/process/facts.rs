use super::*;

pub(super) struct ProcessSymbol<'a> {
    raw: &'a str,
    pub(super) symbol: Symbol,
}

impl<'a> ProcessSymbol<'a> {
    pub(super) fn parse(raw: &'a str) -> Option<Self> {
        Some(Self {
            raw,
            symbol: Symbol::parse(raw)?,
        })
    }

    pub(super) fn current_exe(&self) -> bool {
        self.symbol.package == "std"
            && matches!(self.symbol.descriptors.as_slice(),
            [Desc::Namespace(ns), Desc::Method(m, _)] if ns == "env" && m == "current_exe")
    }

    pub(super) fn command_method(&self, name: &str) -> bool {
        let s = &self.symbol;
        s.package == "std"
            && s.impl_of() == Some(("Command", None))
            && s.method() == Some(name)
            && matches!(s.descriptors.first(), Some(Desc::Namespace(n)) if n == "process")
    }

    pub(super) fn command_exec(&self, name: &str) -> bool {
        is_exec(name) && self.command_method(name)
    }

    pub(super) fn command_stdio(&self, name: &str) -> bool {
        matches!(name, "stdin" | "stdout" | "stderr") && self.command_method(name)
    }

    pub(super) fn wrapper_call(&self) -> bool {
        matches!(self.symbol.package.as_str(), "core" | "std") && self.raw.ends_with("Option#Some#")
    }

    pub(super) fn passthrough_method(&self, name: &str) -> bool {
        let s = &self.symbol;
        if s.method() != Some(name) {
            return false;
        }
        match s.package.as_str() {
            "core" | "std" => {
                name == "filter"
                    && matches!(s.descriptors.first(), Some(Desc::Namespace(n)) if n == "option")
                    && s.impl_of()
                        .is_some_and(|(ty, tr)| tr.is_none() && ty.starts_with("Option<"))
            }
            "anyhow" => {
                matches!(name, "context" | "with_context")
                    && (self.raw.contains("Context#")
                        || s.impl_of()
                            .is_some_and(|(_, tr)| tr.is_some_and(|t| t.starts_with("Context<"))))
            }
            _ => false,
        }
    }
}

/// The methods of a command that run it.
pub(super) const EXECS: [&str; 3] = ["spawn", "status", "output"];

pub(super) fn is_exec(name: &str) -> bool {
    EXECS.contains(&name)
}

impl Facts<'_, '_> {
    /// The function `symbol` at `at` names, if its calls are followed from the code there.
    pub(super) fn callee(&self, symbol: &str, doc: usize, at: Pos, product: bool) -> Option<usize> {
        let ctx = self.ctx;
        ctx.resolve(symbol, doc, at)
            .filter(|&f| self.funcs.contains(&f) && ctx.is_graph(f) == product)
    }

    pub(super) fn external(&self, symbol: Option<&ProcessSymbol>) -> bool {
        symbol.is_none_or(|s| !self.members.contains(s.symbol.package.as_str()))
    }

    /// Whether a call without arguments of the method `name`, with this symbol, runs a process.
    pub(super) fn runs(&self, symbol: Option<&ProcessSymbol>, name: &str, product: bool) -> bool {
        is_exec(name)
            && (symbol.is_some_and(|s| s.command_exec(name)) || (!product && self.external(symbol)))
    }
}

pub(super) fn words(path: &syn::Path) -> Vec<String> {
    path.segments.iter().map(|s| s.ident.to_string()).collect()
}

pub(super) fn cargo_bin(expr: &Expr) -> Option<String> {
    let name = match expr {
        Expr::Macro(m)
            if m.mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "env" || s.ident == "option_env") =>
        {
            literal_str(macro_args(&m.mac)?.first()?)?
        }
        Expr::Call(c)
            if matches!(&*c.func, Expr::Path(p) if {
                let path = words(&p.path);
                matches!(path.last().map(String::as_str), Some("var" | "var_os"))
                    && (path.len() == 1 || path[path.len() - 2] == "env")
            }) =>
        {
            literal_str(c.args.first()?)?
        }
        _ => return None,
    };
    let name = name.strip_prefix("CARGO_BIN_EXE_")?;
    (!name.is_empty()).then(|| name.to_owned())
}

pub(super) fn macro_args(
    mac: &syn::Macro,
) -> Option<syn::punctuated::Punctuated<Expr, syn::Token![,]>> {
    mac.parse_body_with(syn::punctuated::Punctuated::parse_terminated)
        .ok()
}

pub(super) fn peeled(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(p) => peeled(&p.expr),
        Expr::Group(g) => peeled(&g.expr),
        Expr::Reference(r) => peeled(&r.expr),
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => peeled(&u.expr),
        _ => expr,
    }
}

pub(super) fn literal_str(expr: &Expr) -> Option<String> {
    match peeled(expr) {
        Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        _ => None,
    }
}

fn const_bin(expr: &Expr) -> Option<String> {
    match peeled(expr) {
        Expr::Call(c) if matches!(&*c.func, Expr::Path(p) if transparent_ctor(&words(&p.path)).0) => {
            const_bin(c.args.first()?)
        }
        Expr::MethodCall(m) if bin_passthrough(&m.method.to_string()) => const_bin(&m.receiver),
        e @ Expr::Macro(_) => cargo_bin(e),
        _ => None,
    }
}

fn process_ref(symbol: &str) -> bool {
    if symbol.ends_with("current_exe().") {
        ProcessSymbol::parse(symbol).is_some_and(|s| s.current_exe())
    } else {
        symbol.contains("Command]")
            && ProcessSymbol::parse(symbol).is_some_and(|s| {
                ["new", "spawn", "status", "output"]
                    .into_iter()
                    .any(|n| s.command_method(n))
            })
    }
}

fn connected_functions(ctx: &Ctx, out: &[Vec<Site>], mut queue: Vec<usize>) -> HashSet<usize> {
    let mut funcs: HashSet<_> = queue.iter().copied().collect();
    let mut callers = vec![Vec::new(); out.len()];
    for (from, sites) in out.iter().enumerate() {
        for s in sites {
            callers[s.to].push(from);
        }
    }
    while let Some(f) = queue.pop() {
        let neighbors = out[f]
            .iter()
            .map(|s| s.to)
            .chain(callers[f].iter().copied());
        queue.extend(
            neighbors.filter(|&next| ctx.is_graph(f) == ctx.is_graph(next) && funcs.insert(next)),
        );
    }
    funcs
}

pub(super) fn collect_facts<'a, 'b>(
    input: &crate::SiteInputs<'b, 'a>,
    out: &[Vec<Site>],
) -> Facts<'a, 'b> {
    let ctx = input.ctx;
    let mut test_docs = HashSet::new();
    let mut product_docs = HashSet::new();
    let mut bins = HashMap::new();
    let mut strings = HashMap::new();
    for (di, doc) in ctx.ix.documents.iter().enumerate() {
        let Some(syntax) = ctx.syntax[di].as_ref().filter(|_| !input.skip_doc[di]) else {
            continue;
        };
        if doc.refs.iter().any(|r| process_ref(&r.symbol)) {
            product_docs.insert(di);
            test_docs.insert(di);
        }
        if syntax
            .strings
            .iter()
            .any(|(_, s)| s.starts_with("CARGO_BIN_EXE_"))
            || syntax.calls.iter().any(|c| c.method && is_exec(&c.name))
                && ctx.text(di).is_some_and(|t| t.contains("Command"))
        {
            test_docs.insert(di);
        }
        if syntax.consts.is_empty() {
            continue;
        }
        let Some(text) = ctx.text(di) else { continue };
        let lines: Vec<_> = text.lines().collect();
        for c in &syntax.consts {
            let Some(def) = doc.defs.iter().find(|d| d.at == c.at) else {
                continue;
            };
            let Some(expr) = crate::source::cut(&lines, c.init)
                .and_then(|t| syn::parse_str::<Expr>(&t.code).ok())
            else {
                continue;
            };
            if let Some(value) = literal_str(&expr) {
                strings.insert(def.symbol.as_ref(), value);
            }
            if let Some(bin) = const_bin(&expr)
                && let Some(pkg) = ctx.ws.package_of(&doc.path)
            {
                bins.insert(
                    def.symbol.as_ref(),
                    Origin::CargoBinExe(pkg.name.clone(), bin),
                );
            }
        }
        proc_macro2::extra::invalidate_current_thread_spans();
    }
    let queue: Vec<_> = ctx
        .defs
        .iter()
        .enumerate()
        .filter_map(|(f, d)| {
            let doc = &ctx.ix.documents[d.doc];
            let related = if ctx.is_graph(f) {
                product_docs.contains(&d.doc)
            } else {
                test_docs.contains(&d.doc) || {
                    let start = doc.refs.partition_point(|r| r.at < d.range.start);
                    doc.refs[start..]
                        .iter()
                        .take_while(|r| d.range.contains(r.at))
                        .any(|r| bins.contains_key(r.symbol.as_ref()))
                }
            };
            (related && !input.skip_doc[d.doc]).then_some(f)
        })
        .collect();
    let funcs = connected_functions(ctx, out, queue);
    Facts {
        ctx,
        members: input.members,
        funcs,
        strings,
        bins,
    }
}
