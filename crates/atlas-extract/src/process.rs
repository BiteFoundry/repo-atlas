//! Tracks executable origins, command construction and execution across workspace calls.
use crate::adapters::CliSubcommand;
use crate::index::{Kind, Pos};
use crate::symbol::{Desc, Symbol};
use crate::{Ctx, EdgeKind, Role, Site};
use atlas_common::config::CommandConfig;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, Pat, Stmt};

const ARGV_MAX: usize = 16;
const CALL_DEPTH: usize = 8;
// None means the executable is known independently of its dynamic argv.
type Argvs = Option<Vec<Vec<String>>>;
type Flows = Vec<Flow>;
type Locals = HashMap<String, Local>;
type Args = Vec<Input>;

#[derive(Debug, Default)]
pub(crate) struct ProcessResult {
    pub test_edges: Vec<(usize, Site)>,
    pub product_edges: Vec<(usize, Site)>,
    pub exec_sites: HashSet<(usize, usize)>,
    test_dispatch: HashMap<(usize, usize), BTreeSet<usize>>,
    pub unresolved: BTreeSet<(usize, Pos)>,
    pub unresolved_tests: HashSet<usize>,
}

impl ProcessResult {
    pub fn entries(&self, test: usize, site: &Site) -> impl Iterator<Item = usize> {
        let dispatch = self.test_dispatch.get(&(test, site.to)).filter(|_| {
            site.kind == EdgeKind::Spawn && site.via.as_ref().is_some_and(|v| v.starts_with("bin:"))
        });
        dispatch
            .into_iter()
            .flatten()
            .copied()
            .chain(dispatch.is_none().then_some(site.to))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
enum Rule {
    #[default]
    CargoBinExe,
    CurrentExe,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Origin {
    CargoBinExe(String, String),
    CurrentExe(usize),
    External,
    Param(usize, bool),
    Dynamic,
}

/// Operations on an executable, command, or command factory. A call result is evaluated with
/// the same arguments used by the caller, including the literal argv inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Flow {
    Exe(Origin),
    Param(usize),
    Return(usize),
    Command(Flows),
    Arg(Flows, Step, bool), // In-place writes also preserve non-command local values.
    Factory(Flows),
    Invoke(Flows),
    Record(Vec<(String, Flows)>),
    Field(Flows, String),
    Filter(Flows, bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Exe(Origin),
    Command(Origin, Argvs, bool),
    Factory(Origin, Argvs),
    Record(Vec<(String, Vec<Value>)>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Literal<T> {
    Known(Vec<T>),
    Param(usize),
    #[default]
    Dynamic,
}

impl<T: Clone + PartialEq> Literal<T> {
    fn merge(&mut self, other: Self) {
        match (&mut *self, other) {
            (Self::Known(a), Self::Known(b)) => {
                extend(a, b);
                if a.len() > ARGV_MAX {
                    *self = Self::Dynamic;
                }
            }
            (a, b) if *a == b => {}
            _ => *self = Self::Dynamic,
        }
    }
}

#[derive(Clone, Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Local {
    flow: Flows,
    arg: Literal<String>,
    args: Literal<Vec<String>>,
    mutable: bool,
}

#[derive(Clone, Default)]
struct Input {
    values: Vec<Value>,
    arg: Option<Vec<String>>,
    args: Argvs,
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Call {
    callee: usize,
    args: Vec<Local>,
}

#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Body {
    calls: Vec<Call>,
    returns: Flows,
    execs: Vec<(Pos, Flows, bool)>,
    rule: Rule,
    arity: usize,
}

fn extend<T: PartialEq>(dest: &mut Vec<T>, values: impl IntoIterator<Item = T>) {
    for value in values {
        if !dest.contains(&value) {
            dest.push(value);
        }
    }
}

fn append_args(base: Argvs, args: Argvs) -> Argvs {
    let (base, args) = (base?, args?);
    let mut result = Vec::new();
    for prefix in base {
        for suffix in &args {
            if result.len() >= ARGV_MAX {
                return None;
            }
            extend(
                &mut result,
                [prefix.iter().chain(suffix).cloned().collect()],
            );
        }
    }
    (!result.is_empty()).then_some(result)
}

struct ProcessSymbol<'a> {
    raw: &'a str,
    symbol: Symbol,
}

impl<'a> ProcessSymbol<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        Some(Self {
            raw,
            symbol: Symbol::parse(raw)?,
        })
    }

    fn current_exe(&self) -> bool {
        self.symbol.package == "std"
            && matches!(self.symbol.descriptors.as_slice(),
            [Desc::Namespace(ns), Desc::Method(m, _)] if ns == "env" && m == "current_exe")
    }

    fn command_method(&self, name: &str) -> bool {
        let s = &self.symbol;
        s.package == "std"
            && s.impl_of() == Some(("Command", None))
            && s.method() == Some(name)
            && matches!(s.descriptors.first(), Some(Desc::Namespace(n)) if n == "process")
    }

    fn command_exec(&self, name: &str) -> bool {
        is_exec(name) && self.command_method(name)
    }

    fn command_stdio(&self, name: &str) -> bool {
        matches!(name, "stdin" | "stdout" | "stderr") && self.command_method(name)
    }

    fn wrapper_call(&self) -> bool {
        matches!(self.symbol.package.as_str(), "core" | "std") && self.raw.ends_with("Option#Some#")
    }

    fn passthrough_method(&self, name: &str) -> bool {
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

fn is_exec(name: &str) -> bool {
    matches!(name, "spawn" | "status" | "output")
}

fn words(path: &syn::Path) -> Vec<String> {
    path.segments.iter().map(|s| s.ident.to_string()).collect()
}

fn cargo_bin(expr: &Expr) -> Option<String> {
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

fn macro_args(mac: &syn::Macro) -> Option<syn::punctuated::Punctuated<Expr, syn::Token![,]>> {
    mac.parse_body_with(syn::punctuated::Punctuated::parse_terminated)
        .ok()
}

fn transparent_ctor(path: &[String]) -> (bool, bool) {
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

fn bin_passthrough(name: &str) -> bool {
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

fn peeled(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(p) => peeled(&p.expr),
        Expr::Group(g) => peeled(&g.expr),
        Expr::Reference(r) => peeled(&r.expr),
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => peeled(&u.expr),
        _ => expr,
    }
}

fn literal_str(expr: &Expr) -> Option<String> {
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

fn root_ident(expr: &Expr) -> Option<String> {
    match peeled(expr) {
        Expr::Path(p) if p.qself.is_none() => p.path.get_ident().map(ToString::to_string),
        Expr::MethodCall(m) => root_ident(&m.receiver),
        _ => None,
    }
}

fn merge_locals(dest: &mut Locals, src: Locals) {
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

fn restore(locals: &mut Locals, saved: &Locals, name: String) {
    if let Some(local) = saved.get(&name) {
        locals.insert(name, local.clone());
    } else {
        locals.remove(&name);
    }
}

struct Facts<'a, 'b> {
    ctx: &'b Ctx<'a>,
    members: &'b HashSet<&'b str>,
    funcs: HashSet<usize>,
    strings: HashMap<&'a str, String>,
    bins: HashMap<&'a str, Origin>,
}

struct Lower<'a, 'b> {
    facts: &'b Facts<'a, 'b>,
    lines: &'b [&'b str],
    doc: usize,
    function: usize,
    locals: Locals,
    body: Body,
}

impl Lower<'_, '_> {
    fn pos(&self, span: proc_macro2::Span) -> Pos {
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

    fn symbol(&self, at: Pos) -> Option<&str> {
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

    fn literals(&self, expr: &Expr) -> Literal<Vec<String>> {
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

    fn local(&mut self, expr: &Expr) -> Local {
        Local {
            arg: self.literal(expr),
            args: self.literals(expr),
            flow: self.expr(expr),
            mutable: false,
        }
    }

    fn bind(&mut self, pat: &Pat, mut local: Local, declared: &mut Vec<String>) {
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

    fn block(&mut self, block: &syn::Block) -> Flows {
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

    fn callee(&self, at: Pos) -> Option<usize> {
        let sym = self.symbol(at)?;
        self.facts.ctx.resolve(sym, self.doc, at).filter(|&f| {
            self.facts.funcs.contains(&f)
                && self.facts.ctx.is_graph(f) == (self.body.rule == Rule::CurrentExe)
        })
    }

    fn call(&mut self, callee: usize, args: Vec<Local>) -> Flows {
        let index = self.body.calls.len();
        self.body.calls.push(Call { callee, args });
        vec![Flow::Return(index)]
    }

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
            let latent = product
                && self.facts.ctx.syntax[self.doc]
                    .as_ref()
                    .is_some_and(|s| s.let_closure_ranges.iter().any(|r| r.contains(at)));
            if !latent {
                self.body.execs.push((at, recv.flow, verified));
            }
            return vec![];
        }
        if let Some(callee) = self.callee(at) {
            return self.call(callee, std::iter::once(recv).chain(args).collect());
        }
        if product
            && symbol.is_some_and(|s| {
                s.passthrough_method(&name)
                    || s.command_stdio(&name)
                    || (matches!(s.symbol.package.as_str(), "core" | "std")
                        && matches!(name.as_str(), "unwrap" | "expect"))
            })
        {
            return recv.flow;
        }
        if (product && !symbol.is_some_and(|s| s.command_method(&name))) || (!product && !external)
        {
            return vec![];
        }
        let step = match (name.as_str(), args.as_slice()) {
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
        if !product && bin_passthrough(&name) {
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
        if let [arg] = args.as_slice() {
            let is_command = sym.map_or_else(
                || {
                    !product
                        && (path == ["Command", "new"]
                            || path == ["std", "process", "Command", "new"])
                },
                |_| parsed.as_ref().is_some_and(|s| s.command_method("new")),
            );
            if is_command {
                let flow = if arg.flow.is_empty() && matches!(arg.arg, Literal::Known(_)) {
                    vec![Flow::Exe(Origin::External)]
                } else {
                    arg.flow.clone()
                };
                return vec![Flow::Command(flow)];
            }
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

    fn expr(&mut self, expr: &Expr) -> Flows {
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
        match expr {
            Expr::Path(p) => {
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
            Expr::Match(m) => {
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
            Expr::ForLoop(f) => {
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
            Expr::Closure(c) => self.closure(c),
            Expr::Return(r) => {
                if let Some(expr) = &r.expr {
                    let vals = self.expr(expr);
                    extend(&mut self.body.returns, vals);
                }
                vec![]
            }
            Expr::Struct(s) if product => {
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

    fn closure(&mut self, c: &syn::ExprClosure) -> Flows {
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

    fn finish_loop(&mut self, entry: Locals, may_skip: bool) {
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

fn strings_as_args(strings: Option<Vec<String>>) -> Argvs {
    Some(strings?.into_iter().map(|arg| vec![arg]).collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Arg(Literal<String>),
    Args(Literal<Vec<String>>),
    Pass,
}

fn resolve_literal<T: Clone>(
    lit: &Literal<T>,
    env: &[Input],
    get: impl Fn(&Input) -> &Option<Vec<T>>,
) -> Option<Vec<T>> {
    match lit {
        Literal::Known(v) => Some(v.clone()),
        Literal::Param(i) => get(env.get(*i)?).clone(),
        Literal::Dynamic => None,
    }
}

#[derive(Default, Clone)]
struct Summary {
    returns: Vec<Value>,
    execs: Vec<Value>,
}

struct Eval<'a> {
    bodies: &'a HashMap<usize, Body>,
    summaries: Option<&'a HashMap<usize, Summary>>,
}

impl Eval<'_> {
    fn inputs(&self, body: &Body, call: &Call, env: &[Input], depth: usize) -> Args {
        call.args
            .iter()
            .map(|local| Input {
                values: self.values(body, &local.flow, env, depth),
                arg: resolve_literal(&local.arg, env, |i| &i.arg),
                args: resolve_literal(&local.args, env, |i| &i.args),
            })
            .collect()
    }

    fn values(&self, body: &Body, flows: &[Flow], env: &[Input], depth: usize) -> Vec<Value> {
        let mut result = Vec::new();
        for flow in flows {
            extend(&mut result, self.value(body, flow, env, depth));
        }
        result
    }

    fn value(&self, body: &Body, flow: &Flow, env: &[Input], depth: usize) -> Vec<Value> {
        let get = |child| self.values(body, child, env, depth);
        match flow {
            Flow::Exe(origin) => vec![Value::Exe(origin.clone())],
            Flow::Param(i) => env.get(*i).map_or_else(Vec::new, |i| i.values.clone()),
            Flow::Return(i) => {
                if depth >= CALL_DEPTH {
                    return vec![];
                }
                let call = &body.calls[*i];
                if let Some(summaries) = self.summaries {
                    let Some(sum) = summaries
                        .get(&call.callee)
                        .filter(|s| !s.returns.is_empty())
                    else {
                        return vec![];
                    };
                    let args = self.inputs(body, call, env, depth + 1);
                    return sum
                        .returns
                        .iter()
                        .flat_map(|v| instantiate(v, &args))
                        .collect();
                }
                let Some(next) = self.bodies.get(&call.callee) else {
                    return vec![];
                };
                // A product wrapper must return a single proven executable or factory.
                if next.returns.is_empty()
                    || (next.rule == Rule::CurrentExe && next.returns.len() > 1)
                {
                    return vec![];
                }
                self.values(
                    next,
                    &next.returns,
                    &self.inputs(body, call, env, depth + 1),
                    depth + 1,
                )
            }
            Flow::Command(exe) => {
                let argv = self.summaries.is_none().then(|| vec![vec![]]);
                let mut origins: Vec<_> = get(exe)
                    .into_iter()
                    .filter_map(|v| match v {
                        Value::Exe(origin) => Some(origin),
                        _ => None,
                    })
                    .collect();
                if origins.is_empty() {
                    origins.push(Origin::Dynamic);
                }
                origins
                    .into_iter()
                    .map(|origin| Value::Command(origin, argv.clone(), false))
                    .collect()
            }
            Flow::Arg(receiver, step, local) => {
                let args = if self.summaries.is_some() {
                    None
                } else {
                    match step {
                        Step::Arg(lit) => strings_as_args(resolve_literal(lit, env, |i| &i.arg)),
                        Step::Args(lit) => resolve_literal(lit, env, |i| &i.args),
                        Step::Pass => Some(vec![vec![]]),
                    }
                };
                get(receiver)
                    .into_iter()
                    .filter_map(|v| match v {
                        Value::Command(origin, argv, _) => Some(Value::Command(
                            origin,
                            append_args(argv, args.clone()),
                            false,
                        )),
                        other => local.then_some(other),
                    })
                    .collect()
            }
            Flow::Factory(child) | Flow::Invoke(child) => get(child)
                .into_iter()
                .filter_map(|v| match v {
                    Value::Command(origin, argv, _) if matches!(flow, Flow::Factory(_)) => {
                        Some(Value::Factory(origin, argv))
                    }
                    Value::Factory(origin, argv) if matches!(flow, Flow::Invoke(_)) => {
                        Some(Value::Command(origin, argv, true))
                    }
                    _ => None,
                })
                .collect(),
            Flow::Record(fields) => {
                let fields: Vec<_> = fields
                    .iter()
                    .filter_map(|(key, flow)| {
                        let v = get(flow);
                        (!v.is_empty()).then(|| (key.clone(), v))
                    })
                    .collect();
                if fields.is_empty() {
                    vec![]
                } else {
                    vec![Value::Record(fields)]
                }
            }
            Flow::Field(flow, key) => get(flow)
                .into_iter()
                .flat_map(|value| match value {
                    Value::Record(fields) => {
                        fields.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
                    }
                    _ => None,
                })
                .flatten()
                .collect(),
            Flow::Filter(flow, command) => get(flow)
                .into_iter()
                .filter(|value| {
                    if *command {
                        matches!(value, Value::Command(..))
                    } else {
                        matches!(value, Value::Exe(_))
                    }
                })
                .collect(),
        }
    }
}

fn instantiate(value: &Value, env: &[Input]) -> Vec<Value> {
    let (origin, cmd) = match value {
        Value::Exe(origin) => (origin, false),
        Value::Command(origin, ..) => (origin, true),
        _ => return vec![],
    };
    let &Origin::Param(i, from_command) = origin else {
        return vec![value.clone()];
    };
    env.get(i)
        .into_iter()
        .flat_map(|i| &i.values)
        .filter_map(|v| match v {
            Value::Exe(origin) if !from_command && cmd => {
                Some(Value::Command(origin.clone(), None, false))
            }
            Value::Exe(_) if !from_command => Some(v.clone()),
            Value::Command(..) if from_command => Some(v.clone()),
            _ => None,
        })
        .collect()
}

fn test_summaries(
    bodies: &HashMap<usize, Body>,
    sorted: &[usize],
    ctx: &Ctx,
) -> HashMap<usize, Summary> {
    let tests: Vec<_> = sorted
        .iter()
        .copied()
        .filter(|&f| !ctx.is_graph(f))
        .collect();
    let mut summaries = HashMap::new();
    loop {
        let eval = Eval {
            bodies,
            summaries: Some(&summaries),
        };
        let mut next = summaries.clone();
        let mut changed = false;
        for &f in &tests {
            let body = &bodies[&f];
            let env: Vec<_> = (0..body.arity)
                .map(|i| Input {
                    values: vec![
                        Value::Exe(Origin::Param(i, false)),
                        Value::Command(Origin::Param(i, true), None, false),
                    ],
                    ..Input::default()
                })
                .collect();
            let sum = next.entry(f).or_insert_with(Summary::default);
            let count = sum.returns.len() + sum.execs.len();
            extend(
                &mut sum.returns,
                eval.values(body, &body.returns, &env, 0)
                    .into_iter()
                    .filter(|v| matches!(v, Value::Exe(_) | Value::Command(..))),
            );
            for (_, receiver, _) in &body.execs {
                extend(
                    &mut sum.execs,
                    eval.values(body, receiver, &env, 0)
                        .into_iter()
                        .filter(|v| matches!(v, Value::Command(..))),
                );
            }
            for call in &body.calls {
                let Some(callee) = summaries.get(&call.callee) else {
                    continue;
                };
                let mut through_param = callee
                    .execs
                    .iter()
                    .filter(|v| matches!(v, Value::Command(Origin::Param(..), ..)))
                    .peekable();
                if through_param.peek().is_some() {
                    let args = eval.inputs(body, call, &env, 0);
                    extend(
                        &mut sum.execs,
                        through_param.flat_map(|v| instantiate(v, &args)),
                    );
                }
            }
            changed |= count != sum.returns.len() + sum.execs.len();
        }
        if !changed {
            return next;
        }
        summaries = next;
    }
}

fn collect_facts<'a, 'b>(input: &crate::SiteInputs<'b, 'a>, out: &[Vec<Site>]) -> Facts<'a, 'b> {
    let ctx = input.ctx;
    let mut test_docs = HashSet::new();
    let mut product_docs = HashSet::new();
    let mut bins = HashMap::new();
    let mut strings = HashMap::new();
    for (di, doc) in ctx.ix.documents.iter().enumerate() {
        let Some(syntax) = ctx.syntax[di].as_ref().filter(|_| !input.skip_doc[di]) else {
            continue;
        };
        if doc.refs.iter().any(|r| {
            if r.symbol.ends_with("current_exe().") {
                ProcessSymbol::parse(&r.symbol).is_some_and(|s| s.current_exe())
            } else {
                r.symbol.contains("Command]")
                    && ProcessSymbol::parse(&r.symbol).is_some_and(|s| {
                        ["new", "spawn", "status", "output"]
                            .into_iter()
                            .any(|n| s.command_method(n))
                    })
            }
        }) {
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
    let mut queue: Vec<_> = ctx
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
    Facts {
        ctx,
        members: input.members,
        funcs,
        strings,
        bins,
    }
}

fn lower_bodies(facts: &Facts<'_, '_>) -> HashMap<usize, Body> {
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

struct Binary<'a> {
    name: &'a str,
    reach: HashSet<usize>,
}

struct Targets<'a> {
    configured: HashMap<(&'a str, &'a [String]), (usize, &'a str)>,
    auto: &'a [CliSubcommand],
    mains: BTreeMap<(&'a str, &'a str), usize>,
}

impl Targets<'_> {
    fn declared(&self, bin: &str, argv: &[String]) -> Option<(usize, &str)> {
        self.configured.get(&(bin, argv)).copied()
    }

    fn product<'a>(
        &'a self,
        bin: &Binary<'_>,
        argv: &[String],
        factory: bool,
    ) -> Option<(usize, &'a str)> {
        self.declared(bin.name, argv).or_else(|| {
            if !factory {
                return None;
            }
            let mut matches = self.auto.iter().filter(|s| {
                !s.subcommand.is_empty()
                    && argv.starts_with(&s.subcommand)
                    && s.dispatch_fn.is_some_and(|f| bin.reach.contains(&f))
            });
            let first = matches.next()?;
            matches
                .all(|s| s.root == first.root)
                .then_some((first.root, first.label.as_str()))
        })
    }
}

fn site(to: usize, cond: Option<crate::SiteCond>, via: String) -> Site {
    Site {
        to,
        kind: EdgeKind::Spawn,
        cond,
        via: Some(via),
        inferred: true,
        site: None,
    }
}

#[derive(Default)]
struct Observations {
    roots: BTreeSet<usize>,
}

struct TestExecutions<'a, 'b> {
    eval: Eval<'a>,
    summaries: &'a HashMap<usize, Summary>,
    ctx: &'a Ctx<'a>,
    targets: &'b Targets<'b>,
}

impl TestExecutions<'_, '_> {
    fn collect(
        &self,
        f: usize,
        env: &[Input],
        depth: usize,
        observed: &mut HashMap<usize, Observations>,
        unresolved: &mut BTreeSet<(usize, Pos)>,
    ) {
        let Some(body) = self.eval.bodies.get(&f) else {
            return;
        };
        if depth > CALL_DEPTH {
            for value in &self.summaries[&f].execs {
                if let Value::Command(Origin::CargoBinExe(pkg, bin), ..) = value
                    && let Some(main) = self.targets.mains.get(&(pkg.as_str(), bin.as_str()))
                {
                    observed.entry(*main).or_default().roots.insert(*main);
                } else if matches!(value, Value::Command(origin, ..) if !matches!(origin, Origin::External))
                {
                    unresolved.insert((self.ctx.defs[f].doc, self.ctx.defs[f].at));
                }
            }
            return;
        }
        for (at, receiver, verified) in &body.execs {
            let values = self.eval.values(body, receiver, env, depth);
            if *verified && !values.iter().any(|v| matches!(v, Value::Command(..))) {
                unresolved.insert((self.ctx.defs[f].doc, *at));
            }
            for v in values {
                if let Value::Command(origin, rows, _) = v {
                    if let Origin::CargoBinExe(ref pkg, ref bin) = origin
                        && let Some(main) = self.targets.mains.get(&(pkg.as_str(), bin.as_str()))
                    {
                        let execution = observed.entry(*main).or_default();
                        if let Some(rows) = &rows {
                            execution.roots.extend(rows.iter().map(|row| {
                                self.targets
                                    .declared(bin, row)
                                    .map_or(*main, |(root, _)| root)
                            }));
                        } else {
                            execution.roots.insert(*main);
                        }
                    } else if !matches!(origin, Origin::External) {
                        unresolved.insert((self.ctx.defs[f].doc, *at));
                    }
                }
            }
        }
        for call in &body.calls {
            let args = self.eval.inputs(body, call, env, depth + 1);
            self.collect(call.callee, &args, depth + 1, observed, unresolved);
        }
    }
}

fn test_edges(
    ctx: &Ctx,
    bodies: &HashMap<usize, Body>,
    sorted: &[usize],
    targets: &Targets<'_>,
    result: &mut ProcessResult,
) {
    let summaries = test_summaries(bodies, sorted, ctx);
    for f in sorted.iter().copied().filter(|f| summaries.contains_key(f)) {
        let bins: BTreeSet<_> = summaries[&f]
            .execs
            .iter()
            .filter_map(|v| {
                if let Value::Command(Origin::CargoBinExe(pkg, bin), ..) = v {
                    Some((pkg, bin))
                } else {
                    None
                }
            })
            .collect();
        for (pkg, bin) in bins {
            if let Some(&to) = targets.mains.get(&(pkg.as_str(), bin.as_str())) {
                result.exec_sites.insert((f, to));
                result
                    .test_edges
                    .push((f, site(to, None, format!("bin:{bin}"))));
            }
        }
    }
    let executions = TestExecutions {
        eval: Eval {
            bodies,
            summaries: None,
        },
        summaries: &summaries,
        ctx,
        targets,
    };
    for f in sorted
        .iter()
        .copied()
        .filter(|&f| ctx.defs[f].role == Role::Test)
    {
        let mut observed = HashMap::new();
        let mut test_unresolved = BTreeSet::new();
        executions.collect(f, &[], 0, &mut observed, &mut test_unresolved);
        if !test_unresolved.is_empty() {
            result.unresolved_tests.insert(f);
            result.unresolved.extend(test_unresolved);
        }
        for (main, execution) in observed {
            if execution.roots.iter().any(|&root| root != main) {
                result.test_dispatch.insert((f, main), execution.roots);
            }
        }
    }
}

fn binaries<'a>(
    ctx: &Ctx,
    mains: &BTreeMap<(&str, &'a str), usize>,
    out: &[Vec<Site>],
) -> Vec<Binary<'a>> {
    mains
        .iter()
        .map(|(&(_, name), &main)| {
            let mut reach = HashSet::from([main]);
            let mut stack = vec![main];
            while let Some(f) = stack.pop() {
                stack.extend(
                    out[f]
                        .iter()
                        .map(|s| s.to)
                        .filter(|&to| ctx.is_graph(to) && reach.insert(to)),
                );
            }
            Binary { name, reach }
        })
        .collect()
}

fn product_inputs(eval: &Eval<'_>, functions: &[usize]) -> HashMap<usize, Args> {
    let mut inputs: HashMap<_, _> = functions
        .iter()
        .map(|&f| (f, vec![Input::default(); eval.bodies[&f].arity]))
        .collect();
    loop {
        let mut changed = false;
        for f in functions {
            let body = &eval.bodies[f];
            for call in &body.calls {
                let actual = eval.inputs(body, call, &inputs[f], 0);
                let Some(formals) = inputs.get_mut(&call.callee) else {
                    continue;
                };
                for (to, from) in formals.iter_mut().zip(actual) {
                    changed |= merge_bounded(&mut to.values, from.values);
                    if let Some(arg) = from.arg {
                        changed |= merge_bounded(to.arg.get_or_insert_with(Vec::new), arg);
                    }
                    if let Some(args) = from.args {
                        changed |= merge_bounded(to.args.get_or_insert_with(Vec::new), args);
                    }
                }
            }
        }
        if !changed {
            return inputs;
        }
    }
}

fn merge_bounded<T: PartialEq>(dest: &mut Vec<T>, src: Vec<T>) -> bool {
    let before = dest.len();
    for item in src {
        if dest.len() < ARGV_MAX && !dest.contains(&item) {
            dest.push(item);
        }
    }
    dest.len() != before
}

fn product_edges(
    ctx: &Ctx,
    bodies: &HashMap<usize, Body>,
    sorted: &[usize],
    targets: &Targets<'_>,
    out: &[Vec<Site>],
    result: &mut ProcessResult,
) {
    let product: Vec<_> = sorted
        .iter()
        .copied()
        .filter(|&f| ctx.is_graph(f))
        .collect();
    let bins = binaries(ctx, &targets.mains, out);
    let eval = Eval {
        bodies,
        summaries: None,
    };
    let inputs = product_inputs(&eval, &product);
    let mut seen = HashSet::new();
    for f in product {
        let body = &bodies[&f];
        let doc = ctx.defs[f].doc;
        for (at, recv, _) in &body.execs {
            let mut resolved = false;
            for value in eval.values(body, recv, &inputs[&f], 0) {
                let Value::Command(Origin::CurrentExe(origin), Some(rows), factory) = value else {
                    continue;
                };
                for bin in bins
                    .iter()
                    .filter(|b| b.reach.contains(&origin) && b.reach.contains(&f))
                {
                    for row in &rows {
                        if let Some((root, label)) = targets.product(bin, row, factory) {
                            resolved = true;
                            let cond = ctx.cond_at(doc, *at, f);
                            if root != f && seen.insert((f, root, cond.clone())) {
                                result
                                    .product_edges
                                    .push((f, site(root, cond, format!("CLI {label} ⇢"))));
                            }
                        }
                    }
                }
            }
            if !resolved {
                result.unresolved.insert((doc, *at));
            }
        }
    }
}

pub(crate) fn boundaries(
    input: &crate::SiteInputs<'_, '_>,
    out: &[Vec<Site>],
    auto: &[CliSubcommand],
    commands: &[CommandConfig],
) -> ProcessResult {
    let facts = collect_facts(input, out);
    let bodies = lower_bodies(&facts);
    let mut sorted: Vec<_> = bodies.keys().copied().collect();
    sorted.sort_unstable();
    let ctx = input.ctx;
    let targets = Targets {
        configured: commands
            .iter()
            .filter_map(|c| {
                let root = ctx
                    .ids
                    .iter()
                    .enumerate()
                    .position(|(f, id)| id == &c.root && ctx.is_graph(f))?;
                Some((
                    (c.bin.as_deref()?, c.argv.as_deref()?),
                    (root, c.label.as_str()),
                ))
            })
            .collect(),
        auto,
        mains: ctx
            .ws
            .packages
            .iter()
            .flat_map(|p| {
                p.targets
                    .iter()
                    .filter(|t| t.kind.iter().any(|k| k == "bin"))
                    .filter_map(|t| {
                        let (pkg, bin) = (p.name.as_str(), t.name.as_str());
                        crate::bin_main_def(ctx, ctx.defs, pkg, bin).map(|main| ((pkg, bin), main))
                    })
            })
            .collect(),
    };
    let mut result = ProcessResult::default();
    test_edges(ctx, &bodies, &sorted, &targets, &mut result);
    product_edges(ctx, &bodies, &sorted, &targets, out, &mut result);
    result
}

#[cfg(test)]
mod tests;
