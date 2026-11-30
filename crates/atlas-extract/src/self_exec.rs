//! Narrow, proof-based product self-exec command-factory subcommand analysis.
//!
//! Composes existing single-pass [`crate::syntax`] metadata (`Shape`, `LocalBind`, `FieldWrite`,
//! `Call`, `CmdFactory`, `mut_bindings`), SCIP local/field/std symbols, and
//! [`crate::adapters::CliSubcommand`] registrations to connect a product function's actual
//! `std::process::Command::{spawn, status, output}` call on a command factory to a registered CLI
//! subcommand root of the same binary when:
//!
//! 1. The command executable is proven to originate from `std::env::current_exe()` in a graph
//!    function `origin_fn` reachable from binary `B`, flowing only through immutable single-assigned
//!    locals/parameters (rejecting any `mut`-pattern binding or reassignment).
//! 2. A strict 0-arg command factory builds `Command::new(exe)` with constant literal `.arg`/`.args`
//!    statements (all SCIP-verified on `std::process::Command`) and flows through immutable locals,
//!    parameters, `Option::Some` / `Option::filter`, and per-literal struct fields.
//! 3. `spawn_fn` invokes that factory (`start()`), chains only SCIP-verified `Command` stdio
//!    configuration (`stdin`/`stdout`/`stderr`), and executes SCIP-verified
//!    `std::process::Command::{spawn, status, output}` outside uninvoked `let`-bound closures.
//! 4. Binary `B` reaches `origin_fn`, `spawn_fn`, and a unique registered leaf CLI subcommand whose
//!    word path matches the factory's constant leading argument prefix.
use crate::adapters::CliSubcommand;
use crate::index::{Kind, Pos};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{BindPat, Call, CmdFactory, FieldWrite, Shape};
use crate::{Ctx, Def, EdgeKind, Role, Site};
use std::collections::{HashMap, HashSet};

const VAL_MAX: usize = 16;
const STRUCT_DEPTH_MAX: usize = 4;
const EVAL_DEPTH_MAX: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Val<'a> {
    /// Result of `std::env::current_exe()` called inside `origin_fn`.
    CurrentExe(usize),
    /// A strict 0-arg command factory building `Command::new(current_exe)` with constant args.
    Factory { origin_fn: usize, args: Vec<String> },
    /// A specific struct literal `(doc, struct_at)` carrying evaluated field values.
    Struct {
        doc: usize,
        at: Pos,
        fields: Vec<(&'a str, Vec<Val<'a>>)>,
    },
}

struct BinProg {
    reach: HashSet<usize>,
}

fn is_current_exe_sym(raw: &str) -> bool {
    Symbol::parse(raw).is_some_and(|s| {
        s.package == "std"
            && matches!(
                s.descriptors.as_slice(),
                [Desc::Namespace(ns), Desc::Method(m, _)] if ns == "env" && m == "current_exe"
            )
    })
}

fn is_command_method_sym(raw: &str, name: &str) -> bool {
    Symbol::parse(raw).is_some_and(|s| {
        s.package == "std"
            && s.impl_of() == Some(("Command", None))
            && s.method() == Some(name)
            && matches!(s.descriptors.first(), Some(Desc::Namespace(n)) if n == "process")
    })
}

fn is_command_exec_sym(raw: &str, name: &str) -> bool {
    matches!(name, "spawn" | "status" | "output") && is_command_method_sym(raw, name)
}

fn is_command_stdio_sym(raw: &str, name: &str) -> bool {
    matches!(name, "stdin" | "stdout" | "stderr") && is_command_method_sym(raw, name)
}

fn is_wrapper_call_sym(raw: &str) -> bool {
    let Some(s) = Symbol::parse(raw) else {
        return false;
    };
    matches!(s.package.as_str(), "core" | "std") && raw.ends_with("Option#Some#")
}

fn is_passthrough_method_sym(raw: &str, name: &str) -> bool {
    let Some(s) = Symbol::parse(raw) else {
        return false;
    };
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
                && (raw.contains("Context#")
                    || s.impl_of()
                        .is_some_and(|(_, tr)| tr.is_some_and(|t| t.starts_with("Context<"))))
        }
        _ => false,
    }
}

fn is_mut_ref_sig(sig: &str) -> bool {
    let bytes = sig.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if bytes.get(i) == Some(&b'\'') {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
            if bytes[i..].starts_with(b"mut")
                && bytes
                    .get(i + 3)
                    .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
            {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn push_unique_val<'a>(dst: &mut Vec<Val<'a>>, v: Val<'a>) -> bool {
    if dst.len() >= VAL_MAX || dst.contains(&v) {
        return false;
    }
    dst.push(v);
    true
}

/// Resolves a struct literal field write's SCIP `Kind::Field` symbol (mirrors `context.rs`).
fn resolve_field_write<'a>(ctx: &Ctx<'a>, di: usize, fw: &FieldWrite) -> Option<&'a str> {
    if let Some(sym) = ctx.symbol_at(di, fw.field_at)
        && ctx.ix.kind(sym) == Kind::Field
    {
        return Some(sym);
    }
    let struct_sym = if fw.struct_name.as_deref() == Some("Self") {
        let g = ctx.enclosing(di, fw.field_at)?;
        let impl_ty = ctx.defs[g].sym.impl_of().map(|(ty, _)| ty)?;
        let short = crate::symbol::short_type(impl_ty);
        let name = short.split('<').next().unwrap_or(short);
        let name = name.rsplit("::").next().unwrap_or(name);
        let pkg = ctx.defs[g].sym.package.as_str();
        let suffix = format!("/{name}#");
        ctx.ix
            .symbols
            .keys()
            .find(|s| {
                s.ends_with(&suffix)
                    && ctx.ix.kind(s) == Kind::Type
                    && Symbol::parse(s).is_some_and(|p| p.package == pkg)
            })
            .map(|s| &**s)
    } else if let Some(sat) = fw.struct_at {
        ctx.symbol_at(di, sat)
            .filter(|sym| ctx.ix.kind(sym) == Kind::Type)
    } else {
        None
    }?;
    let candidate = format!("{struct_sym}{}.", fw.field_name);
    ctx.ix
        .symbols
        .get_key_value(candidate.as_str())
        .filter(|(_, info)| info.kind == Kind::Field)
        .map(|(k, _)| &**k)
}

type LocalWrites<'a> = HashMap<&'a str, Vec<(Shape, Option<usize>)>>;

struct State<'a> {
    ctx: &'a Ctx<'a>,
    current_exe_calls: HashMap<(usize, Pos), usize>,
    local_defs: Vec<HashMap<&'a str, Pos>>,
    local_inits: Vec<LocalWrites<'a>>,
    mut_locals: Vec<HashSet<&'a str>>,
    fn_params: Vec<Vec<Option<Pos>>>,
    fn_has_self: Vec<bool>,
    calls_by_at: HashMap<(usize, Pos), Option<&'a Call>>,
    identity_return_param: HashMap<usize, usize>,
    struct_fields: HashMap<(usize, Pos), Vec<(&'a str, &'a Shape)>>,
    cmd_factories: HashMap<(usize, Pos), &'a CmdFactory>,
    param_vals: HashMap<(usize, usize), Vec<Val<'a>>>,
}

impl<'a> State<'a> {
    fn local_sym_at(&self, doc: usize, pos: Pos) -> Option<&'a str> {
        let d = &self.ctx.ix.documents[doc];
        let i = d.local_occ.partition_point(|(q, _, _)| *q < pos);
        d.local_occ
            .get(i)
            .filter(|(q, _, _)| *q == pos)
            .map(|(_, sym, _)| &**sym)
    }

    fn call_arg_shape<'b>(
        &'b self,
        doc: usize,
        at: Pos,
        method: bool,
        callee: usize,
        pidx: usize,
        fallback: Option<&'b Shape>,
    ) -> Option<&'b Shape> {
        if let Some(opt_call) = self.calls_by_at.get(&(doc, at)) {
            let call = (*opt_call)?;
            if call.method != method {
                return None;
            }
            return if method {
                if !self.fn_has_self[callee] {
                    return None;
                }
                if pidx == 0 {
                    call.recv.as_ref().or(fallback)
                } else {
                    call.shapes.get(pidx - 1)
                }
            } else {
                call.shapes.get(pidx)
            };
        }
        (pidx == 0).then_some(fallback).flatten()
    }

    /// Returns the formal parameter index when `sh` inside `func` evaluates solely to an
    /// unmodified formal parameter (directly, via transparent ref/deref or immutable single-bound
    /// local aliases, or through another proven identity-return function).
    fn resolve_identity_param(
        &self,
        doc: usize,
        func: usize,
        sh: &Shape,
        depth: usize,
    ) -> Option<usize> {
        if depth > EVAL_DEPTH_MAX {
            return None;
        }
        match sh {
            Shape::Ref(inner) | Shape::Deref(inner) => {
                self.resolve_identity_param(doc, func, inner, depth + 1)
            }
            Shape::Local(pos) => {
                let sym = self.local_sym_at(doc, *pos)?;
                if self.mut_locals[doc].contains(sym) {
                    return None;
                }
                let writes = self.local_inits[doc].get(sym);
                if let Some(&def_pos) = self.local_defs[doc].get(sym)
                    && let Some(pidx) = self.fn_params[func]
                        .iter()
                        .position(|op| *op == Some(def_pos))
                {
                    if writes.is_some_and(|w| !w.is_empty()) {
                        return None;
                    }
                    if self.ctx.ix.documents[doc]
                        .local_info
                        .get(sym)
                        .and_then(|info| info.sig.as_deref())
                        .is_some_and(is_mut_ref_sig)
                    {
                        return None;
                    }
                    return Some(pidx);
                }
                let [(init_sh, None)] = writes.map(Vec::as_slice)? else {
                    return None;
                };
                self.resolve_identity_param(doc, func, init_sh, depth + 1)
            }
            Shape::CallPath(at, first_arg) => {
                let raw = self.ctx.symbol_at(doc, *at)?;
                let callee = self
                    .ctx
                    .resolve(raw, doc, *at)
                    .filter(|&i| self.identity_return_param.contains_key(&i))?;
                let inner_pidx = self.identity_return_param[&callee];
                let arg_sh =
                    self.call_arg_shape(doc, *at, false, callee, inner_pidx, first_arg.as_deref())?;
                self.resolve_identity_param(doc, func, arg_sh, depth + 1)
            }
            Shape::MethodCall(recv, _, at) => {
                let raw = self.ctx.symbol_at(doc, *at)?;
                let callee = self
                    .ctx
                    .resolve(raw, doc, *at)
                    .filter(|&i| self.identity_return_param.contains_key(&i))?;
                let inner_pidx = self.identity_return_param[&callee];
                let arg_sh =
                    self.call_arg_shape(doc, *at, true, callee, inner_pidx, Some(recv.as_ref()))?;
                self.resolve_identity_param(doc, func, arg_sh, depth + 1)
            }
            _ => None,
        }
    }

    fn eval_shape(
        &self,
        doc: usize,
        func: Option<usize>,
        sh: &Shape,
        tuple_elem: Option<usize>,
        struct_depth: usize,
        depth: usize,
    ) -> Vec<Val<'a>> {
        if depth > EVAL_DEPTH_MAX {
            return Vec::new();
        }
        if let Some(idx) = tuple_elem {
            if let Shape::Tuple(elems) = sh {
                return elems
                    .get(idx)
                    .map(|el| self.eval_shape(doc, func, el, None, struct_depth, depth + 1))
                    .unwrap_or_default();
            }
            return Vec::new();
        }
        match sh {
            Shape::Ref(inner) | Shape::Deref(inner) | Shape::Cast(inner, _) => {
                self.eval_shape(doc, func, inner, None, struct_depth, depth + 1)
            }
            Shape::Closure(at) => {
                let Some(cf) = self.cmd_factories.get(&(doc, *at)) else {
                    return Vec::new();
                };
                if cf.args.is_empty() {
                    return Vec::new();
                }
                if !self
                    .ctx
                    .symbol_at(doc, cf.cmd_new_at)
                    .is_some_and(|s| is_command_method_sym(s, "new"))
                {
                    return Vec::new();
                }
                if !cf.method_ats.iter().all(|(mat, mname)| {
                    self.ctx
                        .symbol_at(doc, *mat)
                        .is_some_and(|s| is_command_method_sym(s, mname))
                }) {
                    return Vec::new();
                }
                let exes = self.eval_shape(doc, func, &cf.exe, None, struct_depth, depth + 1);
                let mut out = Vec::new();
                for v in exes {
                    if let Val::CurrentExe(origin_fn) = v {
                        push_unique_val(
                            &mut out,
                            Val::Factory {
                                origin_fn,
                                args: cf.args.clone(),
                            },
                        );
                    }
                }
                out
            }
            Shape::Named(at) => {
                if struct_depth >= STRUCT_DEPTH_MAX {
                    return Vec::new();
                }
                let Some(writes) = self.struct_fields.get(&(doc, *at)) else {
                    return Vec::new();
                };
                let mut fields: Vec<(&'a str, Vec<Val<'a>>)> = Vec::new();
                for &(fsym, fsh) in writes {
                    let vals = self.eval_shape(doc, func, fsh, None, struct_depth + 1, depth + 1);
                    if !vals.is_empty() {
                        if let Some((_, existing)) = fields.iter_mut().find(|(k, _)| *k == fsym) {
                            for v in vals {
                                push_unique_val(existing, v);
                            }
                        } else {
                            fields.push((fsym, vals));
                        }
                    }
                }
                if fields.is_empty() {
                    Vec::new()
                } else {
                    vec![Val::Struct {
                        doc,
                        at: *at,
                        fields,
                    }]
                }
            }
            Shape::Field(base, field_at) => {
                let Some(fsym) = self
                    .ctx
                    .symbol_at(doc, *field_at)
                    .filter(|s| self.ctx.ix.kind(s) == Kind::Field)
                else {
                    return Vec::new();
                };
                let bases = self.eval_shape(doc, func, base, None, struct_depth, depth + 1);
                let mut out = Vec::new();
                for b in bases {
                    if let Val::Struct { fields, .. } = b {
                        for (k, vals) in fields {
                            if k == fsym {
                                for v in vals {
                                    push_unique_val(&mut out, v);
                                }
                            }
                        }
                    }
                }
                out
            }
            Shape::Local(pos) => {
                let Some(sym) = self.local_sym_at(doc, *pos) else {
                    return Vec::new();
                };
                // Conservatively reject any `mut`-pattern local or parameter (guards against
                // in-place mutation such as `exe.set_file_name(...)` or rebinding).
                if self.mut_locals[doc].contains(sym) {
                    return Vec::new();
                }
                let writes = self.local_inits[doc].get(sym);
                if let Some(&def_pos) = self.local_defs[doc].get(sym)
                    && let Some(f) = func
                    && let Some(pidx) = self.fn_params[f].iter().position(|op| *op == Some(def_pos))
                {
                    if writes.is_some_and(|w| !w.is_empty()) {
                        return Vec::new();
                    }
                    return self.param_vals.get(&(f, pidx)).cloned().unwrap_or_default();
                }
                let Some([(init_sh, elem)]) = writes.map(Vec::as_slice) else {
                    return Vec::new();
                };
                self.eval_shape(doc, func, init_sh, *elem, struct_depth, depth + 1)
            }
            Shape::CallPath(at, first_arg) => {
                if let Some(&origin_fn) = self.current_exe_calls.get(&(doc, *at)) {
                    return vec![Val::CurrentExe(origin_fn)];
                }
                if let Some(raw) = self.ctx.symbol_at(doc, *at) {
                    if is_wrapper_call_sym(raw)
                        && let Some(arg) = first_arg
                    {
                        return self.eval_shape(doc, func, arg, None, struct_depth, depth + 1);
                    }
                    if let Some(callee) = self
                        .ctx
                        .resolve(raw, doc, *at)
                        .filter(|&i| self.identity_return_param.contains_key(&i))
                    {
                        let pidx = self.identity_return_param[&callee];
                        if let Some(arg_sh) =
                            self.call_arg_shape(doc, *at, false, callee, pidx, first_arg.as_deref())
                        {
                            return self.eval_shape(
                                doc,
                                func,
                                arg_sh,
                                None,
                                struct_depth,
                                depth + 1,
                            );
                        }
                    }
                }
                Vec::new()
            }
            Shape::MethodCall(recv, name, at) => {
                if let Some(raw) = self.ctx.symbol_at(doc, *at) {
                    if is_passthrough_method_sym(raw, name) {
                        return self.eval_shape(doc, func, recv, None, struct_depth, depth + 1);
                    }
                    if let Some(callee) = self
                        .ctx
                        .resolve(raw, doc, *at)
                        .filter(|&i| self.identity_return_param.contains_key(&i))
                    {
                        let pidx = self.identity_return_param[&callee];
                        if let Some(arg_sh) =
                            self.call_arg_shape(doc, *at, true, callee, pidx, Some(recv.as_ref()))
                        {
                            return self.eval_shape(
                                doc,
                                func,
                                arg_sh,
                                None,
                                struct_depth,
                                depth + 1,
                            );
                        }
                    }
                }
                Vec::new()
            }
            Shape::Tuple(_) | Shape::Other => Vec::new(),
        }
    }

    /// Evaluates the receiver of a verified `std::process::Command::{spawn, status, output}` call,
    /// accepting only a 0-arg factory invocation `start()` followed by zero or more SCIP-verified
    /// `Command::{stdin, stdout, stderr}` calls.
    fn eval_factory_exec(
        &self,
        doc: usize,
        spawn_fn: usize,
        recv: &Shape,
    ) -> Vec<(usize, Vec<String>)> {
        let mut cur = recv;
        loop {
            match cur {
                Shape::Ref(inner) | Shape::Deref(inner) => cur = inner,
                Shape::MethodCall(inner, name, at) => {
                    if !self
                        .ctx
                        .symbol_at(doc, *at)
                        .is_some_and(|s| is_command_stdio_sym(s, name))
                    {
                        return Vec::new();
                    }
                    cur = inner;
                }
                _ => break,
            }
        }
        let Shape::CallPath(at, None) = cur else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for v in self.eval_shape(doc, Some(spawn_fn), &Shape::Local(*at), None, 0, 0) {
            if let Val::Factory { origin_fn, args } = v
                && !args.is_empty()
                && !out.contains(&(origin_fn, args.clone()))
            {
                out.push((origin_fn, args));
            }
        }
        out
    }
}

/// Emits inferred `EdgeKind::Spawn` sites for proven product self-exec command-factory spawns.
pub(crate) fn edges(
    ctx: &Ctx<'_>,
    defs: &[Def],
    skip_doc: &[bool],
    out: &[Vec<Site>],
    cli_subcommands: &[CliSubcommand],
) -> Vec<(usize, Site)> {
    if cli_subcommands.is_empty() {
        return Vec::new();
    }

    // 1. Fast path: find `std::env::current_exe()` calls inside `Role::Graph` functions.
    let mut current_exe_calls: HashMap<(usize, Pos), usize> = HashMap::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            if is_current_exe_sym(&r.symbol)
                && let Some(origin_fn) = ctx
                    .enclosing(di, r.at)
                    .filter(|&i| defs[i].role == Role::Graph)
            {
                current_exe_calls.insert((di, r.at), origin_fn);
            }
        }
    }
    if current_exe_calls.is_empty() {
        return Vec::new();
    }

    // 2. Collect binary targets and their reachable graph functions.
    let mut bins: Vec<BinProg> = Vec::new();
    for pkg in &ctx.ws.packages {
        for t in &pkg.targets {
            if !t.kind.iter().any(|k| k == "bin") {
                continue;
            }
            let Some(main_fn) = (0..defs.len()).find(|&i| {
                defs[i].role == Role::Graph
                    && ctx.ix.documents[defs[i].doc].path == t.src_path
                    && defs[i].symbol.ends_with(" main().")
            }) else {
                continue;
            };
            let mut reach = HashSet::from([main_fn]);
            let mut stack = vec![main_fn];
            while let Some(u) = stack.pop() {
                for s in &out[u] {
                    if defs[s.to].role == Role::Graph && reach.insert(s.to) {
                        stack.push(s.to);
                    }
                }
            }
            bins.push(BinProg { reach });
        }
    }
    current_exe_calls.retain(|_, origin| bins.iter().any(|b| b.reach.contains(origin)));
    if current_exe_calls.is_empty() {
        return Vec::new();
    }

    // 3. Index existing `Syntax` locals, `mut` bindings, struct-literal fields, and `CmdFactory`s.
    let mut local_defs: Vec<HashMap<&str, Pos>> = Vec::with_capacity(ctx.ix.documents.len());
    let mut local_inits: Vec<LocalWrites<'_>> = Vec::with_capacity(ctx.ix.documents.len());
    let mut mut_locals: Vec<HashSet<&str>> = Vec::with_capacity(ctx.ix.documents.len());
    let mut struct_fields: HashMap<(usize, Pos), Vec<(&str, &Shape)>> = HashMap::new();
    let mut cmd_factories: HashMap<(usize, Pos), &CmdFactory> = HashMap::new();

    let mut fn_returns: Vec<Vec<&Shape>> = vec![Vec::new(); defs.len()];
    let mut fn_has_field_mutation = vec![false; defs.len()];
    let mut calls_by_at: HashMap<(usize, Pos), Option<&Call>> = HashMap::new();

    for (di, d) in ctx.ix.documents.iter().enumerate() {
        local_defs.push(
            d.local_occ
                .iter()
                .filter(|(_, _, is_def)| *is_def)
                .map(|(p, s, _)| (&**s, *p))
                .collect(),
        );
        let mut inits: LocalWrites<'_> = HashMap::new();
        let mut muts: HashSet<&str> = HashSet::new();
        if !skip_doc[di]
            && let Some(syn) = ctx.syntax[di].as_ref()
        {
            for pos in &syn.mut_bindings {
                let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                if let Some((_, sym, _)) = d.local_occ.get(i).filter(|(q, _, _)| q == pos) {
                    muts.insert(&**sym);
                }
            }
            for lb in &syn.locals {
                match &lb.pat {
                    BindPat::Single(pos) => {
                        let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                        if let Some((_, sym, _)) = d.local_occ.get(i).filter(|(q, _, _)| q == pos) {
                            inits
                                .entry(&**sym)
                                .or_default()
                                .push((lb.init.clone(), None));
                        }
                    }
                    BindPat::Tuple(elems) => {
                        for (idx, opt_pos) in elems.iter().enumerate() {
                            if let Some(pos) = opt_pos {
                                let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
                                if let Some((_, sym, _)) =
                                    d.local_occ.get(i).filter(|(q, _, _)| q == pos)
                                {
                                    inits
                                        .entry(&**sym)
                                        .or_default()
                                        .push((lb.init.clone(), Some(idx)));
                                }
                            }
                        }
                    }
                }
            }
            for fw in &syn.field_writes {
                if let Some(sat) = fw.struct_at
                    && let Some(fsym) = resolve_field_write(ctx, di, fw)
                {
                    struct_fields
                        .entry((di, sat))
                        .or_default()
                        .push((fsym, &fw.value));
                } else if fw.struct_at.is_none()
                    && let Some(f) = ctx
                        .enclosing(di, fw.field_at)
                        .filter(|&i| defs[i].role == Role::Graph)
                {
                    fn_has_field_mutation[f] = true;
                }
            }
            for (pos, sh) in &syn.returns {
                if let Some(f) = ctx
                    .enclosing(di, *pos)
                    .filter(|&i| defs[i].role == Role::Graph)
                {
                    fn_returns[f].push(sh);
                }
            }
            for c in &syn.calls {
                calls_by_at
                    .entry((di, c.at))
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(c));
            }
            for cf in &syn.cmd_factories {
                cmd_factories.insert((di, cf.at), cf);
            }
        }
        local_inits.push(inits);
        mut_locals.push(muts);
    }

    let mut fn_params = vec![Vec::new(); defs.len()];
    let mut fn_has_self = vec![false; defs.len()];
    for (i, def) in defs.iter().enumerate() {
        if let Some(syn) = ctx.syntax[def.doc].as_ref()
            && let Some(sig) = syn.fn_sigs.iter().find(|s| s.at == def.at)
        {
            fn_has_self[i] = sig.inputs.first().is_some_and(|inp| inp.is_self);
            fn_params[i] = sig.inputs.iter().map(|inp| inp.at).collect();
        }
    }

    // 4. Collect workspace graph call sites for bounded forward parameter propagation.
    let mut param_calls: Vec<(usize, Option<usize>, usize, usize, &Shape)> = Vec::new();
    for (di, syn) in ctx.syntax.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = syn.as_ref() else { continue };
        for c in &syn.calls {
            let Some(raw) = ctx.symbol_at(di, c.at) else {
                continue;
            };
            let Some(callee) = ctx
                .resolve(raw, di, c.at)
                .filter(|&i| defs[i].role == Role::Graph)
            else {
                continue;
            };
            let caller = ctx.enclosing(di, c.at);
            if caller.is_some_and(|f| defs[f].role != Role::Graph) {
                continue;
            }
            let has_self = fn_has_self[callee];
            let params_len = fn_params[callee].len();
            let mut shapes: Vec<&Shape> = c.shapes.iter().collect();
            if c.method {
                if has_self && let Some(recv) = &c.recv {
                    param_calls.push((di, caller, callee, 0, recv));
                }
            } else if has_self && !shapes.is_empty() {
                let s0 = shapes.remove(0);
                param_calls.push((di, caller, callee, 0, s0));
            }
            let start_idx = usize::from(has_self);
            for (offset, sh) in shapes.into_iter().enumerate() {
                let pidx = start_idx + offset;
                if pidx < params_len {
                    param_calls.push((di, caller, callee, pidx, sh));
                }
            }
        }
    }

    let mut state = State {
        ctx,
        current_exe_calls,
        local_defs,
        local_inits,
        mut_locals,
        fn_params,
        fn_has_self,
        calls_by_at,
        identity_return_param: HashMap::new(),
        struct_fields,
        cmd_factories,
        param_vals: HashMap::new(),
    };

    // Identify functions whose return expressions all unconditionally return the same formal
    // parameter unchanged, so call sites evaluate that call's own actual argument without
    // conflating values across distinct callers.
    loop {
        let mut changed = false;
        for (f, rets) in fn_returns.iter().enumerate() {
            if rets.is_empty()
                || fn_has_field_mutation[f]
                || state.identity_return_param.contains_key(&f)
            {
                continue;
            }
            let doc = defs[f].doc;
            let mut resolved: Option<usize> = None;
            let mut all_same = true;
            for sh in rets {
                match state.resolve_identity_param(doc, f, sh, 0) {
                    Some(pidx) => match resolved {
                        None => resolved = Some(pidx),
                        Some(prev) if prev == pidx => {}
                        Some(_) => {
                            all_same = false;
                            break;
                        }
                    },
                    None => {
                        all_same = false;
                        break;
                    }
                }
            }
            if all_same && let Some(pidx) = resolved {
                state.identity_return_param.insert(f, pidx);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    loop {
        let mut changed = false;
        for &(di, caller, callee, pidx, sh) in &param_calls {
            let vals = state.eval_shape(di, caller, sh, None, 0, 0);
            if !vals.is_empty() {
                let entry = state.param_vals.entry((callee, pidx)).or_default();
                for v in vals {
                    changed |= push_unique_val(entry, v);
                }
            }
        }
        if !changed {
            break;
        }
    }

    // 5. Emit inferred `spawn` edges only at verified factory `Command::{spawn, status, output}`.
    let mut emitted: Vec<(usize, Site)> = Vec::new();
    let mut seen = HashSet::new();
    for (di, syn) in ctx.syntax.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = syn.as_ref() else { continue };
        for c in &syn.calls {
            if !c.method || !c.args.is_empty() {
                continue;
            }
            if !ctx
                .symbol_at(di, c.at)
                .is_some_and(|raw| is_command_exec_sym(raw, &c.name))
            {
                continue;
            }
            if syn.let_closure_ranges.iter().any(|r| r.contains(c.at)) {
                continue;
            }
            let Some(spawn_fn) = ctx
                .enclosing(di, c.at)
                .filter(|&i| defs[i].role == Role::Graph)
            else {
                continue;
            };
            let Some(recv) = c.recv.as_ref() else {
                continue;
            };
            for (origin_fn, args) in state.eval_factory_exec(di, spawn_fn, recv) {
                for bin in &bins {
                    if !bin.reach.contains(&origin_fn) || !bin.reach.contains(&spawn_fn) {
                        continue;
                    }
                    let mut matched: Vec<&CliSubcommand> = Vec::new();
                    for sub in cli_subcommands {
                        if sub.subcommand.is_empty() {
                            continue;
                        }
                        if !sub.dispatch_fn.is_some_and(|d| bin.reach.contains(&d)) {
                            continue;
                        }
                        if args.len() >= sub.subcommand.len()
                            && args[..sub.subcommand.len()] == sub.subcommand[..]
                            && !matched.iter().any(|m| m.root == sub.root)
                        {
                            matched.push(sub);
                        }
                    }
                    if matched.len() == 1 {
                        let sub = matched[0];
                        if sub.root != spawn_fn {
                            let cond = ctx.cond_at(di, c.at, spawn_fn);
                            if seen.insert((spawn_fn, sub.root, cond.clone())) {
                                emitted.push((
                                    spawn_fn,
                                    Site {
                                        to: sub.root,
                                        kind: EdgeKind::Spawn,
                                        cond,
                                        via: Some(format!("CLI {} ⇢", sub.label)),
                                        inferred: true,
                                    },
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    emitted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::parse;

    #[test]
    fn scip_symbol_predicates_accept_only_evidenced_symbols() {
        assert!(is_current_exe_sym(
            "rust-analyzer cargo std 1.99.1 env/current_exe()."
        ));
        assert!(!is_current_exe_sym(
            "rust-analyzer cargo fake 0.1.0 env/current_exe()."
        ));

        assert!(is_command_method_sym(
            "rust-analyzer cargo std 1.99.1 process/impl#[Command]new().",
            "new"
        ));
        assert!(is_command_stdio_sym(
            "rust-analyzer cargo std 1.99.1 process/impl#[Command]stdin().",
            "stdin"
        ));
        assert!(!is_command_stdio_sym(
            "rust-analyzer cargo std 1.99.1 process/impl#[Command]arg().",
            "arg"
        ));
        assert!(is_command_exec_sym(
            "rust-analyzer cargo std 1.99.1 process/impl#[Command]spawn().",
            "spawn"
        ));
        assert!(!is_command_method_sym(
            "rust-analyzer cargo fake 0.1.0 process/impl#[Command]new().",
            "new"
        ));
        assert!(!is_command_exec_sym(
            "rust-analyzer cargo std 1.99.1 thread/impl#[Scope]spawn().",
            "spawn"
        ));

        assert!(is_wrapper_call_sym(
            "rust-analyzer cargo core 1.99.1 option/Option#Some#"
        ));
        assert!(!is_wrapper_call_sym(
            "rust-analyzer cargo fake 0.1.0 Option#Some#"
        ));
        assert!(!is_wrapper_call_sym(
            "rust-analyzer cargo core 1.99.1 result/Result#Ok#"
        ));

        assert!(is_passthrough_method_sym(
            "rust-analyzer cargo core 1.99.1 option/impl#[`Option<T>`]filter().",
            "filter"
        ));
        assert!(is_passthrough_method_sym(
            "rust-analyzer cargo anyhow 1.0.104 context/impl#[`Result<T, E>`][`Context<T, E>`]context().",
            "context"
        ));
        assert!(is_passthrough_method_sym(
            "rust-analyzer cargo anyhow 1.0.104 context/impl#[`Result<T, E>`][`Context<T, E>`]with_context().",
            "with_context"
        ));
        assert!(!is_passthrough_method_sym(
            "rust-analyzer cargo anyhow 1.0.104 error/impl#[Error]context().",
            "context"
        ));
        assert!(!is_passthrough_method_sym(
            "rust-analyzer cargo core 1.99.1 clone/Clone#clone().",
            "clone"
        ));
        assert!(!is_passthrough_method_sym(
            "rust-analyzer cargo core 1.99.1 convert/Into#into().",
            "into"
        ));
        assert!(!is_passthrough_method_sym(
            "rust-analyzer cargo fake 0.1.0 impl#[FakeOpt]filter().",
            "filter"
        ));
        assert!(!is_passthrough_method_sym(
            "rust-analyzer cargo fake 0.1.0 Context#context().",
            "context"
        ));
    }

    #[test]
    fn cmd_factory_and_mut_binding_parser() {
        let ok = parse(
            r#"fn f(exe: &std::path::Path) {
                let w = move || {
                    let mut c = std::process::Command::new(exe);
                    c.arg("worker");
                    c
                };
                let _ = w;
            }"#,
        )
        .unwrap();
        assert_eq!(ok.cmd_factories.len(), 1);
        assert_eq!(ok.cmd_factories[0].args, vec!["worker"]);
        assert_eq!(ok.mut_bindings.len(), 1); // only `let mut c` inside factory

        let unknown_leading = parse(
            r#"fn f(exe: &std::path::Path) {
                let w = move || {
                    let mut c = std::process::Command::new(exe);
                    let _setup = c.arg("other-sub");
                    c.arg("worker");
                    c
                };
                let _ = w;
            }"#,
        )
        .unwrap();
        assert!(unknown_leading.cmd_factories.is_empty());

        let dynamic_arg = parse(
            r#"fn f(exe: &std::path::Path, x: &str) {
                let w = move || {
                    let mut c = std::process::Command::new(exe);
                    c.arg(x);
                    c
                };
                let _ = w;
            }"#,
        )
        .unwrap();
        assert!(dynamic_arg.cmd_factories.is_empty());

        let spawns_inside = parse(
            r#"fn f(exe: &std::path::Path) {
                let w = move || {
                    let mut c = std::process::Command::new(exe);
                    c.arg("worker");
                    let _ = c.spawn();
                    c
                };
                let _ = w;
            }"#,
        )
        .unwrap();
        assert!(spawns_inside.cmd_factories.is_empty());
    }

    #[test]
    fn mut_ref_sig_predicate() {
        assert!(is_mut_ref_sig("p: &mut Plan<'_>"));
        assert!(is_mut_ref_sig("p: &'a mut Plan<'a>"));
        assert!(is_mut_ref_sig("&mut self"));
        assert!(!is_mut_ref_sig("p: &'a Plan<'a>"));
        assert!(!is_mut_ref_sig("mut_plan: &Plan<'_>"));
        assert!(!is_mut_ref_sig("p: &mut_type"));
    }
}
