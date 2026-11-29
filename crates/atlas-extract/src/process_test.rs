//! Child-process test entries via `CARGO_BIN_EXE_<name>` (RCA 5).
//!
//! When a test or test helper reads a Cargo binary path (`env!("CARGO_BIN_EXE_<name>")`,
//! `option_env!`, or `std::env::var`) and passes it — directly, through local variables, constants
//! or test helper functions — into `Command::new(...).output()` / `.status()` / `.spawn()`, this
//! resolves `<name>` to the binary target in the same Cargo package and connects the executing
//! test/helper function to that binary's `main` function.
//!
//! Reading the environment variable without executing a `Command`, constructing a `Command`
//! without calling `output`/`status`/`spawn`, or having a binary of the same name in another
//! package produces no entry.
use crate::index::Pos;
use crate::symbol::Symbol;
use crate::{Ctx, Def, EdgeKind, Role, Site};
use proc_macro2::{LineColumn, Span};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A value that may carry a Cargo binary executable path inside a function.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum BinVal {
    /// Concrete `CARGO_BIN_EXE_<bin>` evaluated in package `pkg`.
    Env { pkg: String, bin: String },
    /// Parameter `idx` of the enclosing function.
    Param(usize),
    /// Return value of `call_sites[idx]` inside the enclosing function.
    CallRet(usize),
}

/// A value that may carry a `std::process::Command` (or compatible) inside a function.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CmdVal {
    /// `Command::new(bin)` built from `bin`.
    New(BinVal),
    /// Parameter `idx` of the enclosing function.
    Param(usize),
    /// Return value of `call_sites[idx]` inside the enclosing function.
    CallRet(usize),
}

#[derive(Debug, Clone)]
struct CallSite {
    callee: usize,
    arg_bins: Vec<Vec<BinVal>>,
    arg_cmds: Vec<Vec<CmdVal>>,
}

#[derive(Debug, Default)]
struct FnRaw {
    returns_bin: Vec<BinVal>,
    returns_cmd: Vec<CmdVal>,
    execs: Vec<CmdVal>,
    calls: Vec<CallSite>,
}

/// Converged interprocedural summary of one test/test-only function.
#[derive(Debug, Default, Clone)]
struct FnSummary {
    ret_bins: HashSet<(String, String)>,
    ret_bin_params: HashSet<usize>,
    ret_cmds: HashSet<(String, String)>,
    ret_cmd_from_bin_params: HashSet<usize>,
    ret_cmd_params: HashSet<usize>,
    exec_bins: HashSet<(String, String)>,
    exec_bin_params: HashSet<usize>,
    exec_cmd_params: HashSet<usize>,
}

fn push_unique<T: PartialEq>(v: &mut Vec<T>, item: T) {
    if !v.contains(&item) {
        v.push(item);
    }
}

fn extend_unique<T: PartialEq>(v: &mut Vec<T>, items: impl IntoIterator<Item = T>) {
    for item in items {
        push_unique(v, item);
    }
}

fn pos_of(lines: &[&str], lc: LineColumn) -> Pos {
    let line = lc.line.saturating_sub(1);
    let text = lines.get(line).copied().unwrap_or("");
    let col = text
        .char_indices()
        .nth(lc.column)
        .map_or(text.len(), |(b, _)| b);
    Pos {
        line: line as u32,
        col: col as u32,
    }
}

fn cargo_bin_from_macro(m: &syn::Macro) -> Option<String> {
    let last = m.path.segments.last()?.ident.to_string();
    if last != "env" && last != "option_env" {
        return None;
    }
    let exprs = m
        .parse_body_with(syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated)
        .ok()?;
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(s),
        ..
    }) = exprs.first()?
    else {
        return None;
    };
    let bin = s.value().strip_prefix("CARGO_BIN_EXE_")?.to_string();
    (!bin.is_empty()).then_some(bin)
}

fn cargo_bin_from_env_call(c: &syn::ExprCall) -> Option<String> {
    let syn::Expr::Path(p) = &*c.func else {
        return None;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let last = segs.last()?.as_str();
    if last != "var" && last != "var_os" {
        return None;
    }
    if segs.len() >= 2 && segs[segs.len() - 2] != "env" {
        return None;
    }
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(s),
        ..
    }) = c.args.first()?
    else {
        return None;
    };
    let bin = s.value().strip_prefix("CARGO_BIN_EXE_")?.to_string();
    (!bin.is_empty()).then_some(bin)
}

fn pat_ident(pat: &syn::Pat) -> Option<String> {
    match pat {
        syn::Pat::Ident(i) => Some(i.ident.to_string()),
        syn::Pat::Type(t) => pat_ident(&t.pat),
        syn::Pat::Reference(r) => pat_ident(&r.pat),
        syn::Pat::Paren(p) => pat_ident(&p.pat),
        syn::Pat::TupleStruct(ts) if ts.elems.len() == 1 => {
            let last = ts.path.segments.last()?.ident.to_string();
            if matches!(last.as_str(), "Some" | "Ok") {
                pat_ident(&ts.elems[0])
            } else {
                None
            }
        }
        _ => None,
    }
}

fn is_cmd_getter(name: &str) -> bool {
    matches!(
        name,
        "get_program" | "get_args" | "get_envs" | "get_current_dir"
    )
}

fn is_bin_passthrough_method(name: &str) -> bool {
    matches!(
        name,
        "unwrap"
            | "expect"
            | "as_str"
            | "as_ref"
            | "as_os_str"
            | "as_path"
            | "to_string"
            | "to_owned"
            | "to_path_buf"
            | "to_os_string"
            | "clone"
            | "into"
            | "ok"
            | "map_err"
            | "unwrap_or"
            | "unwrap_or_else"
    )
}

fn is_transparent_bin_ctor(c: &syn::ExprCall) -> bool {
    let syn::Expr::Path(p) = &*c.func else {
        return false;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    match segs.as_slice() {
        [.., ty, f] => matches!(
            (ty.as_str(), f.as_str()),
            ("Path", "new")
                | ("PathBuf", "from")
                | ("OsStr", "new")
                | ("OsString", "from")
                | ("String", "from")
                | ("Box", "new")
                | ("Option", "Some")
                | ("Result", "Ok")
        ),
        [one] => matches!(one.as_str(), "Some" | "Ok"),
        _ => false,
    }
}

fn is_transparent_cmd_ctor(c: &syn::ExprCall) -> bool {
    let syn::Expr::Path(p) = &*c.func else {
        return false;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    match segs.as_slice() {
        [.., ty, f] => matches!(
            (ty.as_str(), f.as_str()),
            ("Box", "new") | ("Option", "Some") | ("Result", "Ok")
        ),
        [one] => matches!(one.as_str(), "Some" | "Ok"),
        _ => false,
    }
}

fn is_process_command_new(
    ctx: &Ctx,
    members: &HashSet<&str>,
    doc: usize,
    c: &syn::ExprCall,
    new_at: Pos,
) -> bool {
    if c.args.len() != 1 {
        return false;
    }
    let syn::Expr::Path(p) = &*c.func else {
        return false;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let [.., ty, f] = segs.as_slice() else {
        return false;
    };
    if ty != "Command" || f != "new" || segs.iter().any(|s| s == "clap") {
        return false;
    }
    if let Some(sym) = ctx.symbol_at(doc, new_at) {
        if let Some(parsed) = Symbol::parse(sym) {
            if members.contains(parsed.package.as_str())
                || parsed.package == "clap"
                || parsed.package == "clap_builder"
            {
                return false;
            }
        }
    }
    true
}

fn is_external_method(ctx: &Ctx, members: &HashSet<&str>, doc: usize, method_at: Pos) -> bool {
    match ctx.symbol_at(doc, method_at) {
        Some(sym) => Symbol::parse(sym).is_none_or(|p| !members.contains(p.package.as_str())),
        None => true,
    }
}

struct FnAnalyzer<'a> {
    ctx: &'a Ctx<'a>,
    members: &'a HashSet<&'a str>,
    relevant_fns: &'a HashSet<usize>,
    const_bins_by_sym: &'a HashMap<&'a str, (String, String)>,
    local_const_bins: &'a HashMap<String, (String, String)>,
    doc: usize,
    doc_pkg: Option<&'a str>,
    lines: &'a [&'a str],
    bin_vars: HashMap<String, Vec<BinVal>>,
    cmd_vars: HashMap<String, Vec<CmdVal>>,
    raw: FnRaw,
}

impl<'a> FnAnalyzer<'a> {
    fn pos(&self, span: Span) -> Pos {
        pos_of(self.lines, span.start())
    }

    fn bind_var(&mut self, name: String, bins: Vec<BinVal>, cmds: Vec<CmdVal>) {
        if bins.is_empty() {
            self.bin_vars.remove(&name);
        } else {
            self.bin_vars.insert(name.clone(), bins);
        }
        if cmds.is_empty() {
            self.cmd_vars.remove(&name);
        } else {
            self.cmd_vars.insert(name, cmds);
        }
    }

    fn eval_block(&mut self, b: &syn::Block) -> (Vec<BinVal>, Vec<CmdVal>) {
        let saved_bins = self.bin_vars.clone();
        let saved_cmds = self.cmd_vars.clone();
        let mut declared: HashSet<String> = HashSet::new();
        let mut last = (Vec::new(), Vec::new());
        let n = b.stmts.len();
        for (idx, stmt) in b.stmts.iter().enumerate() {
            match stmt {
                syn::Stmt::Local(l) => {
                    if let Some(init) = &l.init {
                        let (bins, cmds) = self.eval_expr(&init.expr);
                        if let Some((_, div)) = &init.diverge {
                            self.eval_expr(div);
                        }
                        if let Some(name) = pat_ident(&l.pat) {
                            declared.insert(name.clone());
                            self.bind_var(name, bins, cmds);
                        }
                    } else if let Some(name) = pat_ident(&l.pat) {
                        declared.insert(name.clone());
                        self.bind_var(name, Vec::new(), Vec::new());
                    }
                }
                syn::Stmt::Item(syn::Item::Const(c)) => {
                    let (bins, _) = self.eval_expr(&c.expr);
                    let name = c.ident.to_string();
                    declared.insert(name.clone());
                    if !bins.is_empty() {
                        self.bin_vars.insert(name, bins);
                    }
                }
                syn::Stmt::Item(syn::Item::Static(s)) => {
                    let (bins, _) = self.eval_expr(&s.expr);
                    let name = s.ident.to_string();
                    declared.insert(name.clone());
                    if !bins.is_empty() {
                        self.bin_vars.insert(name, bins);
                    }
                }
                syn::Stmt::Item(_) => {}
                syn::Stmt::Expr(e, semi) => {
                    let val = self.eval_expr(e);
                    if idx + 1 == n && semi.is_none() {
                        last = val;
                    }
                }
                syn::Stmt::Macro(m) => {
                    self.eval_macro_tokens(&m.mac);
                }
            }
        }
        // Restore variables shadowed/declared in this block; keep assignments to outer variables.
        for name in declared {
            match saved_bins.get(&name) {
                Some(prev) => {
                    self.bin_vars.insert(name.clone(), prev.clone());
                }
                None => {
                    self.bin_vars.remove(&name);
                }
            }
            match saved_cmds.get(&name) {
                Some(prev) => {
                    self.cmd_vars.insert(name, prev.clone());
                }
                None => {
                    self.cmd_vars.remove(&name);
                }
            }
        }
        last
    }

    fn eval_macro_tokens(&mut self, m: &syn::Macro) {
        if let Ok(exprs) = m.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            for e in &exprs {
                self.eval_expr(e);
            }
        }
    }

    fn eval_expr(&mut self, e: &syn::Expr) -> (Vec<BinVal>, Vec<CmdVal>) {
        match e {
            syn::Expr::Macro(m) => {
                if let Some(bin) = cargo_bin_from_macro(&m.mac) {
                    if let Some(pkg) = self.doc_pkg {
                        return (
                            vec![BinVal::Env {
                                pkg: pkg.to_string(),
                                bin,
                            }],
                            Vec::new(),
                        );
                    }
                } else {
                    self.eval_macro_tokens(&m.mac);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Path(p) => {
                if p.qself.is_none()
                    && let Some(ident) = p.path.get_ident()
                {
                    let name = ident.to_string();
                    let bins = self.bin_vars.get(&name).cloned().unwrap_or_default();
                    let cmds = self.cmd_vars.get(&name).cloned().unwrap_or_default();
                    if !bins.is_empty() || !cmds.is_empty() {
                        return (bins, cmds);
                    }
                    if let Some((pkg, bin)) = self.local_const_bins.get(&name) {
                        return (
                            vec![BinVal::Env {
                                pkg: pkg.clone(),
                                bin: bin.clone(),
                            }],
                            Vec::new(),
                        );
                    }
                }
                if let Some(last) = p.path.segments.last() {
                    let at = self.pos(last.ident.span());
                    if let Some(sym) = self.ctx.symbol_at(self.doc, at)
                        && let Some((pkg, bin)) = self.const_bins_by_sym.get(sym)
                    {
                        return (
                            vec![BinVal::Env {
                                pkg: pkg.clone(),
                                bin: bin.clone(),
                            }],
                            Vec::new(),
                        );
                    }
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Paren(p) => self.eval_expr(&p.expr),
            syn::Expr::Group(g) => self.eval_expr(&g.expr),
            syn::Expr::Reference(r) => self.eval_expr(&r.expr),
            syn::Expr::Unary(u) => {
                let v = self.eval_expr(&u.expr);
                if matches!(u.op, syn::UnOp::Deref(_)) {
                    v
                } else {
                    (Vec::new(), Vec::new())
                }
            }
            syn::Expr::Try(t) => self.eval_expr(&t.expr),
            syn::Expr::Await(a) => self.eval_expr(&a.base),
            syn::Expr::Cast(c) => {
                self.eval_expr(&c.expr);
                (Vec::new(), Vec::new())
            }
            syn::Expr::Call(c) => {
                let mut arg_bins = Vec::with_capacity(c.args.len());
                let mut arg_cmds = Vec::with_capacity(c.args.len());
                for a in &c.args {
                    let (b, cm) = self.eval_expr(a);
                    arg_bins.push(b);
                    arg_cmds.push(cm);
                }
                if let Some(bin) = cargo_bin_from_env_call(c)
                    && let Some(pkg) = self.doc_pkg
                {
                    return (
                        vec![BinVal::Env {
                            pkg: pkg.to_string(),
                            bin,
                        }],
                        Vec::new(),
                    );
                }
                if let syn::Expr::Path(p) = &*c.func
                    && let Some(last) = p.path.segments.last()
                {
                    let call_at = self.pos(last.ident.span());
                    if is_process_command_new(self.ctx, self.members, self.doc, c, call_at) {
                        let cmds: Vec<CmdVal> = arg_bins
                            .into_iter()
                            .next()
                            .unwrap_or_default()
                            .into_iter()
                            .map(CmdVal::New)
                            .collect();
                        return (Vec::new(), cmds);
                    }
                    if let Some(sym) = self.ctx.symbol_at(self.doc, call_at)
                        && let Some(callee) = self.ctx.resolve(sym, self.doc, call_at)
                        && self.relevant_fns.contains(&callee)
                    {
                        let idx = self.raw.calls.len();
                        self.raw.calls.push(CallSite {
                            callee,
                            arg_bins,
                            arg_cmds,
                        });
                        return (vec![BinVal::CallRet(idx)], vec![CmdVal::CallRet(idx)]);
                    }
                } else {
                    self.eval_expr(&c.func);
                }
                let bins = if is_transparent_bin_ctor(c) {
                    arg_bins.into_iter().next().unwrap_or_default()
                } else {
                    Vec::new()
                };
                let cmds = if is_transparent_cmd_ctor(c) {
                    arg_cmds.into_iter().next().unwrap_or_default()
                } else {
                    Vec::new()
                };
                (bins, cmds)
            }
            syn::Expr::MethodCall(m) => {
                let (recv_bins, recv_cmds) = self.eval_expr(&m.receiver);
                let mut arg_bins = Vec::with_capacity(m.args.len() + 1);
                let mut arg_cmds = Vec::with_capacity(m.args.len() + 1);
                for a in &m.args {
                    let (b, cm) = self.eval_expr(a);
                    arg_bins.push(b);
                    arg_cmds.push(cm);
                }
                let method_name = m.method.to_string();
                let method_at = self.pos(m.method.span());
                if matches!(method_name.as_str(), "output" | "status" | "spawn")
                    && m.args.is_empty()
                    && is_external_method(self.ctx, self.members, self.doc, method_at)
                {
                    extend_unique(&mut self.raw.execs, recv_cmds);
                    return (Vec::new(), Vec::new());
                }
                if let Some(sym) = self.ctx.symbol_at(self.doc, method_at)
                    && let Some(callee) = self.ctx.resolve(sym, self.doc, method_at)
                    && self.relevant_fns.contains(&callee)
                {
                    let mut all_bins = Vec::with_capacity(arg_bins.len() + 1);
                    all_bins.push(recv_bins);
                    all_bins.extend(arg_bins);
                    let mut all_cmds = Vec::with_capacity(arg_cmds.len() + 1);
                    all_cmds.push(recv_cmds);
                    all_cmds.extend(arg_cmds);
                    let idx = self.raw.calls.len();
                    self.raw.calls.push(CallSite {
                        callee,
                        arg_bins: all_bins,
                        arg_cmds: all_cmds,
                    });
                    return (vec![BinVal::CallRet(idx)], vec![CmdVal::CallRet(idx)]);
                }
                let out_bins = if is_bin_passthrough_method(&method_name) {
                    recv_bins
                } else {
                    Vec::new()
                };
                let out_cmds = if !recv_cmds.is_empty()
                    && !is_cmd_getter(&method_name)
                    && is_external_method(self.ctx, self.members, self.doc, method_at)
                {
                    recv_cmds
                } else {
                    Vec::new()
                };
                (out_bins, out_cmds)
            }
            syn::Expr::Let(l) => {
                let (bins, cmds) = self.eval_expr(&l.expr);
                if let Some(name) = pat_ident(&l.pat) {
                    self.bind_var(name, bins, cmds);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::If(i) => {
                let saved_bins = self.bin_vars.clone();
                let saved_cmds = self.cmd_vars.clone();
                self.eval_expr(&i.cond);
                let (mut bins, mut cmds) = self.eval_block(&i.then_branch);
                self.bin_vars = saved_bins;
                self.cmd_vars = saved_cmds;
                if let Some((_, other)) = &i.else_branch {
                    let (eb, ec) = self.eval_expr(other);
                    extend_unique(&mut bins, eb);
                    extend_unique(&mut cmds, ec);
                }
                (bins, cmds)
            }
            syn::Expr::Match(m) => {
                let (scrut_bins, scrut_cmds) = self.eval_expr(&m.expr);
                let mut bins = Vec::new();
                let mut cmds = Vec::new();
                for arm in &m.arms {
                    let saved_bins = self.bin_vars.clone();
                    let saved_cmds = self.cmd_vars.clone();
                    if let Some(name) = pat_ident(&arm.pat) {
                        self.bind_var(name, scrut_bins.clone(), scrut_cmds.clone());
                    }
                    if let Some((_, guard)) = &arm.guard {
                        self.eval_expr(guard);
                    }
                    let (ab, ac) = self.eval_expr(&arm.body);
                    extend_unique(&mut bins, ab);
                    extend_unique(&mut cmds, ac);
                    self.bin_vars = saved_bins;
                    self.cmd_vars = saved_cmds;
                }
                (bins, cmds)
            }
            syn::Expr::ForLoop(f) => {
                self.eval_expr(&f.expr);
                let saved_bins = self.bin_vars.clone();
                let saved_cmds = self.cmd_vars.clone();
                if let Some(name) = pat_ident(&f.pat) {
                    self.bin_vars.remove(&name);
                    self.cmd_vars.remove(&name);
                }
                self.eval_block(&f.body);
                self.bin_vars = saved_bins;
                self.cmd_vars = saved_cmds;
                (Vec::new(), Vec::new())
            }
            syn::Expr::While(w) => {
                let saved_bins = self.bin_vars.clone();
                let saved_cmds = self.cmd_vars.clone();
                self.eval_expr(&w.cond);
                self.eval_block(&w.body);
                self.bin_vars = saved_bins;
                self.cmd_vars = saved_cmds;
                (Vec::new(), Vec::new())
            }
            syn::Expr::Loop(l) => {
                self.eval_block(&l.body);
                (Vec::new(), Vec::new())
            }
            syn::Expr::Block(b) => self.eval_block(&b.block),
            syn::Expr::Unsafe(u) => self.eval_block(&u.block),
            syn::Expr::Async(a) => self.eval_block(&a.block),
            syn::Expr::Assign(a) => {
                let (bins, cmds) = self.eval_expr(&a.right);
                self.eval_expr(&a.left);
                if let syn::Expr::Path(p) = &*a.left
                    && p.qself.is_none()
                    && let Some(ident) = p.path.get_ident()
                {
                    let name = ident.to_string();
                    if !bins.is_empty() {
                        extend_unique(self.bin_vars.entry(name.clone()).or_default(), bins);
                    }
                    if !cmds.is_empty() {
                        extend_unique(self.cmd_vars.entry(name).or_default(), cmds);
                    }
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Closure(cl) => {
                let saved_bins = self.bin_vars.clone();
                let saved_cmds = self.cmd_vars.clone();
                for p in &cl.inputs {
                    if let Some(name) = pat_ident(p) {
                        self.bin_vars.remove(&name);
                        self.cmd_vars.remove(&name);
                    }
                }
                self.eval_expr(&cl.body);
                self.bin_vars = saved_bins;
                self.cmd_vars = saved_cmds;
                (Vec::new(), Vec::new())
            }
            syn::Expr::Return(r) => {
                if let Some(expr) = &r.expr {
                    let (bins, cmds) = self.eval_expr(expr);
                    extend_unique(&mut self.raw.returns_bin, bins);
                    extend_unique(&mut self.raw.returns_cmd, cmds);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Binary(b) => {
                self.eval_expr(&b.left);
                self.eval_expr(&b.right);
                (Vec::new(), Vec::new())
            }
            syn::Expr::Tuple(t) => {
                for el in &t.elems {
                    self.eval_expr(el);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Array(a) => {
                for el in &a.elems {
                    self.eval_expr(el);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Struct(s) => {
                for f in &s.fields {
                    self.eval_expr(&f.expr);
                }
                if let Some(rest) = &s.rest {
                    self.eval_expr(rest);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Field(f) => {
                self.eval_expr(&f.base);
                (Vec::new(), Vec::new())
            }
            syn::Expr::Index(i) => {
                self.eval_expr(&i.expr);
                self.eval_expr(&i.index);
                (Vec::new(), Vec::new())
            }
            syn::Expr::Repeat(r) => {
                self.eval_expr(&r.expr);
                self.eval_expr(&r.len);
                (Vec::new(), Vec::new())
            }
            syn::Expr::Range(r) => {
                if let Some(s) = &r.start {
                    self.eval_expr(s);
                }
                if let Some(e) = &r.end {
                    self.eval_expr(e);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Break(b) => {
                if let Some(e) = &b.expr {
                    self.eval_expr(e);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Yield(y) => {
                if let Some(e) = &y.expr {
                    self.eval_expr(e);
                }
                (Vec::new(), Vec::new())
            }
            _ => (Vec::new(), Vec::new()),
        }
    }
}

/// Evaluates a simple top-level `const`/`static` initializer for a direct `CARGO_BIN_EXE_<name>`.
fn const_init_bin(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Macro(m) => cargo_bin_from_macro(&m.mac),
        syn::Expr::Paren(p) => const_init_bin(&p.expr),
        syn::Expr::Group(g) => const_init_bin(&g.expr),
        syn::Expr::Reference(r) => const_init_bin(&r.expr),
        syn::Expr::Call(c) if is_transparent_bin_ctor(c) => const_init_bin(c.args.first()?),
        syn::Expr::MethodCall(m) if is_bin_passthrough_method(&m.method.to_string()) => {
            const_init_bin(&m.receiver)
        }
        _ => None,
    }
}

fn collect_const_bins_in_items<'a>(
    items: &[syn::Item],
    lines: &[&str],
    pkg: &str,
    doc_defs_at: &HashMap<Pos, &'a str>,
    by_sym: &mut HashMap<&'a str, (String, String)>,
    local: &mut HashMap<String, (String, String)>,
) {
    for item in items {
        match item {
            syn::Item::Const(c) => {
                if let Some(bin) = const_init_bin(&c.expr) {
                    let entry = (pkg.to_string(), bin);
                    local.insert(c.ident.to_string(), entry.clone());
                    let at = pos_of(lines, c.ident.span().start());
                    if let Some(&sym) = doc_defs_at.get(&at) {
                        by_sym.insert(sym, entry);
                    }
                }
            }
            syn::Item::Static(s) => {
                if let Some(bin) = const_init_bin(&s.expr) {
                    let entry = (pkg.to_string(), bin);
                    local.insert(s.ident.to_string(), entry.clone());
                    let at = pos_of(lines, s.ident.span().start());
                    if let Some(&sym) = doc_defs_at.get(&at) {
                        by_sym.insert(sym, entry);
                    }
                }
            }
            syn::Item::Mod(m) => {
                if let Some((_, inner)) = &m.content {
                    collect_const_bins_in_items(inner, lines, pkg, doc_defs_at, by_sym, local);
                }
            }
            _ => {}
        }
    }
}

fn analyze_fn(
    ctx: &Ctx,
    members: &HashSet<&str>,
    relevant_fns: &HashSet<usize>,
    const_bins_by_sym: &HashMap<&str, (String, String)>,
    local_const_bins: &HashMap<String, (String, String)>,
    doc: usize,
    doc_pkg: Option<&str>,
    lines: &[&str],
    sig: &syn::Signature,
    block: &syn::Block,
) -> FnRaw {
    let mut bin_vars = HashMap::new();
    let mut cmd_vars = HashMap::new();
    for (idx, input) in sig.inputs.iter().enumerate() {
        let name = match input {
            syn::FnArg::Receiver(_) => Some("self".to_string()),
            syn::FnArg::Typed(pt) => pat_ident(&pt.pat),
        };
        if let Some(name) = name {
            bin_vars.insert(name.clone(), vec![BinVal::Param(idx)]);
            cmd_vars.insert(name, vec![CmdVal::Param(idx)]);
        }
    }
    let mut analyzer = FnAnalyzer {
        ctx,
        members,
        relevant_fns,
        const_bins_by_sym,
        local_const_bins,
        doc,
        doc_pkg,
        lines,
        bin_vars,
        cmd_vars,
        raw: FnRaw::default(),
    };
    let (tail_bins, tail_cmds) = analyzer.eval_block(block);
    extend_unique(&mut analyzer.raw.returns_bin, tail_bins);
    extend_unique(&mut analyzer.raw.returns_cmd, tail_cmds);
    analyzer.raw
}

#[allow(clippy::too_many_arguments)]
fn collect_fns_in_item(
    item: &syn::Item,
    ctx: &Ctx,
    members: &HashSet<&str>,
    relevant_fns: &HashSet<usize>,
    relevant_by_pos: &HashMap<(usize, Pos), usize>,
    const_bins_by_sym: &HashMap<&str, (String, String)>,
    local_const_bins: &HashMap<String, (String, String)>,
    doc: usize,
    doc_pkg: Option<&str>,
    lines: &[&str],
    out: &mut HashMap<usize, FnRaw>,
) {
    match item {
        syn::Item::Fn(f) => {
            let at = pos_of(lines, f.sig.ident.span().start());
            if let Some(&def_idx) = relevant_by_pos.get(&(doc, at)) {
                let raw = analyze_fn(
                    ctx,
                    members,
                    relevant_fns,
                    const_bins_by_sym,
                    local_const_bins,
                    doc,
                    doc_pkg,
                    lines,
                    &f.sig,
                    &f.block,
                );
                out.insert(def_idx, raw);
            }
            collect_fns_in_block(
                &f.block,
                ctx,
                members,
                relevant_fns,
                relevant_by_pos,
                const_bins_by_sym,
                local_const_bins,
                doc,
                doc_pkg,
                lines,
                out,
            );
        }
        syn::Item::Impl(im) => {
            for it in &im.items {
                if let syn::ImplItem::Fn(f) = it {
                    let at = pos_of(lines, f.sig.ident.span().start());
                    if let Some(&def_idx) = relevant_by_pos.get(&(doc, at)) {
                        let raw = analyze_fn(
                            ctx,
                            members,
                            relevant_fns,
                            const_bins_by_sym,
                            local_const_bins,
                            doc,
                            doc_pkg,
                            lines,
                            &f.sig,
                            &f.block,
                        );
                        out.insert(def_idx, raw);
                    }
                    collect_fns_in_block(
                        &f.block,
                        ctx,
                        members,
                        relevant_fns,
                        relevant_by_pos,
                        const_bins_by_sym,
                        local_const_bins,
                        doc,
                        doc_pkg,
                        lines,
                        out,
                    );
                }
            }
        }
        syn::Item::Mod(m) => {
            if let Some((_, inner)) = &m.content {
                collect_fns_in_items(
                    inner,
                    ctx,
                    members,
                    relevant_fns,
                    relevant_by_pos,
                    const_bins_by_sym,
                    local_const_bins,
                    doc,
                    doc_pkg,
                    lines,
                    out,
                );
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_fns_in_items(
    items: &[syn::Item],
    ctx: &Ctx,
    members: &HashSet<&str>,
    relevant_fns: &HashSet<usize>,
    relevant_by_pos: &HashMap<(usize, Pos), usize>,
    const_bins_by_sym: &HashMap<&str, (String, String)>,
    local_const_bins: &HashMap<String, (String, String)>,
    doc: usize,
    doc_pkg: Option<&str>,
    lines: &[&str],
    out: &mut HashMap<usize, FnRaw>,
) {
    for item in items {
        collect_fns_in_item(
            item,
            ctx,
            members,
            relevant_fns,
            relevant_by_pos,
            const_bins_by_sym,
            local_const_bins,
            doc,
            doc_pkg,
            lines,
            out,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_fns_in_block(
    block: &syn::Block,
    ctx: &Ctx,
    members: &HashSet<&str>,
    relevant_fns: &HashSet<usize>,
    relevant_by_pos: &HashMap<(usize, Pos), usize>,
    const_bins_by_sym: &HashMap<&str, (String, String)>,
    local_const_bins: &HashMap<String, (String, String)>,
    doc: usize,
    doc_pkg: Option<&str>,
    lines: &[&str],
    out: &mut HashMap<usize, FnRaw>,
) {
    for stmt in &block.stmts {
        if let syn::Stmt::Item(item) = stmt {
            collect_fns_in_item(
                item,
                ctx,
                members,
                relevant_fns,
                relevant_by_pos,
                const_bins_by_sym,
                local_const_bins,
                doc,
                doc_pkg,
                lines,
                out,
            );
        }
    }
}

/// Resolves a `BinVal` in function `raw` against current interprocedural `summaries`, producing
/// concrete `(pkg, bin)` pairs and/or caller parameter indices.
fn resolve_bin_val(
    val: &BinVal,
    raw: &FnRaw,
    summaries: &HashMap<usize, FnSummary>,
    depth: usize,
    out_bins: &mut HashSet<(String, String)>,
    out_params: &mut HashSet<usize>,
) {
    if depth > 8 {
        return;
    }
    match val {
        BinVal::Env { pkg, bin } => {
            out_bins.insert((pkg.clone(), bin.clone()));
        }
        BinVal::Param(k) => {
            out_params.insert(*k);
        }
        BinVal::CallRet(call_idx) => {
            let call = &raw.calls[*call_idx];
            if let Some(cs) = summaries.get(&call.callee) {
                out_bins.extend(cs.ret_bins.iter().cloned());
                for &pk in &cs.ret_bin_params {
                    if let Some(args) = call.arg_bins.get(pk) {
                        for a in args {
                            resolve_bin_val(a, raw, summaries, depth + 1, out_bins, out_params);
                        }
                    }
                }
            }
        }
    }
}

/// Resolves a `CmdVal` in function `raw` against current interprocedural `summaries`.
fn resolve_cmd_val(
    val: &CmdVal,
    raw: &FnRaw,
    summaries: &HashMap<usize, FnSummary>,
    depth: usize,
    out_bins: &mut HashSet<(String, String)>,
    out_bin_params: &mut HashSet<usize>,
    out_cmd_params: &mut HashSet<usize>,
) {
    if depth > 8 {
        return;
    }
    match val {
        CmdVal::New(b) => {
            resolve_bin_val(b, raw, summaries, depth + 1, out_bins, out_bin_params);
        }
        CmdVal::Param(k) => {
            out_cmd_params.insert(*k);
        }
        CmdVal::CallRet(call_idx) => {
            let call = &raw.calls[*call_idx];
            if let Some(cs) = summaries.get(&call.callee) {
                out_bins.extend(cs.ret_cmds.iter().cloned());
                for &pk in &cs.ret_cmd_from_bin_params {
                    if let Some(args) = call.arg_bins.get(pk) {
                        for a in args {
                            resolve_bin_val(a, raw, summaries, depth + 1, out_bins, out_bin_params);
                        }
                    }
                }
                for &pk in &cs.ret_cmd_params {
                    if let Some(args) = call.arg_cmds.get(pk) {
                        for a in args {
                            resolve_cmd_val(
                                a,
                                raw,
                                summaries,
                                depth + 1,
                                out_bins,
                                out_bin_params,
                                out_cmd_params,
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Produces inferred `spawn` sites from test and test-only functions to the `main` function of any
/// same-package Cargo binary they execute via `CARGO_BIN_EXE_<name>` + `Command::output`/`status`/
/// `spawn`.
pub(crate) fn edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    out: &[Vec<Site>],
) -> Vec<(usize, Site)> {
    // 1. Fast path: skip all work when no document mentions `CARGO_BIN_EXE_`.
    let bin_docs: HashSet<usize> = ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(di, s)| {
            let s = s.as_ref()?;
            s.strings
                .iter()
                .any(|(_, lit)| {
                    lit.strip_prefix("CARGO_BIN_EXE_")
                        .is_some_and(|b| !b.is_empty())
                })
                .then_some(di)
        })
        .collect();
    if bin_docs.is_empty() {
        return Vec::new();
    }

    // 2. Find the connected component of test/test-only functions that may carry `CARGO_BIN_EXE_`.
    let const_syms: HashSet<&str> = bin_docs
        .iter()
        .flat_map(|&di| ctx.ix.documents[di].defs.iter())
        .filter(|d| !ctx.ix.kind(&d.symbol).is_function())
        .map(|d| &*d.symbol)
        .collect();

    let mut rev_test_edges: HashMap<usize, Vec<usize>> = HashMap::new();
    for (from, sites) in out.iter().enumerate() {
        if defs[from].role == Role::Graph {
            continue;
        }
        for s in sites {
            if defs[s.to].role != Role::Graph {
                rev_test_edges.entry(s.to).or_default().push(from);
            }
        }
    }

    let mut relevant_fns: HashSet<usize> = HashSet::new();
    let mut worklist: Vec<usize> = Vec::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role == Role::Graph {
            continue;
        }
        let in_bin_doc = bin_docs.contains(&d.doc);
        let refs_bin_const = !in_bin_doc && {
            let refs = &ctx.ix.documents[d.doc].refs;
            let start = refs.partition_point(|r| r.at < d.range.start);
            refs[start..]
                .iter()
                .take_while(|r| d.range.contains(r.at))
                .any(|r| const_syms.contains(&*r.symbol))
        };
        if (in_bin_doc || refs_bin_const) && relevant_fns.insert(i) {
            worklist.push(i);
        }
    }
    while let Some(f) = worklist.pop() {
        for s in &out[f] {
            if defs[s.to].role != Role::Graph && relevant_fns.insert(s.to) {
                worklist.push(s.to);
            }
        }
        if let Some(callers) = rev_test_edges.get(&f) {
            for &c in callers {
                if relevant_fns.insert(c) {
                    worklist.push(c);
                }
            }
        }
    }
    if relevant_fns.is_empty() {
        return Vec::new();
    }

    let relevant_by_pos: HashMap<(usize, Pos), usize> = relevant_fns
        .iter()
        .map(|&i| ((defs[i].doc, defs[i].at), i))
        .collect();
    let relevant_docs: BTreeSet<usize> = bin_docs
        .iter()
        .copied()
        .chain(relevant_fns.iter().map(|&i| defs[i].doc))
        .collect();

    // 3. Parse only the relevant test documents to collect const bin paths and function summaries.
    let mut const_bins_by_sym: HashMap<&str, (String, String)> = HashMap::new();
    let mut local_consts_by_doc: HashMap<usize, HashMap<String, (String, String)>> = HashMap::new();
    for &di in &bin_docs {
        let Some(text) = ctx.text(di) else { continue };
        let Some(pkg) = ctx.ws.package_of(&ctx.ix.documents[di].path) else {
            continue;
        };
        if let Ok(file) = syn::parse_file(text) {
            let lines: Vec<&str> = text.lines().collect();
            let doc_defs_at: HashMap<Pos, &str> = ctx.ix.documents[di]
                .defs
                .iter()
                .map(|d| (d.at, &*d.symbol))
                .collect();
            let local = local_consts_by_doc.entry(di).or_default();
            collect_const_bins_in_items(
                &file.items,
                &lines,
                &pkg.name,
                &doc_defs_at,
                &mut const_bins_by_sym,
                local,
            );
        }
        proc_macro2::extra::invalidate_current_thread_spans();
    }

    let empty_local = HashMap::new();
    let mut raws: HashMap<usize, FnRaw> = HashMap::new();
    for &di in &relevant_docs {
        let Some(text) = ctx.text(di) else { continue };
        let doc_pkg = ctx
            .ws
            .package_of(&ctx.ix.documents[di].path)
            .map(|p| p.name.as_str());
        if let Ok(file) = syn::parse_file(text) {
            let lines: Vec<&str> = text.lines().collect();
            let local = local_consts_by_doc.get(&di).unwrap_or(&empty_local);
            collect_fns_in_items(
                &file.items,
                ctx,
                members,
                &relevant_fns,
                &relevant_by_pos,
                &const_bins_by_sym,
                local,
                di,
                doc_pkg,
                &lines,
                &mut raws,
            );
        }
        proc_macro2::extra::invalidate_current_thread_spans();
    }

    // 4. Fixed-point interprocedural propagation over relevant test/test-only functions.
    let mut ordered_fns: Vec<usize> = raws.keys().copied().collect();
    ordered_fns.sort_unstable();
    let mut summaries: HashMap<usize, FnSummary> = ordered_fns
        .iter()
        .map(|&f| (f, FnSummary::default()))
        .collect();

    for _ in 0..16 {
        let mut changed = false;
        for &f in &ordered_fns {
            let raw = &raws[&f];
            let mut next = summaries[&f].clone();

            for b in &raw.returns_bin {
                resolve_bin_val(
                    b,
                    raw,
                    &summaries,
                    0,
                    &mut next.ret_bins,
                    &mut next.ret_bin_params,
                );
            }
            for cm in &raw.returns_cmd {
                resolve_cmd_val(
                    cm,
                    raw,
                    &summaries,
                    0,
                    &mut next.ret_cmds,
                    &mut next.ret_cmd_from_bin_params,
                    &mut next.ret_cmd_params,
                );
            }
            for cm in &raw.execs {
                resolve_cmd_val(
                    cm,
                    raw,
                    &summaries,
                    0,
                    &mut next.exec_bins,
                    &mut next.exec_bin_params,
                    &mut next.exec_cmd_params,
                );
            }
            for call in &raw.calls {
                let Some(cs) = summaries.get(&call.callee) else {
                    continue;
                };
                for &pk in &cs.exec_bin_params {
                    if let Some(args) = call.arg_bins.get(pk) {
                        for a in args {
                            resolve_bin_val(
                                a,
                                raw,
                                &summaries,
                                0,
                                &mut next.exec_bins,
                                &mut next.exec_bin_params,
                            );
                        }
                    }
                }
                for &pk in &cs.exec_cmd_params {
                    if let Some(args) = call.arg_cmds.get(pk) {
                        for a in args {
                            resolve_cmd_val(
                                a,
                                raw,
                                &summaries,
                                0,
                                &mut next.exec_bins,
                                &mut next.exec_bin_params,
                                &mut next.exec_cmd_params,
                            );
                        }
                    }
                }
            }

            let cur = &summaries[&f];
            if next.ret_bins.len() != cur.ret_bins.len()
                || next.ret_bin_params.len() != cur.ret_bin_params.len()
                || next.ret_cmds.len() != cur.ret_cmds.len()
                || next.ret_cmd_from_bin_params.len() != cur.ret_cmd_from_bin_params.len()
                || next.ret_cmd_params.len() != cur.ret_cmd_params.len()
                || next.exec_bins.len() != cur.exec_bins.len()
                || next.exec_bin_params.len() != cur.exec_bin_params.len()
                || next.exec_cmd_params.len() != cur.exec_cmd_params.len()
            {
                summaries.insert(f, next);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 5. Emit inferred spawn sites to each executed same-package binary's `main`.
    let mut main_cache: HashMap<(String, String), Option<usize>> = HashMap::new();
    let mut result = Vec::new();
    for &f in &ordered_fns {
        let mut bins: Vec<(String, String)> = summaries[&f].exec_bins.iter().cloned().collect();
        bins.sort();
        for (pkg, bin) in bins {
            let main_idx = *main_cache
                .entry((pkg.clone(), bin.clone()))
                .or_insert_with(|| crate::bin_main_def(ctx, defs, &pkg, &bin));
            if let Some(to) = main_idx {
                result.push((
                    f,
                    Site {
                        to,
                        kind: EdgeKind::Spawn,
                        cond: None,
                        via: Some(format!("bin:{bin}")),
                        inferred: true,
                    },
                ));
            }
        }
    }
    result
}
