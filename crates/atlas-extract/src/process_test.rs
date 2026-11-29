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
use syn::visit::{self, Visit};

/// Maximum concrete static argv combinations tracked per command or test before widening to
/// unknown (`None`).
const ARGV_MAX: usize = 16;

/// Output of child-process test analysis: inferred spawn sites plus static argv sequences per
/// `(test_fn, main_def)` when every transitive execution uses statically known literal arguments.
#[derive(Debug, Default)]
pub(crate) struct ProcessTestResult {
    pub sites: Vec<(usize, Site)>,
    /// `(from_def, main_def)` pairs emitted by `process_test`.
    pub exec_sites: HashSet<(usize, usize)>,
    /// `(test_def, main_def) -> Some(argvs)` when every execution of `main_def` reachable from
    /// `test_def` via `process_test` has statically known literal argv lists (`None` = unknown).
    pub test_argvs: HashMap<(usize, usize), Option<Vec<Vec<String>>>>,
}

/// Static string literal value inside a test/helper function.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum StrVal {
    Known(Vec<String>),
    Param(usize),
    Unknown,
}

/// Static slice/iterable of string literals inside a test/helper function.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SliceVal {
    Known(Vec<Vec<String>>),
    Param(usize),
    Unknown,
}

/// One argument-appending step on a `std::process::Command`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ArgStep {
    OneOf(Vec<String>),
    Seq(Vec<Vec<String>>),
    StrParam(usize),
    SliceParam(usize),
    Unknown,
}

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

/// A value that may carry a `std::process::Command` (or compatible) inside a function, paired with
/// the static argument steps appended to it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CmdVal {
    /// `Command::new(bin)` built from `bin`.
    New(BinVal, Vec<ArgStep>),
    /// Parameter `idx` of the enclosing function.
    Param(usize, Vec<ArgStep>),
    /// Return value of `call_sites[idx]` inside the enclosing function.
    CallRet(usize, Vec<ArgStep>),
}

impl CmdVal {
    fn steps_mut(&mut self) -> &mut Vec<ArgStep> {
        match self {
            CmdVal::New(_, s) | CmdVal::Param(_, s) | CmdVal::CallRet(_, s) => s,
        }
    }

    fn append_step(&mut self, step: ArgStep) {
        let steps = self.steps_mut();
        if steps.len() == 1 && steps[0] == ArgStep::Unknown {
            return;
        }
        if step == ArgStep::Unknown || steps.len() >= ARGV_MAX {
            steps.clear();
            steps.push(ArgStep::Unknown);
        } else {
            steps.push(step);
        }
    }

    fn mark_unknown_args(&mut self) {
        let steps = self.steps_mut();
        steps.clear();
        steps.push(ArgStep::Unknown);
    }
}

#[derive(Debug, Clone)]
struct CallSite {
    callee: usize,
    arg_bins: Vec<Vec<BinVal>>,
    arg_cmds: Vec<Vec<CmdVal>>,
    arg_strs: Vec<StrVal>,
    arg_slices: Vec<SliceVal>,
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

fn is_cmd_non_argv_passthrough(name: &str) -> bool {
    matches!(
        name,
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
    )
}

fn root_local_ident(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Path(p) if p.qself.is_none() => p.path.get_ident().map(ToString::to_string),
        syn::Expr::Paren(p) => root_local_ident(&p.expr),
        syn::Expr::Group(g) => root_local_ident(&g.expr),
        syn::Expr::Reference(r) => root_local_ident(&r.expr),
        syn::Expr::MethodCall(m) => root_local_ident(&m.receiver),
        _ => None,
    }
}

fn merge_str_val(dest: &mut StrVal, other: StrVal) {
    match (dest, other) {
        (StrVal::Unknown, _) => {}
        (d, StrVal::Unknown) => *d = StrVal::Unknown,
        (StrVal::Known(a), StrVal::Known(b)) => {
            for s in b {
                if a.len() >= ARGV_MAX && !a.contains(&s) {
                    *a = Vec::new();
                    return;
                }
                push_unique(a, s);
            }
        }
        (StrVal::Param(a), StrVal::Param(b)) if *a == b => {}
        (d, _) => *d = StrVal::Unknown,
    }
}

fn merge_slice_val(dest: &mut SliceVal, other: SliceVal) {
    match (dest, other) {
        (SliceVal::Unknown, _) => {}
        (d, SliceVal::Unknown) => *d = SliceVal::Unknown,
        (SliceVal::Known(a), SliceVal::Known(b)) => {
            for s in b {
                if a.len() >= ARGV_MAX && !a.contains(&s) {
                    *a = Vec::new();
                    return;
                }
                push_unique(a, s);
            }
        }
        (SliceVal::Param(a), SliceVal::Param(b)) if *a == b => {}
        (d, _) => *d = SliceVal::Unknown,
    }
}

fn merge_str_locals(dest: &mut HashMap<String, StrVal>, other: HashMap<String, StrVal>) {
    for (k, v) in other {
        match dest.get_mut(&k) {
            Some(cur) => {
                merge_str_val(cur, v);
                if matches!(cur, StrVal::Known(xs) if xs.is_empty()) {
                    *cur = StrVal::Unknown;
                }
            }
            None => {
                dest.insert(k, v);
            }
        }
    }
}

fn merge_slice_locals(dest: &mut HashMap<String, SliceVal>, other: HashMap<String, SliceVal>) {
    for (k, v) in other {
        match dest.get_mut(&k) {
            Some(cur) => {
                merge_slice_val(cur, v);
                if matches!(cur, SliceVal::Known(xs) if xs.is_empty()) {
                    *cur = SliceVal::Unknown;
                }
            }
            None => {
                dest.insert(k, v);
            }
        }
    }
}

fn str_val_to_step(v: StrVal) -> ArgStep {
    match v {
        StrVal::Known(xs) if !xs.is_empty() && xs.len() <= ARGV_MAX => ArgStep::OneOf(xs),
        StrVal::Param(k) => ArgStep::StrParam(k),
        _ => ArgStep::Unknown,
    }
}

fn slice_val_to_step(v: SliceVal) -> ArgStep {
    match v {
        SliceVal::Known(seqs) if !seqs.is_empty() && seqs.len() <= ARGV_MAX => ArgStep::Seq(seqs),
        SliceVal::Param(k) => ArgStep::SliceParam(k),
        _ => ArgStep::Unknown,
    }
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

fn is_process_command_new(ctx: &Ctx, doc: usize, call: &syn::ExprCall, at: Pos) -> bool {
    if call.args.len() != 1 {
        return false;
    }
    if let Some(raw) = ctx.symbol_at(doc, at) {
        return Symbol::parse(raw).is_some_and(|s| {
            s.package == "std" && s.impl_of() == Some(("Command", None))
                && s.method() == Some("new")
                && matches!(s.descriptors.first(), Some(crate::symbol::Desc::Namespace(n)) if n == "process")
        });
    }
    let syn::Expr::Path(path) = &*call.func else {
        return false;
    };
    let segments: Vec<_> = path
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    segments == ["Command", "new"] || segments == ["std", "process", "Command", "new"]
}

fn is_external_method(ctx: &Ctx, members: &HashSet<&str>, doc: usize, method_at: Pos) -> bool {
    match ctx.symbol_at(doc, method_at) {
        Some(sym) => Symbol::parse(sym).is_none_or(|p| !members.contains(p.package.as_str())),
        None => true,
    }
}

type Values = (Vec<BinVal>, Vec<CmdVal>);
type Locals = HashMap<String, Values>;

fn merge_locals(dest: &mut Locals, other: Locals) {
    for (name, (bins, cmds)) in other {
        let value = dest.entry(name).or_default();
        extend_unique(&mut value.0, bins);
        extend_unique(&mut value.1, cmds);
    }
}

fn restore_local(locals: &mut Locals, scope: &Locals, name: String) {
    if let Some(previous) = scope.get(&name) {
        locals.insert(name, previous.clone());
    } else {
        locals.remove(&name);
    }
}

struct FnAnalyzer<'a> {
    ctx: &'a Ctx<'a>,
    members: &'a HashSet<&'a str>,
    relevant_fns: &'a HashSet<usize>,
    const_bins_by_sym: &'a HashMap<&'a str, (String, String)>,
    const_strs_by_sym: &'a HashMap<&'a str, String>,
    doc: usize,
    doc_pkg: Option<&'a str>,
    lines: &'a [&'a str],
    locals: Locals,
    str_locals: HashMap<String, StrVal>,
    slice_locals: HashMap<String, SliceVal>,
    raw: FnRaw,
}

impl<'a> FnAnalyzer<'a> {
    fn pos(&self, span: Span) -> Pos {
        pos_of(self.lines, span.start())
    }

    fn bind_var(&mut self, name: String, bins: Vec<BinVal>, cmds: Vec<CmdVal>) {
        if bins.is_empty() && cmds.is_empty() {
            self.locals.remove(&name);
        } else {
            self.locals.insert(name, (bins, cmds));
        }
    }

    fn bind_str(&mut self, name: String, v: StrVal) {
        if matches!(v, StrVal::Unknown) {
            self.str_locals.remove(&name);
        } else {
            self.str_locals.insert(name, v);
        }
    }

    fn bind_slice(&mut self, name: String, v: SliceVal) {
        if matches!(v, SliceVal::Unknown) {
            self.slice_locals.remove(&name);
        } else {
            self.slice_locals.insert(name, v);
        }
    }

    fn eval_str_expr(&self, e: &syn::Expr) -> StrVal {
        match e {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) => StrVal::Known(vec![s.value()]),
            syn::Expr::Path(p) => {
                if p.qself.is_none()
                    && let Some(ident) = p.path.get_ident()
                {
                    let name = ident.to_string();
                    if let Some(v) = self.str_locals.get(&name) {
                        return v.clone();
                    }
                }
                if let Some(last) = p.path.segments.last() {
                    let at = self.pos(last.ident.span());
                    if let Some(sym) = self.ctx.symbol_at(self.doc, at)
                        && let Some(s) = self.const_strs_by_sym.get(sym)
                    {
                        return StrVal::Known(vec![s.clone()]);
                    }
                }
                StrVal::Unknown
            }
            syn::Expr::Paren(p) => self.eval_str_expr(&p.expr),
            syn::Expr::Group(g) => self.eval_str_expr(&g.expr),
            syn::Expr::Reference(r) => self.eval_str_expr(&r.expr),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                self.eval_str_expr(&u.expr)
            }
            syn::Expr::Call(c) if is_transparent_bin_ctor(c) => c
                .args
                .first()
                .map_or(StrVal::Unknown, |a| self.eval_str_expr(a)),
            syn::Expr::MethodCall(m)
                if matches!(
                    m.method.to_string().as_str(),
                    "as_str" | "as_ref" | "as_os_str" | "to_string" | "to_owned" | "clone" | "into"
                ) =>
            {
                self.eval_str_expr(&m.receiver)
            }
            _ => StrVal::Unknown,
        }
    }

    fn eval_slice_expr(&self, e: &syn::Expr) -> SliceVal {
        match e {
            syn::Expr::Array(a) => {
                let mut seqs: Vec<Vec<String>> = vec![Vec::new()];
                for el in &a.elems {
                    match self.eval_str_expr(el) {
                        StrVal::Known(opts) if !opts.is_empty() => {
                            let mut next = Vec::new();
                            for base in &seqs {
                                for o in &opts {
                                    if next.len() >= ARGV_MAX {
                                        return SliceVal::Unknown;
                                    }
                                    let mut row = base.clone();
                                    row.push(o.clone());
                                    push_unique(&mut next, row);
                                }
                            }
                            seqs = next;
                        }
                        _ => return SliceVal::Unknown,
                    }
                }
                SliceVal::Known(seqs)
            }
            syn::Expr::Macro(m) if m.mac.path.segments.last().is_some_and(|s| s.ident == "vec") => {
                let Ok(exprs) = m.mac.parse_body_with(
                    syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
                ) else {
                    return SliceVal::Unknown;
                };
                let mut seqs: Vec<Vec<String>> = vec![Vec::new()];
                for el in &exprs {
                    match self.eval_str_expr(el) {
                        StrVal::Known(opts) if !opts.is_empty() => {
                            let mut next = Vec::new();
                            for base in &seqs {
                                for o in &opts {
                                    if next.len() >= ARGV_MAX {
                                        return SliceVal::Unknown;
                                    }
                                    let mut row = base.clone();
                                    row.push(o.clone());
                                    push_unique(&mut next, row);
                                }
                            }
                            seqs = next;
                        }
                        _ => return SliceVal::Unknown,
                    }
                }
                SliceVal::Known(seqs)
            }
            syn::Expr::Path(p) if p.qself.is_none() => {
                if let Some(ident) = p.path.get_ident()
                    && let Some(v) = self.slice_locals.get(&ident.to_string())
                {
                    return v.clone();
                }
                SliceVal::Unknown
            }
            syn::Expr::Paren(p) => self.eval_slice_expr(&p.expr),
            syn::Expr::Group(g) => self.eval_slice_expr(&g.expr),
            syn::Expr::Reference(r) => self.eval_slice_expr(&r.expr),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                self.eval_slice_expr(&u.expr)
            }
            syn::Expr::MethodCall(m)
                if matches!(
                    m.method.to_string().as_str(),
                    "iter" | "into_iter" | "as_slice" | "as_ref" | "clone" | "copied"
                ) =>
            {
                self.eval_slice_expr(&m.receiver)
            }
            syn::Expr::Call(c) => {
                if let syn::Expr::Path(p) = &*c.func
                    && let Some(last) = p.path.segments.last()
                    && matches!(last.ident.to_string().as_str(), "Some" | "once")
                    && c.args.len() == 1
                {
                    return match self.eval_str_expr(&c.args[0]) {
                        StrVal::Known(opts) if !opts.is_empty() && opts.len() <= ARGV_MAX => {
                            SliceVal::Known(opts.into_iter().map(|s| vec![s]).collect())
                        }
                        _ => SliceVal::Unknown,
                    };
                }
                SliceVal::Unknown
            }
            _ => SliceVal::Unknown,
        }
    }

    /// Evaluates the element string values produced by iterating `expr` in `for pat in expr`.
    fn eval_iter_elem_str(&self, expr: &syn::Expr) -> StrVal {
        match self.eval_slice_expr(expr) {
            SliceVal::Known(seqs) if !seqs.is_empty() => {
                let mut vals = Vec::new();
                for seq in seqs {
                    for s in seq {
                        if vals.len() >= ARGV_MAX && !vals.contains(&s) {
                            return StrVal::Unknown;
                        }
                        push_unique(&mut vals, s);
                    }
                }
                if vals.is_empty() {
                    StrVal::Unknown
                } else {
                    StrVal::Known(vals)
                }
            }
            _ => StrVal::Unknown,
        }
    }

    fn eval_block(&mut self, b: &syn::Block) -> (Vec<BinVal>, Vec<CmdVal>) {
        let saved = self.locals.clone();
        let saved_str = self.str_locals.clone();
        let saved_slice = self.slice_locals.clone();
        let mut declared: HashSet<String> = HashSet::new();
        let mut last = (Vec::new(), Vec::new());
        let n = b.stmts.len();
        for (idx, stmt) in b.stmts.iter().enumerate() {
            match stmt {
                syn::Stmt::Local(l) => {
                    if let Some(init) = &l.init {
                        let sv = self.eval_str_expr(&init.expr);
                        let slv = self.eval_slice_expr(&init.expr);
                        let (bins, cmds) = self.eval_expr(&init.expr);
                        if let Some((_, div)) = &init.diverge {
                            self.eval_expr(div);
                        }
                        if let Some(name) = pat_ident(&l.pat) {
                            declared.insert(name.clone());
                            self.bind_var(name.clone(), bins, cmds);
                            self.bind_str(name.clone(), sv);
                            self.bind_slice(name, slv);
                        }
                    } else if let Some(name) = pat_ident(&l.pat) {
                        declared.insert(name.clone());
                        self.bind_var(name.clone(), Vec::new(), Vec::new());
                        self.bind_str(name.clone(), StrVal::Unknown);
                        self.bind_slice(name, SliceVal::Unknown);
                    }
                }
                syn::Stmt::Item(syn::Item::Const(c)) => {
                    let sv = self.eval_str_expr(&c.expr);
                    let slv = self.eval_slice_expr(&c.expr);
                    let (bins, _) = self.eval_expr(&c.expr);
                    let name = c.ident.to_string();
                    declared.insert(name.clone());
                    self.bind_var(name.clone(), bins, Vec::new());
                    self.bind_str(name.clone(), sv);
                    self.bind_slice(name, slv);
                }
                syn::Stmt::Item(syn::Item::Static(s)) => {
                    let sv = self.eval_str_expr(&s.expr);
                    let slv = self.eval_slice_expr(&s.expr);
                    let (bins, _) = self.eval_expr(&s.expr);
                    let name = s.ident.to_string();
                    declared.insert(name.clone());
                    self.bind_var(name.clone(), bins, Vec::new());
                    self.bind_str(name.clone(), sv);
                    self.bind_slice(name, slv);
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
            restore_local(&mut self.locals, &saved, name.clone());
            if let Some(prev) = saved_str.get(&name) {
                self.str_locals.insert(name.clone(), prev.clone());
            } else {
                self.str_locals.remove(&name);
            }
            if let Some(prev) = saved_slice.get(&name) {
                self.slice_locals.insert(name, prev.clone());
            } else {
                self.slice_locals.remove(&name);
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
                    if let Some(values) = self.locals.get(&name) {
                        return values.clone();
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
                let mut arg_strs = Vec::with_capacity(c.args.len());
                let mut arg_slices = Vec::with_capacity(c.args.len());
                for a in &c.args {
                    arg_strs.push(self.eval_str_expr(a));
                    arg_slices.push(self.eval_slice_expr(a));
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
                    if is_process_command_new(self.ctx, self.doc, c, call_at) {
                        let cmds: Vec<CmdVal> = arg_bins
                            .into_iter()
                            .next()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|b| CmdVal::New(b, Vec::new()))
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
                            arg_strs,
                            arg_slices,
                        });
                        return (
                            vec![BinVal::CallRet(idx)],
                            vec![CmdVal::CallRet(idx, Vec::new())],
                        );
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
                let recv_str = self.eval_str_expr(&m.receiver);
                let recv_slice = self.eval_slice_expr(&m.receiver);
                let (recv_bins, mut recv_cmds) = self.eval_expr(&m.receiver);
                let mut arg_bins = Vec::with_capacity(m.args.len() + 1);
                let mut arg_cmds = Vec::with_capacity(m.args.len() + 1);
                let mut arg_strs = Vec::with_capacity(m.args.len() + 1);
                let mut arg_slices = Vec::with_capacity(m.args.len() + 1);
                for a in &m.args {
                    arg_strs.push(self.eval_str_expr(a));
                    arg_slices.push(self.eval_slice_expr(a));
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
                    let mut all_strs = Vec::with_capacity(arg_strs.len() + 1);
                    all_strs.push(recv_str);
                    all_strs.extend(arg_strs);
                    let mut all_slices = Vec::with_capacity(arg_slices.len() + 1);
                    all_slices.push(recv_slice);
                    all_slices.extend(arg_slices);
                    let idx = self.raw.calls.len();
                    self.raw.calls.push(CallSite {
                        callee,
                        arg_bins: all_bins,
                        arg_cmds: all_cmds,
                        arg_strs: all_strs,
                        arg_slices: all_slices,
                    });
                    return (
                        vec![BinVal::CallRet(idx)],
                        vec![CmdVal::CallRet(idx, Vec::new())],
                    );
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
                    let added_step =
                        if matches!(method_name.as_str(), "arg" | "raw_arg") && m.args.len() == 1 {
                            Some(str_val_to_step(
                                arg_strs.into_iter().next().unwrap_or(StrVal::Unknown),
                            ))
                        } else if method_name == "args" && m.args.len() == 1 {
                            Some(slice_val_to_step(
                                arg_slices.into_iter().next().unwrap_or(SliceVal::Unknown),
                            ))
                        } else if is_cmd_non_argv_passthrough(&method_name) {
                            None
                        } else {
                            Some(ArgStep::Unknown)
                        };
                    if let Some(step) = added_step {
                        for cm in &mut recv_cmds {
                            cm.append_step(step.clone());
                        }
                        if let Some(var) = root_local_ident(&m.receiver)
                            && let Some((_, var_cmds)) = self.locals.get_mut(&var)
                        {
                            for cm in var_cmds.iter_mut() {
                                cm.append_step(step.clone());
                            }
                        }
                    }
                    recv_cmds
                } else {
                    Vec::new()
                };
                (out_bins, out_cmds)
            }
            syn::Expr::Let(l) => {
                let sv = self.eval_str_expr(&l.expr);
                let slv = self.eval_slice_expr(&l.expr);
                let (bins, cmds) = self.eval_expr(&l.expr);
                if let Some(name) = pat_ident(&l.pat) {
                    self.bind_var(name.clone(), bins, cmds);
                    self.bind_str(name.clone(), sv);
                    self.bind_slice(name, slv);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::If(i) => {
                self.eval_expr(&i.cond);
                let entry = self.locals.clone();
                let entry_str = self.str_locals.clone();
                let entry_slice = self.slice_locals.clone();
                let (mut bins, mut cmds) = self.eval_block(&i.then_branch);
                let taken = std::mem::replace(&mut self.locals, entry);
                let taken_str = std::mem::replace(&mut self.str_locals, entry_str);
                let taken_slice = std::mem::replace(&mut self.slice_locals, entry_slice);
                if let Some((_, other)) = &i.else_branch {
                    let (eb, ec) = self.eval_expr(other);
                    extend_unique(&mut bins, eb);
                    extend_unique(&mut cmds, ec);
                }
                merge_locals(&mut self.locals, taken);
                merge_str_locals(&mut self.str_locals, taken_str);
                merge_slice_locals(&mut self.slice_locals, taken_slice);
                (bins, cmds)
            }
            syn::Expr::Match(m) => {
                let scrut_str = self.eval_str_expr(&m.expr);
                let scrut_slice = self.eval_slice_expr(&m.expr);
                let scrutinee = self.eval_expr(&m.expr);
                let entry = self.locals.clone();
                let entry_str = self.str_locals.clone();
                let entry_slice = self.slice_locals.clone();
                let mut exit = Locals::new();
                let mut exit_str = HashMap::new();
                let mut exit_slice = HashMap::new();
                let (mut bins, mut cmds) = Values::default();
                for arm in &m.arms {
                    self.locals.clone_from(&entry);
                    self.str_locals.clone_from(&entry_str);
                    self.slice_locals.clone_from(&entry_slice);
                    let bound = pat_ident(&arm.pat);
                    if let Some(name) = &bound {
                        self.locals.insert(name.clone(), scrutinee.clone());
                        self.bind_str(name.clone(), scrut_str.clone());
                        self.bind_slice(name.clone(), scrut_slice.clone());
                    }
                    if let Some((_, guard)) = &arm.guard {
                        self.eval_expr(guard);
                    }
                    let (ab, ac) = self.eval_expr(&arm.body);
                    extend_unique(&mut bins, ab);
                    extend_unique(&mut cmds, ac);
                    if let Some(name) = bound {
                        restore_local(&mut self.locals, &entry, name.clone());
                        if let Some(prev) = entry_str.get(&name) {
                            self.str_locals.insert(name.clone(), prev.clone());
                        } else {
                            self.str_locals.remove(&name);
                        }
                        if let Some(prev) = entry_slice.get(&name) {
                            self.slice_locals.insert(name, prev.clone());
                        } else {
                            self.slice_locals.remove(&name);
                        }
                    }
                    merge_locals(&mut exit, std::mem::take(&mut self.locals));
                    merge_str_locals(&mut exit_str, std::mem::take(&mut self.str_locals));
                    merge_slice_locals(&mut exit_slice, std::mem::take(&mut self.slice_locals));
                }
                self.locals = exit;
                self.str_locals = exit_str;
                self.slice_locals = exit_slice;
                (bins, cmds)
            }
            syn::Expr::ForLoop(f) => {
                let iter_elem = self.eval_iter_elem_str(&f.expr);
                self.eval_expr(&f.expr);
                let entry = self.locals.clone();
                let entry_str = self.str_locals.clone();
                let entry_slice = self.slice_locals.clone();
                let bound = pat_ident(&f.pat);
                if let Some(name) = &bound {
                    self.locals.remove(name);
                    self.bind_str(name.clone(), iter_elem);
                    self.slice_locals.remove(name);
                }
                self.eval_block(&f.body);
                if let Some(name) = bound {
                    restore_local(&mut self.locals, &entry, name.clone());
                    if let Some(prev) = entry_str.get(&name) {
                        self.str_locals.insert(name.clone(), prev.clone());
                    } else {
                        self.str_locals.remove(&name);
                    }
                    if let Some(prev) = entry_slice.get(&name) {
                        self.slice_locals.insert(name, prev.clone());
                    } else {
                        self.slice_locals.remove(&name);
                    }
                }
                // Any outer Command variable mutated in a loop gets conservative unknown args.
                for (name, (_, prev_cmds)) in &entry {
                    if let Some((_, cur_cmds)) = self.locals.get_mut(name)
                        && cur_cmds != prev_cmds
                    {
                        for cm in cur_cmds.iter_mut() {
                            cm.mark_unknown_args();
                        }
                    }
                }
                merge_locals(&mut self.locals, entry);
                merge_str_locals(&mut self.str_locals, entry_str);
                merge_slice_locals(&mut self.slice_locals, entry_slice);
                Values::default()
            }
            syn::Expr::While(w) => {
                self.eval_expr(&w.cond);
                let entry = self.locals.clone();
                let entry_str = self.str_locals.clone();
                let entry_slice = self.slice_locals.clone();
                self.eval_block(&w.body);
                for (name, (_, prev_cmds)) in &entry {
                    if let Some((_, cur_cmds)) = self.locals.get_mut(name)
                        && cur_cmds != prev_cmds
                    {
                        for cm in cur_cmds.iter_mut() {
                            cm.mark_unknown_args();
                        }
                    }
                }
                merge_locals(&mut self.locals, entry);
                merge_str_locals(&mut self.str_locals, entry_str);
                merge_slice_locals(&mut self.slice_locals, entry_slice);
                Values::default()
            }
            syn::Expr::Loop(l) => {
                let entry = self.locals.clone();
                self.eval_block(&l.body);
                for (name, (_, prev_cmds)) in &entry {
                    if let Some((_, cur_cmds)) = self.locals.get_mut(name)
                        && cur_cmds != prev_cmds
                    {
                        for cm in cur_cmds.iter_mut() {
                            cm.mark_unknown_args();
                        }
                    }
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Block(b) => self.eval_block(&b.block),
            syn::Expr::Unsafe(u) => self.eval_block(&u.block),
            syn::Expr::Async(a) => self.eval_block(&a.block),
            syn::Expr::Assign(a) => {
                let sv = self.eval_str_expr(&a.right);
                let slv = self.eval_slice_expr(&a.right);
                let (bins, cmds) = self.eval_expr(&a.right);
                self.eval_expr(&a.left);
                if let syn::Expr::Path(p) = &*a.left
                    && p.qself.is_none()
                    && let Some(ident) = p.path.get_ident()
                {
                    let name = ident.to_string();
                    self.bind_var(name.clone(), bins, cmds);
                    self.bind_str(name.clone(), sv);
                    self.bind_slice(name, slv);
                }
                (Vec::new(), Vec::new())
            }
            syn::Expr::Closure(cl) => {
                let saved = self.locals.clone();
                let saved_str = self.str_locals.clone();
                let saved_slice = self.slice_locals.clone();
                for p in &cl.inputs {
                    if let Some(name) = pat_ident(p) {
                        self.locals.remove(&name);
                        self.str_locals.remove(&name);
                        self.slice_locals.remove(&name);
                    }
                }
                self.eval_expr(&cl.body);
                self.locals = saved;
                self.str_locals = saved_str;
                self.slice_locals = saved_slice;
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

/// Evaluates a simple top-level `const`/`static` initializer for a direct string literal.
fn const_init_str(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Paren(p) => const_init_str(&p.expr),
        syn::Expr::Group(g) => const_init_str(&g.expr),
        syn::Expr::Reference(r) => const_init_str(&r.expr),
        _ => None,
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

#[derive(Default)]
struct FunctionBodies<'ast>(Vec<(&'ast syn::Signature, &'ast syn::Block)>);

impl<'ast> Visit<'ast> for FunctionBodies<'ast> {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.0.push((&item.sig, &item.block));
        visit::visit_block(self, &item.block);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.0.push((&item.sig, &item.block));
        visit::visit_block(self, &item.block);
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
        CmdVal::New(b, _) => {
            resolve_bin_val(b, raw, summaries, depth + 1, out_bins, out_bin_params);
        }
        CmdVal::Param(k, _) => {
            out_cmd_params.insert(*k);
        }
        CmdVal::CallRet(call_idx, _) => {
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

/// Concrete argv set (`None` = unknown/dynamic, `Some(list)` = finite non-empty static argv lists).
type ResolvedArgvs = Option<Vec<Vec<String>>>;

#[derive(Default, Clone)]
struct EvalEnv {
    param_bins: Vec<HashSet<(String, String)>>,
    param_cmds: Vec<Vec<((String, String), ResolvedArgvs)>>,
    param_strs: Vec<Option<Vec<String>>>,
    param_slices: Vec<Option<Vec<Vec<String>>>>,
}

fn merge_argvs(dest: &mut Option<ResolvedArgvs>, incoming: ResolvedArgvs) {
    match dest {
        None => *dest = Some(incoming),
        Some(None) => {}
        Some(Some(existing)) => match incoming {
            None => *dest = Some(None),
            Some(list) => {
                for argv in list {
                    if existing.len() >= ARGV_MAX && !existing.contains(&argv) {
                        *dest = Some(None);
                        return;
                    }
                    push_unique(existing, argv);
                }
            }
        },
    }
}

fn apply_steps(base: ResolvedArgvs, steps: &[ArgStep], env: &EvalEnv) -> ResolvedArgvs {
    let mut cur = base?;
    for step in steps {
        match step {
            ArgStep::Unknown => return None,
            ArgStep::OneOf(opts) => {
                if opts.is_empty() {
                    return None;
                }
                let mut next = Vec::new();
                for row in &cur {
                    for o in opts {
                        if next.len() >= ARGV_MAX {
                            return None;
                        }
                        let mut r = row.clone();
                        r.push(o.clone());
                        push_unique(&mut next, r);
                    }
                }
                cur = next;
            }
            ArgStep::Seq(seqs) => {
                if seqs.is_empty() {
                    return None;
                }
                let mut next = Vec::new();
                for row in &cur {
                    for s in seqs {
                        if next.len() >= ARGV_MAX {
                            return None;
                        }
                        let mut r = row.clone();
                        r.extend(s.iter().cloned());
                        push_unique(&mut next, r);
                    }
                }
                cur = next;
            }
            ArgStep::StrParam(pk) => {
                let opts = env.param_strs.get(*pk)?.as_ref()?;
                if opts.is_empty() {
                    return None;
                }
                let mut next = Vec::new();
                for row in &cur {
                    for o in opts {
                        if next.len() >= ARGV_MAX {
                            return None;
                        }
                        let mut r = row.clone();
                        r.push(o.clone());
                        push_unique(&mut next, r);
                    }
                }
                cur = next;
            }
            ArgStep::SliceParam(pk) => {
                let seqs = env.param_slices.get(*pk)?.as_ref()?;
                if seqs.is_empty() {
                    return None;
                }
                let mut next = Vec::new();
                for row in &cur {
                    for s in seqs {
                        if next.len() >= ARGV_MAX {
                            return None;
                        }
                        let mut r = row.clone();
                        r.extend(s.iter().cloned());
                        push_unique(&mut next, r);
                    }
                }
                cur = next;
            }
        }
    }
    Some(cur)
}

fn eval_str_in_env(v: &StrVal, env: &EvalEnv) -> Option<Vec<String>> {
    match v {
        StrVal::Known(xs) if !xs.is_empty() && xs.len() <= ARGV_MAX => Some(xs.clone()),
        StrVal::Param(k) => env.param_strs.get(*k).cloned().flatten(),
        _ => None,
    }
}

fn eval_slice_in_env(v: &SliceVal, env: &EvalEnv) -> Option<Vec<Vec<String>>> {
    match v {
        SliceVal::Known(seqs) if !seqs.is_empty() && seqs.len() <= ARGV_MAX => Some(seqs.clone()),
        SliceVal::Param(k) => env.param_slices.get(*k).cloned().flatten(),
        _ => None,
    }
}

fn eval_bin_in_env(
    val: &BinVal,
    raw: &FnRaw,
    env: &EvalEnv,
    raws: &HashMap<usize, FnRaw>,
    depth: usize,
) -> HashSet<(String, String)> {
    let mut out = HashSet::new();
    if depth > 8 {
        return out;
    }
    match val {
        BinVal::Env { pkg, bin } => {
            out.insert((pkg.clone(), bin.clone()));
        }
        BinVal::Param(k) => {
            if let Some(s) = env.param_bins.get(*k) {
                out.extend(s.iter().cloned());
            }
        }
        BinVal::CallRet(call_idx) => {
            let call = &raw.calls[*call_idx];
            if let Some(callee_raw) = raws.get(&call.callee) {
                let child_env = build_call_env(call, raw, env, raws, depth + 1);
                for b in &callee_raw.returns_bin {
                    out.extend(eval_bin_in_env(b, callee_raw, &child_env, raws, depth + 1));
                }
            }
        }
    }
    out
}

fn eval_cmd_in_env(
    val: &CmdVal,
    raw: &FnRaw,
    env: &EvalEnv,
    raws: &HashMap<usize, FnRaw>,
    depth: usize,
) -> Vec<((String, String), ResolvedArgvs)> {
    if depth > 8 {
        return Vec::new();
    }
    match val {
        CmdVal::New(b, steps) => {
            let bins = eval_bin_in_env(b, raw, env, raws, depth + 1);
            let argvs = apply_steps(Some(vec![Vec::new()]), steps, env);
            bins.into_iter().map(|bin| (bin, argvs.clone())).collect()
        }
        CmdVal::Param(k, steps) => env
            .param_cmds
            .get(*k)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|(bin, base)| (bin, apply_steps(base, steps, env)))
            .collect(),
        CmdVal::CallRet(call_idx, steps) => {
            let call = &raw.calls[*call_idx];
            let Some(callee_raw) = raws.get(&call.callee) else {
                return Vec::new();
            };
            let child_env = build_call_env(call, raw, env, raws, depth + 1);
            let mut out = Vec::new();
            for ret_cm in &callee_raw.returns_cmd {
                for (bin, base) in eval_cmd_in_env(ret_cm, callee_raw, &child_env, raws, depth + 1)
                {
                    out.push((bin, apply_steps(base, steps, env)));
                }
            }
            out
        }
    }
}

fn build_call_env(
    call: &CallSite,
    caller_raw: &FnRaw,
    caller_env: &EvalEnv,
    raws: &HashMap<usize, FnRaw>,
    depth: usize,
) -> EvalEnv {
    let param_bins = call
        .arg_bins
        .iter()
        .map(|bs| {
            let mut s = HashSet::new();
            for b in bs {
                s.extend(eval_bin_in_env(b, caller_raw, caller_env, raws, depth));
            }
            s
        })
        .collect();
    let param_cmds = call
        .arg_cmds
        .iter()
        .map(|cs| {
            let mut v = Vec::new();
            for c in cs {
                v.extend(eval_cmd_in_env(c, caller_raw, caller_env, raws, depth));
            }
            v
        })
        .collect();
    let param_strs = call
        .arg_strs
        .iter()
        .map(|s| eval_str_in_env(s, caller_env))
        .collect();
    let param_slices = call
        .arg_slices
        .iter()
        .map(|s| eval_slice_in_env(s, caller_env))
        .collect();
    EvalEnv {
        param_bins,
        param_cmds,
        param_strs,
        param_slices,
    }
}

fn collect_exec_argvs(
    f: usize,
    env: &EvalEnv,
    raws: &HashMap<usize, FnRaw>,
    summaries: &HashMap<usize, FnSummary>,
    main_cache: &HashMap<(String, String), Option<usize>>,
    depth: usize,
    acc: &mut HashMap<usize, Option<ResolvedArgvs>>,
) {
    let Some(raw) = raws.get(&f) else { return };
    if depth > 8 {
        if let Some(sum) = summaries.get(&f) {
            for bin in &sum.exec_bins {
                if let Some(Some(main_idx)) = main_cache.get(bin) {
                    acc.insert(*main_idx, Some(None));
                }
            }
        }
        return;
    }
    for cm in &raw.execs {
        for (bin, argvs) in eval_cmd_in_env(cm, raw, env, raws, depth) {
            if let Some(Some(main_idx)) = main_cache.get(&bin) {
                merge_argvs(acc.entry(*main_idx).or_insert(None), argvs);
            }
        }
    }
    for call in &raw.calls {
        let child_env = build_call_env(call, raw, env, raws, depth + 1);
        collect_exec_argvs(
            call.callee,
            &child_env,
            raws,
            summaries,
            main_cache,
            depth + 1,
            acc,
        );
    }
}

/// Produces inferred `spawn` sites from test and test-only functions to the `main` function of any
/// same-package Cargo binary they execute via `CARGO_BIN_EXE_<name>` + `Command::output`/`status`/
/// `spawn`, together with statically resolved argv lists per `(test_def, main_def)`.
pub(crate) fn edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    out: &[Vec<Site>],
) -> ProcessTestResult {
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
        return ProcessTestResult::default();
    }

    // 2. Find the connected component of test/test-only functions that may carry `CARGO_BIN_EXE_`.
    let mut const_bins_by_sym = HashMap::new();
    for &di in &bin_docs {
        let document = &ctx.ix.documents[di];
        let (Some(syntax), Some(text), Some(pkg)) = (
            ctx.syntax[di].as_ref(),
            ctx.text(di),
            ctx.ws.package_of(&document.path),
        ) else {
            continue;
        };
        let lines: Vec<_> = text.lines().collect();
        for c in &syntax.consts {
            if !syntax
                .strings
                .iter()
                .any(|(p, value)| c.init.contains(*p) && value.starts_with("CARGO_BIN_EXE_"))
            {
                continue;
            }
            let Some(def) = document.defs.iter().find(|d| d.at == c.at) else {
                continue;
            };
            let bin = crate::source::cut(&lines, c.init)
                .and_then(|item| syn::parse_str::<syn::Expr>(&item.code).ok())
                .and_then(|expr| const_init_bin(&expr));
            if let Some(bin) = bin {
                const_bins_by_sym.insert(def.symbol.as_ref(), (pkg.name.clone(), bin));
            }
        }
    }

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
                .any(|r| const_bins_by_sym.contains_key(r.symbol.as_ref()))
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
        return ProcessTestResult::default();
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

    let mut const_strs_by_sym: HashMap<&str, String> = HashMap::new();
    for &di in &relevant_docs {
        let document = &ctx.ix.documents[di];
        let (Some(syntax), Some(text)) = (ctx.syntax[di].as_ref(), ctx.text(di)) else {
            continue;
        };
        let lines: Vec<_> = text.lines().collect();
        for c in &syntax.consts {
            let Some(def) = document.defs.iter().find(|d| d.at == c.at) else {
                continue;
            };
            if let Some(s) = crate::source::cut(&lines, c.init)
                .and_then(|item| syn::parse_str::<syn::Expr>(&item.code).ok())
                .and_then(|expr| const_init_str(&expr))
            {
                const_strs_by_sym.insert(def.symbol.as_ref(), s);
            }
        }
    }

    // Reparse just the test files participating in executable path flow.
    let mut raws: HashMap<usize, FnRaw> = HashMap::new();
    for &di in &relevant_docs {
        let Some(text) = ctx.text(di) else { continue };
        let doc_pkg = ctx
            .ws
            .package_of(&ctx.ix.documents[di].path)
            .map(|p| p.name.as_str());
        if let Ok(file) = syn::parse_file(text) {
            let lines: Vec<&str> = text.lines().collect();
            let mut bodies = FunctionBodies::default();
            bodies.visit_file(&file);
            for (sig, block) in bodies.0 {
                let pos = pos_of(&lines, sig.ident.span().start());
                let Some(&index) = relevant_by_pos.get(&(di, pos)) else {
                    continue;
                };
                let mut analyzer = FnAnalyzer {
                    ctx,
                    members,
                    relevant_fns: &relevant_fns,
                    const_bins_by_sym: &const_bins_by_sym,
                    const_strs_by_sym: &const_strs_by_sym,
                    doc: di,
                    doc_pkg,
                    lines: &lines,
                    locals: Locals::default(),
                    str_locals: HashMap::new(),
                    slice_locals: HashMap::new(),
                    raw: FnRaw::default(),
                };
                for (pidx, input) in sig.inputs.iter().enumerate() {
                    let name = match input {
                        syn::FnArg::Receiver(_) => Some("self".to_owned()),
                        syn::FnArg::Typed(pt) => pat_ident(&pt.pat),
                    };
                    if let Some(name) = name {
                        analyzer.bind_var(
                            name.clone(),
                            vec![BinVal::Param(pidx)],
                            vec![CmdVal::Param(pidx, Vec::new())],
                        );
                        analyzer.bind_str(name.clone(), StrVal::Param(pidx));
                        analyzer.bind_slice(name, SliceVal::Param(pidx));
                    }
                }
                let (bins, cmds) = analyzer.eval_block(block);
                extend_unique(&mut analyzer.raw.returns_bin, bins);
                extend_unique(&mut analyzer.raw.returns_cmd, cmds);
                raws.insert(index, analyzer.raw);
            }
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

    loop {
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
    let mut sites = Vec::new();
    let mut exec_sites = HashSet::new();
    for &f in &ordered_fns {
        let mut bins: Vec<(String, String)> = summaries[&f].exec_bins.iter().cloned().collect();
        bins.sort();
        for (pkg, bin) in bins {
            let main_idx = *main_cache
                .entry((pkg.clone(), bin.clone()))
                .or_insert_with(|| crate::bin_main_def(ctx, defs, &pkg, &bin));
            if let Some(to) = main_idx {
                exec_sites.insert((f, to));
                sites.push((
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

    // 6. Resolve per-test static argv lists across direct executions and test-only helper calls.
    let mut test_argvs: HashMap<(usize, usize), Option<Vec<Vec<String>>>> = HashMap::new();
    for &f in &ordered_fns {
        if defs[f].role != Role::Test {
            continue;
        }
        let mut acc: HashMap<usize, Option<ResolvedArgvs>> = HashMap::new();
        collect_exec_argvs(
            f,
            &EvalEnv::default(),
            &raws,
            &summaries,
            &main_cache,
            0,
            &mut acc,
        );
        for (main_idx, maybe_argvs) in acc {
            if let Some(resolved) = maybe_argvs {
                test_argvs.insert((f, main_idx), resolved);
            }
        }
    }

    ProcessTestResult {
        sites,
        exec_sites,
        test_argvs,
    }
}
