//! General CLI argv early-return guard analysis for binary `main` functions.
//!
//! When a child-process test (`process_test.rs`) executes a workspace binary with statically known
//! literal arguments (e.g. `--version`, `--help`, `-h`, `--keys`), this module analyzes the
//! binary's `main` function (and at most one called workspace CLI parser function) to determine
//! which top-level statements and call sites in `main` are reachable for that argv.
//!
//! All unknown, dynamic, or unrecognized patterns evaluate to `Tri::Unknown` and conservatively
//! leave every branch and downstream call reachable.

use crate::Ctx;
use crate::index::{Pos, Range};
use proc_macro2::{LineColumn, Span};
use std::collections::{HashMap, HashSet};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tri {
    True,
    False,
    Unknown,
}

impl Tri {
    fn from_bool(b: bool) -> Self {
        if b { Self::True } else { Self::False }
    }

    fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }

    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }
}

/// A priority rule in a CLI parser that returns `Ok` with specific boolean fields set to `true`
/// whenever any token in `argv` matches one of `flags` (e.g. `if args.iter().any(|a| matches!(a, "-h" | "--help")) { return Ok(Cli { help: true, .. }); }`).
#[derive(Debug, Clone)]
struct PriorityRule {
    flags: Vec<String>,
    true_fields: Vec<String>,
}

/// Extracted mapping from CLI flags to boolean fields on a parsed CLI struct.
#[derive(Debug, Default, Clone)]
struct ParserModel {
    /// Early-return rules evaluated before the argument loop.
    priority_rules: Vec<PriorityRule>,
    /// Literal flag (e.g. `"--version"`) -> struct boolean field set to `true` without consuming
    /// another argument or returning `Err`.
    simple_bool_flags: HashMap<String, String>,
    /// All default-false boolean fields tracked by this parser.
    bool_fields: HashSet<String>,
    /// Whether the parser has validation/error returns after the argument loop.
    has_post_loop_validation: bool,
}

impl ParserModel {
    fn is_empty(&self) -> bool {
        self.priority_rules.is_empty() && self.simple_bool_flags.is_empty()
    }

    fn eval(&self, argv: &[String]) -> HashMap<String, Tri> {
        // 1. Check priority early-return rules first.
        for rule in &self.priority_rules {
            if argv.iter().any(|a| rule.flags.contains(a)) {
                let mut fields = HashMap::new();
                for f in &self.bool_fields {
                    fields.insert(f.clone(), Tri::from_bool(rule.true_fields.contains(f)));
                }
                return fields;
            }
        }
        // 2. If there is post-loop validation or any token is not a known simple bool flag,
        //    we cannot prove the parser returns Ok with exact bool flags -> conservative Unknown.
        if self.has_post_loop_validation || argv.is_empty() {
            return HashMap::new();
        }
        let mut set_fields = HashSet::new();
        for tok in argv {
            let Some(field) = self.simple_bool_flags.get(tok) else {
                return HashMap::new();
            };
            set_fields.insert(field.as_str());
        }
        let mut fields = HashMap::new();
        for f in &self.bool_fields {
            fields.insert(f.clone(), Tri::from_bool(set_fields.contains(f.as_str())));
        }
        fields
    }
}

#[derive(Debug, Clone)]
enum CondIr {
    CliField(String),
    Not(Box<CondIr>),
    And(Box<CondIr>, Box<CondIr>),
    Or(Box<CondIr>, Box<CondIr>),
    ArgvAnyIn { skip_first: bool, lits: Vec<String> },
    ArgvFirstIn { skip_first: bool, lits: Vec<String> },
    ArgvIsEmpty { skip_first: bool },
    Unknown,
}

impl CondIr {
    fn has_known(&self) -> bool {
        match self {
            CondIr::Unknown => false,
            CondIr::Not(c) => c.has_known(),
            CondIr::And(a, b) | CondIr::Or(a, b) => a.has_known() || b.has_known(),
            _ => true,
        }
    }

    fn eval(&self, argv: &[String], fields: &HashMap<String, Tri>) -> Tri {
        match self {
            CondIr::CliField(f) => fields.get(f).copied().unwrap_or(Tri::Unknown),
            CondIr::Not(c) => c.eval(argv, fields).not(),
            CondIr::And(a, b) => a.eval(argv, fields).and(b.eval(argv, fields)),
            CondIr::Or(a, b) => a.eval(argv, fields).or(b.eval(argv, fields)),
            CondIr::ArgvAnyIn { skip_first, lits } => {
                let hit = argv.iter().any(|a| lits.contains(a));
                if *skip_first {
                    Tri::from_bool(hit)
                } else if hit {
                    Tri::True
                } else {
                    Tri::Unknown
                }
            }
            CondIr::ArgvFirstIn { skip_first, lits } => {
                if *skip_first {
                    Tri::from_bool(argv.first().is_some_and(|a| lits.contains(a)))
                } else {
                    Tri::Unknown
                }
            }
            CondIr::ArgvIsEmpty { skip_first } => {
                if *skip_first {
                    Tri::from_bool(argv.is_empty())
                } else {
                    Tri::False
                }
            }
            CondIr::Unknown => Tri::Unknown,
        }
    }

    fn eval_fallthrough(&self) -> Tri {
        match self {
            CondIr::CliField(_)
            | CondIr::ArgvAnyIn { .. }
            | CondIr::ArgvFirstIn { .. }
            | CondIr::ArgvIsEmpty { .. } => Tri::False,
            CondIr::Not(c) => c.eval_fallthrough().not(),
            CondIr::And(a, b) => a.eval_fallthrough().and(b.eval_fallthrough()),
            CondIr::Or(a, b) => a.eval_fallthrough().or(b.eval_fallthrough()),
            CondIr::Unknown => Tri::Unknown,
        }
    }
}

#[derive(Debug, Clone)]
struct IfIr {
    cond: CondIr,
    cond_range: Range,
    then_stmts: Vec<StmtIr>,
    then_diverges: bool,
    else_stmts: Option<(Vec<StmtIr>, bool)>,
}

#[derive(Debug, Clone)]
enum StmtIr {
    Plain { range: Range, diverges: bool },
    If(IfIr),
}

/// Analyzed CLI argv-guard model for one binary `main` function.
#[derive(Debug, Clone)]
pub(crate) struct MainCliModel {
    parser: ParserModel,
    stmts: Vec<StmtIr>,
}

impl MainCliModel {
    /// Analyzes `main_def` (and at most one workspace CLI parser function called from `main_def`).
    /// Returns `None` when `main_def` has no recognizable argv guard.
    pub(crate) fn analyze(ctx: &Ctx<'_>, main_def: usize) -> Option<Self> {
        let doc = ctx.doc_of(main_def);
        let text = ctx.text(doc)?;
        let fn_at = ctx.fn_at(main_def);
        let file = syn::parse_file(text).ok()?;
        let lines: Vec<&str> = text.lines().collect();

        let mut bodies = FnBodies::default();
        bodies.visit_file(&file);
        let block = bodies
            .0
            .into_iter()
            .find(|(sig, _)| pos_of(&lines, sig.ident.span().start()) == fn_at)
            .map(|(_, b)| b)?;

        let mut direct_argv_vars: HashMap<String, bool> = HashMap::new();
        let mut cli_var: Option<String> = None;
        let mut parser_def: Option<usize> = None;
        let mut clap_struct_name: Option<String> = None;

        for stmt in &block.stmts {
            let syn::Stmt::Local(local) = stmt else {
                continue;
            };
            let Some(init) = &local.init else { continue };
            let Some(var) = pat_ident(&local.pat) else {
                continue;
            };
            if let Some(skip_first) = env_args_source(&init.expr, &direct_argv_vars) {
                direct_argv_vars.insert(var, skip_first);
                continue;
            }
            if cli_var.is_none()
                && let Some(call_pos) =
                    find_parser_call_with_args(&init.expr, &lines, &direct_argv_vars)
                && let Some(sym) = ctx.symbol_at(doc, call_pos)
                && let Some(callee) = ctx.resolve(sym, doc, call_pos)
            {
                cli_var = Some(var);
                parser_def = Some(callee);
                continue;
            }
            if cli_var.is_none()
                && let Some(ty_name) = find_clap_parse_call(&init.expr)
            {
                cli_var = Some(var);
                clap_struct_name = Some(ty_name);
            }
        }

        let mut stmts = Vec::with_capacity(block.stmts.len());
        let mut has_any_guard = false;
        for stmt in &block.stmts {
            let ir = lower_stmt(stmt, &lines, cli_var.as_deref(), &direct_argv_vars);
            if stmt_has_known_guard(&ir) {
                has_any_guard = true;
            }
            stmts.push(ir);
        }

        proc_macro2::extra::invalidate_current_thread_spans();

        if !has_any_guard {
            return None;
        }

        let parser = if let Some(pdef) = parser_def {
            analyze_parser_fn(ctx, pdef).unwrap_or_default()
        } else if let Some(ty_name) = clap_struct_name {
            analyze_clap_struct(ctx, doc, &ty_name).unwrap_or_default()
        } else {
            ParserModel::default()
        };

        // If the only guards in `main` reference `cli_var.<field>` and the parser yielded no
        // flag mappings, nothing can ever be narrowed -> return None.
        let has_direct_guard = stmts.iter().any(stmt_has_direct_argv_guard);
        if parser.is_empty() && !has_direct_guard {
            return None;
        }

        Some(Self { parser, stmts })
    }

    /// Evaluates reachable source ranges inside `main` for a concrete `argv` (excluding `argv[0]`).
    /// Returns `None` when no branch/statement could be pruned (conservative fallback).
    pub(crate) fn reachable_ranges_for(&self, argv: &[String]) -> Option<Vec<Range>> {
        let fields = self.parser.eval(argv);
        let mut ranges = Vec::new();
        let mut pruned = false;
        eval_stmts(
            &self.stmts,
            &|c| c.eval(argv, &fields),
            &mut ranges,
            &mut pruned,
        );
        pruned.then_some(ranges)
    }

    /// Evaluates reachable source ranges for the fallthrough path where no early-exit guard fires.
    pub(crate) fn fallthrough_ranges(&self) -> Option<Vec<Range>> {
        let mut ranges = Vec::new();
        let mut pruned = false;
        eval_stmts(
            &self.stmts,
            &CondIr::eval_fallthrough,
            &mut ranges,
            &mut pruned,
        );
        pruned.then_some(ranges)
    }
}

fn eval_stmts(
    stmts: &[StmtIr],
    eval: &impl Fn(&CondIr) -> Tri,
    out: &mut Vec<Range>,
    pruned: &mut bool,
) -> bool {
    for (idx, stmt) in stmts.iter().enumerate() {
        match stmt {
            StmtIr::Plain { range, diverges } => {
                out.push(*range);
                if *diverges {
                    if idx + 1 < stmts.len() {
                        *pruned = true;
                    }
                    return true;
                }
            }
            StmtIr::If(if_ir) => {
                out.push(if_ir.cond_range);
                match eval(&if_ir.cond) {
                    Tri::True => {
                        if if_ir.else_stmts.is_some() {
                            *pruned = true;
                        }
                        let div =
                            eval_stmts(&if_ir.then_stmts, eval, out, pruned) || if_ir.then_diverges;
                        if div {
                            if idx + 1 < stmts.len() {
                                *pruned = true;
                            }
                            return true;
                        }
                    }
                    Tri::False => {
                        *pruned = true;
                        if let Some((else_stmts, else_div)) = &if_ir.else_stmts {
                            let div = eval_stmts(else_stmts, eval, out, pruned) || *else_div;
                            if div {
                                if idx + 1 < stmts.len() {
                                    *pruned = true;
                                }
                                return true;
                            }
                        }
                    }
                    Tri::Unknown => {
                        let then_div =
                            eval_stmts(&if_ir.then_stmts, eval, out, pruned) || if_ir.then_diverges;
                        let else_div = if let Some((else_stmts, ed)) = &if_ir.else_stmts {
                            eval_stmts(else_stmts, eval, out, pruned) || *ed
                        } else {
                            false
                        };
                        if then_div && else_div {
                            if idx + 1 < stmts.len() {
                                *pruned = true;
                            }
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn stmt_has_known_guard(stmt: &StmtIr) -> bool {
    match stmt {
        StmtIr::Plain { .. } => false,
        StmtIr::If(i) => {
            i.cond.has_known()
                || i.then_stmts.iter().any(stmt_has_known_guard)
                || i.else_stmts
                    .as_ref()
                    .is_some_and(|(es, _)| es.iter().any(stmt_has_known_guard))
        }
    }
}

fn cond_has_direct_argv(cond: &CondIr) -> bool {
    match cond {
        CondIr::ArgvAnyIn { .. } | CondIr::ArgvFirstIn { .. } | CondIr::ArgvIsEmpty { .. } => true,
        CondIr::Not(c) => cond_has_direct_argv(c),
        CondIr::And(a, b) | CondIr::Or(a, b) => cond_has_direct_argv(a) || cond_has_direct_argv(b),
        CondIr::CliField(_) | CondIr::Unknown => false,
    }
}

fn stmt_has_direct_argv_guard(stmt: &StmtIr) -> bool {
    match stmt {
        StmtIr::Plain { .. } => false,
        StmtIr::If(i) => {
            cond_has_direct_argv(&i.cond)
                || i.then_stmts.iter().any(stmt_has_direct_argv_guard)
                || i.else_stmts
                    .as_ref()
                    .is_some_and(|(es, _)| es.iter().any(stmt_has_direct_argv_guard))
        }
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

fn range_of(lines: &[&str], span: Span) -> Range {
    Range {
        start: pos_of(lines, span.start()),
        end: pos_of(lines, span.end()),
    }
}

#[derive(Default)]
struct FnBodies<'ast>(Vec<(&'ast syn::Signature, &'ast syn::Block)>);

impl<'ast> Visit<'ast> for FnBodies<'ast> {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.0.push((&item.sig, &item.block));
        visit::visit_block(self, &item.block);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.0.push((&item.sig, &item.block));
        visit::visit_block(self, &item.block);
    }
}

fn pat_ident(pat: &syn::Pat) -> Option<String> {
    match pat {
        syn::Pat::Ident(i) => Some(i.ident.to_string()),
        syn::Pat::Type(t) => pat_ident(&t.pat),
        syn::Pat::Reference(r) => pat_ident(&r.pat),
        syn::Pat::Paren(p) => pat_ident(&p.pat),
        _ => None,
    }
}

fn strip_parens(mut e: &syn::Expr) -> &syn::Expr {
    loop {
        match e {
            syn::Expr::Paren(p) => e = &p.expr,
            syn::Expr::Group(g) => e = &g.expr,
            _ => return e,
        }
    }
}

/// Checks whether `e` produces the process argv iterator/collection (`std::env::args()`,
/// `std::env::args().skip(1)`, `std::env::args().skip(1).collect()`, or a local derived from it).
/// Returns `Some(skip_first)`.
fn env_args_source(e: &syn::Expr, direct_vars: &HashMap<String, bool>) -> Option<bool> {
    match strip_parens(e) {
        syn::Expr::Path(p) if p.qself.is_none() => {
            let ident = p.path.get_ident()?.to_string();
            direct_vars.get(&ident).copied()
        }
        syn::Expr::Reference(r) => env_args_source(&r.expr, direct_vars),
        syn::Expr::Call(c) => {
            let syn::Expr::Path(p) = strip_parens(&c.func) else {
                return None;
            };
            let segs: Vec<String> = p
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect();
            let last = segs.last()?.as_str();
            if (last == "args" || last == "args_os")
                && c.args.is_empty()
                && (segs.len() == 1 || segs[segs.len() - 2] == "env")
            {
                return Some(false);
            }
            None
        }
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            let base = env_args_source(&m.receiver, direct_vars)?;
            match name.as_str() {
                "skip" => {
                    let arg = m.args.first()?;
                    if let syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Int(i),
                        ..
                    }) = strip_parens(arg)
                        && i.base10_parse::<usize>().ok() == Some(1)
                    {
                        return Some(true);
                    }
                    None
                }
                "collect" | "iter" | "into_iter" | "as_slice" | "clone" => Some(base),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Finds a call to a parser function receiving `env::args()` inside a `let cli = ...;` initializer
/// (directly, through `?`, `.unwrap*()`, or `match parse(...) { Ok(p) => p, Err(_) => return ... }`).
fn find_parser_call_with_args(
    e: &syn::Expr,
    lines: &[&str],
    direct_vars: &HashMap<String, bool>,
) -> Option<Pos> {
    match strip_parens(e) {
        syn::Expr::Try(t) => find_parser_call_with_args(&t.expr, lines, direct_vars),
        syn::Expr::Await(a) => find_parser_call_with_args(&a.base, lines, direct_vars),
        syn::Expr::Match(m) => {
            let call = find_parser_call_with_args(&m.expr, lines, direct_vars)?;
            // Confirm `Err` arm diverges (or Ok returns the parsed value).
            let ok_returns = m.arms.iter().any(|arm| {
                matches!(&arm.pat, syn::Pat::TupleStruct(ts) if ts.path.segments.last().is_some_and(|s| s.ident == "Ok"))
            });
            ok_returns.then_some(call)
        }
        syn::Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "unwrap" | "expect" | "unwrap_or_else" | "ok"
            ) =>
        {
            find_parser_call_with_args(&m.receiver, lines, direct_vars)
        }
        syn::Expr::Call(c) => {
            let has_args = c
                .args
                .iter()
                .any(|a| env_args_source(a, direct_vars).is_some());
            if !has_args {
                return None;
            }
            if let syn::Expr::Path(p) = strip_parens(&c.func)
                && let Some(last) = p.path.segments.last()
            {
                return Some(pos_of(lines, last.ident.span().start()));
            }
            None
        }
        _ => None,
    }
}

/// Detects `Cli::parse()` / `Cli::try_parse()` calls for clap-derive structs.
fn find_clap_parse_call(e: &syn::Expr) -> Option<String> {
    match strip_parens(e) {
        syn::Expr::Try(t) => find_clap_parse_call(&t.expr),
        syn::Expr::Match(m) => find_clap_parse_call(&m.expr),
        syn::Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "unwrap" | "expect" | "unwrap_or_else"
            ) =>
        {
            find_clap_parse_call(&m.receiver)
        }
        syn::Expr::Call(c) if c.args.is_empty() => {
            let syn::Expr::Path(p) = strip_parens(&c.func) else {
                return None;
            };
            let segs: Vec<String> = p
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect();
            if segs.len() >= 2 && matches!(segs.last()?.as_str(), "parse" | "try_parse") {
                return Some(segs[segs.len() - 2].clone());
            }
            None
        }
        _ => None,
    }
}

fn expr_always_diverges(e: &syn::Expr) -> bool {
    match strip_parens(e) {
        syn::Expr::Return(_) => true,
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = strip_parens(&c.func) {
                let segs: Vec<String> = p
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect();
                matches!(
                    segs.as_slice(),
                    [.., a, b] if a == "process" && b == "exit"
                )
            } else {
                false
            }
        }
        syn::Expr::Macro(m) => m.mac.path.segments.last().is_some_and(|s| {
            matches!(
                s.ident.to_string().as_str(),
                "panic" | "unreachable" | "unimplemented" | "todo"
            )
        }),
        syn::Expr::Block(b) => block_always_diverges(&b.block),
        syn::Expr::If(i) => {
            block_always_diverges(&i.then_branch)
                && i.else_branch
                    .as_ref()
                    .is_some_and(|(_, eb)| expr_always_diverges(eb))
        }
        syn::Expr::Match(m) => {
            !m.arms.is_empty() && m.arms.iter().all(|a| expr_always_diverges(&a.body))
        }
        _ => false,
    }
}

fn block_always_diverges(b: &syn::Block) -> bool {
    b.stmts.iter().any(|s| match s {
        syn::Stmt::Expr(e, _) => expr_always_diverges(e),
        syn::Stmt::Macro(m) => m.mac.path.segments.last().is_some_and(|id| {
            matches!(
                id.ident.to_string().as_str(),
                "panic" | "unreachable" | "unimplemented" | "todo"
            )
        }),
        _ => false,
    })
}

fn lower_stmt(
    stmt: &syn::Stmt,
    lines: &[&str],
    cli_var: Option<&str>,
    direct_vars: &HashMap<String, bool>,
) -> StmtIr {
    if let syn::Stmt::Expr(syn::Expr::If(if_expr), _) = stmt {
        return StmtIr::If(lower_if(if_expr, lines, cli_var, direct_vars));
    }
    let diverges = match stmt {
        syn::Stmt::Expr(e, _) => expr_always_diverges(e),
        syn::Stmt::Macro(m) => m.mac.path.segments.last().is_some_and(|id| {
            matches!(
                id.ident.to_string().as_str(),
                "panic" | "unreachable" | "unimplemented" | "todo"
            )
        }),
        _ => false,
    };
    StmtIr::Plain {
        range: range_of(lines, stmt.span()),
        diverges,
    }
}

fn lower_if(
    if_expr: &syn::ExprIf,
    lines: &[&str],
    cli_var: Option<&str>,
    direct_vars: &HashMap<String, bool>,
) -> IfIr {
    let cond = lower_cond(&if_expr.cond, cli_var, direct_vars);
    let cond_range = range_of(lines, if_expr.cond.span());
    let then_stmts: Vec<StmtIr> = if_expr
        .then_branch
        .stmts
        .iter()
        .map(|s| lower_stmt(s, lines, cli_var, direct_vars))
        .collect();
    let then_diverges = block_always_diverges(&if_expr.then_branch);
    let else_stmts = if_expr.else_branch.as_ref().map(|(_, eb)| match &**eb {
        syn::Expr::Block(b) => (
            b.block
                .stmts
                .iter()
                .map(|s| lower_stmt(s, lines, cli_var, direct_vars))
                .collect(),
            block_always_diverges(&b.block),
        ),
        syn::Expr::If(nested) => (
            vec![StmtIr::If(lower_if(nested, lines, cli_var, direct_vars))],
            expr_always_diverges(eb),
        ),
        other => (
            vec![StmtIr::Plain {
                range: range_of(lines, other.span()),
                diverges: expr_always_diverges(other),
            }],
            expr_always_diverges(other),
        ),
    });
    IfIr {
        cond,
        cond_range,
        then_stmts,
        then_diverges,
        else_stmts,
    }
}

fn lower_cond(e: &syn::Expr, cli_var: Option<&str>, direct_vars: &HashMap<String, bool>) -> CondIr {
    match strip_parens(e) {
        syn::Expr::Field(f) => {
            if let Some(cv) = cli_var
                && let syn::Expr::Path(p) = strip_parens(&f.base)
                && p.qself.is_none()
                && p.path.is_ident(cv)
                && let syn::Member::Named(id) = &f.member
            {
                return CondIr::CliField(id.to_string());
            }
            CondIr::Unknown
        }
        syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Not(_)) => {
            let inner = lower_cond(&u.expr, cli_var, direct_vars);
            if inner.has_known() {
                CondIr::Not(Box::new(inner))
            } else {
                CondIr::Unknown
            }
        }
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
            let l = lower_cond(&b.left, cli_var, direct_vars);
            let r = lower_cond(&b.right, cli_var, direct_vars);
            if l.has_known() || r.has_known() {
                CondIr::And(Box::new(l), Box::new(r))
            } else {
                CondIr::Unknown
            }
        }
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::Or(_)) => {
            let l = lower_cond(&b.left, cli_var, direct_vars);
            let r = lower_cond(&b.right, cli_var, direct_vars);
            if l.has_known() || r.has_known() {
                CondIr::Or(Box::new(l), Box::new(r))
            } else {
                CondIr::Unknown
            }
        }
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            if name == "any"
                && m.args.len() == 1
                && let Some(skip_first) = env_args_source(&m.receiver, direct_vars)
                && let syn::Expr::Closure(cl) = strip_parens(&m.args[0])
                && let Some(param) = cl.inputs.first().and_then(pat_ident)
                && let Some(lits) = extract_str_eq_lits(&cl.body, &param)
            {
                return CondIr::ArgvAnyIn { skip_first, lits };
            }
            if name == "contains"
                && m.args.len() == 1
                && let Some(skip_first) = env_args_source(&m.receiver, direct_vars)
                && let Some(lit) = str_lit_expr(&m.args[0])
            {
                return CondIr::ArgvAnyIn {
                    skip_first,
                    lits: vec![lit],
                };
            }
            if name == "is_empty"
                && m.args.is_empty()
                && let Some(skip_first) = env_args_source(&m.receiver, direct_vars)
            {
                return CondIr::ArgvIsEmpty { skip_first };
            }
            CondIr::Unknown
        }
        syn::Expr::Macro(m)
            if m.mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "matches") =>
        {
            if let Some((scrut, pat)) = parse_matches_macro(&m.mac)
                && let Some(skip_first) = argv_first_source(&scrut, direct_vars)
                && let Some(lits) = extract_some_str_pat_lits(&pat)
            {
                return CondIr::ArgvFirstIn { skip_first, lits };
            }
            CondIr::Unknown
        }
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::Eq(_)) => {
            // `args.first()... == Some("--version")` or `args.len() == 0`
            if let Some(skip_first) = argv_first_source(&b.left, direct_vars)
                && let Some(lit) = some_str_lit_expr(&b.right)
            {
                return CondIr::ArgvFirstIn {
                    skip_first,
                    lits: vec![lit],
                };
            }
            if let syn::Expr::MethodCall(m) = strip_parens(&b.left)
                && m.method == "len"
                && m.args.is_empty()
                && let Some(skip_first) = env_args_source(&m.receiver, direct_vars)
                && let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(i),
                    ..
                }) = strip_parens(&b.right)
                && i.base10_parse::<usize>().ok() == Some(0)
            {
                return CondIr::ArgvIsEmpty { skip_first };
            }
            CondIr::Unknown
        }
        _ => CondIr::Unknown,
    }
}

fn argv_first_source(e: &syn::Expr, direct_vars: &HashMap<String, bool>) -> Option<bool> {
    match strip_parens(e) {
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            match name.as_str() {
                "first" if m.args.is_empty() => env_args_source(&m.receiver, direct_vars),
                "get" if m.args.len() == 1 => {
                    let syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Int(i),
                        ..
                    }) = strip_parens(&m.args[0])
                    else {
                        return None;
                    };
                    let idx = i.base10_parse::<usize>().ok()?;
                    let skip = env_args_source(&m.receiver, direct_vars)?;
                    if (skip && idx == 0) || (!skip && idx == 1) {
                        Some(true)
                    } else {
                        None
                    }
                }
                "map" | "as_deref" | "as_ref" => argv_first_source(&m.receiver, direct_vars),
                _ => None,
            }
        }
        _ => None,
    }
}

fn str_lit_expr(e: &syn::Expr) -> Option<String> {
    match strip_parens(e) {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Reference(r) => str_lit_expr(&r.expr),
        syn::Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "to_string" | "to_owned" | "as_str" | "into"
            ) =>
        {
            str_lit_expr(&m.receiver)
        }
        _ => None,
    }
}

fn some_str_lit_expr(e: &syn::Expr) -> Option<String> {
    if let syn::Expr::Call(c) = strip_parens(e)
        && c.args.len() == 1
        && let syn::Expr::Path(p) = strip_parens(&c.func)
        && p.path.segments.last().is_some_and(|s| s.ident == "Some")
    {
        return str_lit_expr(&c.args[0]);
    }
    None
}

fn is_var_as_str(e: &syn::Expr, var: &str) -> bool {
    match strip_parens(e) {
        syn::Expr::Path(p) => p.qself.is_none() && p.path.is_ident(var),
        syn::Expr::Reference(r) => is_var_as_str(&r.expr, var),
        syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => is_var_as_str(&u.expr, var),
        syn::Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "as_str" | "as_ref" | "trim" | "to_str"
            ) =>
        {
            is_var_as_str(&m.receiver, var)
        }
        _ => false,
    }
}

struct MatchesArgs {
    expr: syn::Expr,
    pat: syn::Pat,
}

impl syn::parse::Parse for MatchesArgs {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let expr: syn::Expr = input.parse()?;
        let _comma: syn::Token![,] = input.parse()?;
        let pat = syn::Pat::parse_multi_with_leading_vert(input)?;
        if input.peek(syn::Token![if]) {
            return Err(input.error("guarded matches! not supported"));
        }
        let _ = input.parse::<Option<syn::Token![,]>>();
        Ok(Self { expr, pat })
    }
}

fn parse_matches_macro(m: &syn::Macro) -> Option<(syn::Expr, syn::Pat)> {
    let parsed: MatchesArgs = m.parse_body().ok()?;
    Some((parsed.expr, parsed.pat))
}

fn extract_str_pat_lits(pat: &syn::Pat) -> Option<Vec<String>> {
    match pat {
        syn::Pat::Lit(l) => match &l.lit {
            syn::Lit::Str(s) => Some(vec![s.value()]),
            _ => None,
        },
        syn::Pat::Reference(r) => extract_str_pat_lits(&r.pat),
        syn::Pat::Paren(p) => extract_str_pat_lits(&p.pat),
        syn::Pat::Or(o) => {
            let mut out = Vec::new();
            for case in &o.cases {
                out.extend(extract_str_pat_lits(case)?);
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

fn extract_some_str_pat_lits(pat: &syn::Pat) -> Option<Vec<String>> {
    match pat {
        syn::Pat::TupleStruct(ts)
            if ts.elems.len() == 1
                && ts.path.segments.last().is_some_and(|s| s.ident == "Some") =>
        {
            extract_str_pat_lits(&ts.elems[0])
        }
        syn::Pat::Or(o) => {
            let mut out = Vec::new();
            for case in &o.cases {
                out.extend(extract_some_str_pat_lits(case)?);
            }
            (!out.is_empty()).then_some(out)
        }
        syn::Pat::Paren(p) => extract_some_str_pat_lits(&p.pat),
        _ => None,
    }
}

/// Extracts string literals matched against `var` by `var == "--x"`, `var == "-a" || var == "-b"`,
/// or `matches!(var.as_ref(), "-h" | "--help")`.
fn extract_str_eq_lits(e: &syn::Expr, var: &str) -> Option<Vec<String>> {
    match strip_parens(e) {
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::Eq(_)) => {
            if is_var_as_str(&b.left, var)
                && let Some(lit) = str_lit_expr(&b.right)
            {
                return Some(vec![lit]);
            }
            if is_var_as_str(&b.right, var)
                && let Some(lit) = str_lit_expr(&b.left)
            {
                return Some(vec![lit]);
            }
            None
        }
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::Or(_)) => {
            let mut l = extract_str_eq_lits(&b.left, var)?;
            let r = extract_str_eq_lits(&b.right, var)?;
            for s in r {
                if !l.contains(&s) {
                    l.push(s);
                }
            }
            Some(l)
        }
        syn::Expr::Macro(m)
            if m.mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "matches") =>
        {
            let (scrut, pat) = parse_matches_macro(&m.mac)?;
            if is_var_as_str(&scrut, var) {
                return extract_str_pat_lits(&pat);
            }
            None
        }
        _ => None,
    }
}

/// Analyzes a workspace CLI parser function `parser_def` to extract boolean flag -> field mappings.
fn analyze_parser_fn(ctx: &Ctx<'_>, parser_def: usize) -> Option<ParserModel> {
    let doc = ctx.doc_of(parser_def);
    let text = ctx.text(doc)?;
    let fn_at = ctx.fn_at(parser_def);
    let file = syn::parse_file(text).ok()?;
    let lines: Vec<&str> = text.lines().collect();

    let mut bodies = FnBodies::default();
    bodies.visit_file(&file);
    let (sig, block) = bodies
        .0
        .into_iter()
        .find(|(s, _)| pos_of(&lines, s.ident.span().start()) == fn_at)?;

    let mut args_vars: HashSet<String> = HashSet::new();
    if let Some(syn::FnArg::Typed(pt)) = sig.inputs.first()
        && let Some(id) = pat_ident(&pt.pat)
    {
        args_vars.insert(id);
    }

    let mut model = ParserModel::default();
    let mut out_var: Option<String> = None;
    let mut iter_vars: HashSet<String> = HashSet::new();
    let mut loop_idx: Option<usize> = None;

    for (idx, stmt) in block.stmts.iter().enumerate() {
        match stmt {
            syn::Stmt::Local(l) => {
                let Some(var) = pat_ident(&l.pat) else {
                    continue;
                };
                let Some(init) = &l.init else { continue };
                if expr_uses_any_var(&init.expr, &args_vars) {
                    if expr_is_iter_source(&init.expr) {
                        iter_vars.insert(var);
                    } else {
                        args_vars.insert(var);
                    }
                } else if is_default_struct_init(&init.expr) && out_var.is_none() {
                    out_var = Some(var);
                }
            }
            syn::Stmt::Expr(syn::Expr::If(if_expr), _) if loop_idx.is_none() => {
                // Priority rule before loop: `if args.iter().any(|a| ...) { return Ok(Struct { f: true, ..Default::default() }); }`
                if let Some(flags) = extract_any_flag_cond(&if_expr.cond, &args_vars)
                    && let Some(true_fields) =
                        extract_ok_default_struct_true_fields(&if_expr.then_branch)
                {
                    for f in &true_fields {
                        model.bool_fields.insert(f.clone());
                    }
                    model
                        .priority_rules
                        .push(PriorityRule { flags, true_fields });
                }
            }
            syn::Stmt::Expr(syn::Expr::While(w), _) => {
                if let Some(arg_var) = while_let_some_ident(&w.cond, &iter_vars, &args_vars) {
                    loop_idx = Some(idx);
                    if let Some(ov) = out_var.as_deref() {
                        collect_loop_bool_flags(&w.body, Some(&arg_var), None, ov, &mut model);
                    }
                } else if let Some((idx_var, args_var)) =
                    while_index_lt_args_len(&w.cond, &args_vars)
                {
                    loop_idx = Some(idx);
                    if let Some(ov) = out_var.as_deref() {
                        collect_loop_bool_flags(
                            &w.body,
                            None,
                            Some((&idx_var, &args_var)),
                            ov,
                            &mut model,
                        );
                    }
                }
            }
            syn::Stmt::Expr(syn::Expr::ForLoop(f), _)
                if expr_uses_any_var(&f.expr, &args_vars)
                    || expr_uses_any_var(&f.expr, &iter_vars) =>
            {
                loop_idx = Some(idx);
                if let (Some(arg_var), Some(ov)) = (pat_ident(&f.pat), out_var.as_deref()) {
                    collect_loop_bool_flags(&f.body, Some(&arg_var), None, ov, &mut model);
                }
            }
            _ => {}
        }
    }

    // Check statements after the loop for any validation / early returns / `?`.
    if let Some(li) = loop_idx {
        for stmt in &block.stmts[li + 1..] {
            if stmt_may_fail_or_branch(stmt) {
                model.has_post_loop_validation = true;
                break;
            }
        }
    }

    // Conservative safety check: remove any bool field that is ever assigned `false` or a non-true expr.
    if let Some(ov) = out_var.as_deref() {
        let mut unsafe_fields = HashSet::new();
        let mut checker = UnsafeFieldAssign {
            out_var: ov,
            unsafe_fields: &mut unsafe_fields,
        };
        checker.visit_block(block);
        for uf in &unsafe_fields {
            model.bool_fields.remove(uf);
            model.simple_bool_flags.retain(|_, v| v != uf);
        }
    }

    proc_macro2::extra::invalidate_current_thread_spans();

    (!model.is_empty()).then_some(model)
}

fn expr_uses_any_var(e: &syn::Expr, vars: &HashSet<String>) -> bool {
    match strip_parens(e) {
        syn::Expr::Path(p) => {
            p.qself.is_none()
                && p.path
                    .get_ident()
                    .is_some_and(|i| vars.contains(&i.to_string()))
        }
        syn::Expr::Reference(r) => expr_uses_any_var(&r.expr, vars),
        syn::Expr::MethodCall(m) => expr_uses_any_var(&m.receiver, vars),
        _ => false,
    }
}

fn expr_is_iter_source(e: &syn::Expr) -> bool {
    matches!(
        strip_parens(e),
        syn::Expr::MethodCall(m) if matches!(m.method.to_string().as_str(), "into_iter" | "iter" | "peekable")
    )
}

fn is_default_struct_init(e: &syn::Expr) -> bool {
    match strip_parens(e) {
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = strip_parens(&c.func) {
                p.path.segments.last().is_some_and(|s| s.ident == "default")
            } else {
                false
            }
        }
        syn::Expr::Struct(s) => s.fields.iter().all(|f| {
            matches!(
                strip_parens(&f.expr),
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(b),
                    ..
                }) if !b.value
            ) || !matches!(
                strip_parens(&f.expr),
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(_),
                    ..
                })
            )
        }),
        _ => false,
    }
}

fn extract_any_flag_cond(e: &syn::Expr, args_vars: &HashSet<String>) -> Option<Vec<String>> {
    let syn::Expr::MethodCall(m) = strip_parens(e) else {
        return None;
    };
    if m.method == "any" && m.args.len() == 1 && expr_uses_any_var(&m.receiver, args_vars) {
        let syn::Expr::Closure(cl) = strip_parens(&m.args[0]) else {
            return None;
        };
        let param = cl.inputs.first().and_then(pat_ident)?;
        return extract_str_eq_lits(&cl.body, &param);
    }
    None
}

fn extract_ok_default_struct_true_fields(b: &syn::Block) -> Option<Vec<String>> {
    if b.stmts.len() != 1 {
        return None;
    }
    let syn::Stmt::Expr(syn::Expr::Return(ret), _) = &b.stmts[0] else {
        return None;
    };
    let expr = ret.expr.as_deref()?;
    let inner = match strip_parens(expr) {
        syn::Expr::Call(c)
            if c.args.len() == 1
                && matches!(
                    strip_parens(&c.func),
                    syn::Expr::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Ok")
                ) =>
        {
            &c.args[0]
        }
        other => other,
    };
    let syn::Expr::Struct(s) = strip_parens(inner) else {
        return None;
    };
    if s.rest
        .as_deref()
        .is_some_and(|r| !is_default_struct_init(r))
    {
        return None;
    }
    let mut true_fields = Vec::new();
    for f in &s.fields {
        let syn::Member::Named(name) = &f.member else {
            return None;
        };
        if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Bool(b),
            ..
        }) = strip_parens(&f.expr)
        {
            if b.value {
                true_fields.push(name.to_string());
            }
        } else {
            return None;
        }
    }
    (!true_fields.is_empty()).then_some(true_fields)
}

fn while_let_some_ident(
    cond: &syn::Expr,
    iter_vars: &HashSet<String>,
    args_vars: &HashSet<String>,
) -> Option<String> {
    let syn::Expr::Let(l) = strip_parens(cond) else {
        return None;
    };
    let syn::Pat::TupleStruct(ts) = &*l.pat else {
        return None;
    };
    if ts.elems.len() != 1 || !ts.path.segments.last().is_some_and(|s| s.ident == "Some") {
        return None;
    }
    let syn::Expr::MethodCall(m) = strip_parens(&l.expr) else {
        return None;
    };
    if m.method == "next"
        && (expr_uses_any_var(&m.receiver, iter_vars) || expr_uses_any_var(&m.receiver, args_vars))
    {
        return pat_ident(&ts.elems[0]);
    }
    None
}

fn while_index_lt_args_len(
    cond: &syn::Expr,
    args_vars: &HashSet<String>,
) -> Option<(String, String)> {
    let syn::Expr::Binary(b) = strip_parens(cond) else {
        return None;
    };
    if !matches!(b.op, syn::BinOp::Lt(_)) {
        return None;
    }
    let idx_var = match strip_parens(&b.left) {
        syn::Expr::Path(p) if p.qself.is_none() => p.path.get_ident()?.to_string(),
        _ => return None,
    };
    let syn::Expr::MethodCall(m) = strip_parens(&b.right) else {
        return None;
    };
    if m.method != "len" || !m.args.is_empty() {
        return None;
    }
    let syn::Expr::Path(ap) = strip_parens(&m.receiver) else {
        return None;
    };
    let args_var = ap.path.get_ident()?.to_string();
    args_vars.contains(&args_var).then_some((idx_var, args_var))
}

fn is_indexed_arg_expr(e: &syn::Expr, idx_var: &str, args_var: &str) -> bool {
    match strip_parens(e) {
        syn::Expr::Reference(r) => is_indexed_arg_expr(&r.expr, idx_var, args_var),
        syn::Expr::MethodCall(m)
            if matches!(m.method.to_string().as_str(), "as_str" | "as_ref")
                && m.args.is_empty() =>
        {
            is_indexed_arg_expr(&m.receiver, idx_var, args_var)
        }
        syn::Expr::Index(ix) => {
            let base_ok = matches!(
                strip_parens(&ix.expr),
                syn::Expr::Path(p) if p.qself.is_none() && p.path.is_ident(args_var)
            );
            let idx_ok = matches!(
                strip_parens(&ix.index),
                syn::Expr::Path(p) if p.qself.is_none() && p.path.is_ident(idx_var)
            );
            base_ok && idx_ok
        }
        _ => false,
    }
}

fn collect_loop_bool_flags(
    body: &syn::Block,
    arg_var: Option<&str>,
    indexed_arg: Option<(&str, &str)>,
    out_var: &str,
    model: &mut ParserModel,
) {
    let mut alias_vars = HashSet::new();
    if let Some(v) = arg_var {
        alias_vars.insert(v.to_string());
    }
    let matches_arg = |expr: &syn::Expr, aliases: &HashSet<String>| -> bool {
        aliases.iter().any(|v| is_var_as_str(expr, v))
            || indexed_arg.is_some_and(|(iv, av)| is_indexed_arg_expr(expr, iv, av))
    };
    for stmt in &body.stmts {
        match stmt {
            syn::Stmt::Local(l) => {
                if let Some(init) = &l.init
                    && let Some(name) = pat_ident(&l.pat)
                    && matches_arg(&init.expr, &alias_vars)
                {
                    alias_vars.insert(name);
                }
            }
            syn::Stmt::Expr(syn::Expr::If(if_expr), _) => {
                collect_if_chain_bool_flags(if_expr, &alias_vars, out_var, model);
            }
            syn::Stmt::Expr(syn::Expr::Match(m), _) if matches_arg(&m.expr, &alias_vars) => {
                for arm in &m.arms {
                    if arm.guard.is_some() {
                        continue;
                    }
                    if let Some(lits) = extract_str_pat_lits(&arm.pat)
                        && let Some(field) = single_bool_true_assign_expr(&arm.body, out_var)
                    {
                        model.bool_fields.insert(field.clone());
                        for lit in lits {
                            model.simple_bool_flags.insert(lit, field.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_if_chain_bool_flags(
    if_expr: &syn::ExprIf,
    alias_vars: &HashSet<String>,
    out_var: &str,
    model: &mut ParserModel,
) {
    for v in alias_vars {
        if let Some(lits) = extract_str_eq_lits(&if_expr.cond, v)
            && let Some(field) = single_bool_true_assign_block(&if_expr.then_branch, out_var)
        {
            model.bool_fields.insert(field.clone());
            for lit in lits {
                model.simple_bool_flags.insert(lit, field.clone());
            }
            break;
        }
    }
    if let Some((_, eb)) = &if_expr.else_branch
        && let syn::Expr::If(next_if) = &**eb
    {
        collect_if_chain_bool_flags(next_if, alias_vars, out_var, model);
    }
}

fn single_bool_true_assign_block(b: &syn::Block, out_var: &str) -> Option<String> {
    if b.stmts.len() != 1 {
        return None;
    }
    let syn::Stmt::Expr(e, _) = &b.stmts[0] else {
        return None;
    };
    single_bool_true_assign_expr(e, out_var)
}

fn single_bool_true_assign_expr(e: &syn::Expr, out_var: &str) -> Option<String> {
    match strip_parens(e) {
        syn::Expr::Block(b) => single_bool_true_assign_block(&b.block, out_var),
        syn::Expr::Assign(a) => {
            let syn::Expr::Field(f) = strip_parens(&a.left) else {
                return None;
            };
            let syn::Expr::Path(p) = strip_parens(&f.base) else {
                return None;
            };
            if p.qself.is_some() || !p.path.is_ident(out_var) {
                return None;
            }
            let syn::Member::Named(field) = &f.member else {
                return None;
            };
            if matches!(
                strip_parens(&a.right),
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(b),
                    ..
                }) if b.value
            ) {
                Some(field.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn stmt_may_fail_or_branch(stmt: &syn::Stmt) -> bool {
    struct Checker(bool);
    impl<'ast> Visit<'ast> for Checker {
        fn visit_expr_try(&mut self, _: &'ast syn::ExprTry) {
            self.0 = true;
        }
        fn visit_expr_if(&mut self, _: &'ast syn::ExprIf) {
            self.0 = true;
        }
        fn visit_expr_match(&mut self, _: &'ast syn::ExprMatch) {
            self.0 = true;
        }
        fn visit_expr_return(&mut self, _: &'ast syn::ExprReturn) {
            self.0 = true;
        }
    }
    let mut c = Checker(false);
    c.visit_stmt(stmt);
    c.0
}

struct UnsafeFieldAssign<'a> {
    out_var: &'a str,
    unsafe_fields: &'a mut HashSet<String>,
}

impl<'ast> Visit<'ast> for UnsafeFieldAssign<'_> {
    fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
        if let syn::Expr::Field(f) = strip_parens(&a.left)
            && let syn::Expr::Path(p) = strip_parens(&f.base)
            && p.qself.is_none()
            && p.path.is_ident(self.out_var)
            && let syn::Member::Named(field) = &f.member
        {
            let is_true = matches!(
                strip_parens(&a.right),
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(b),
                    ..
                }) if b.value
            );
            if !is_true {
                self.unsafe_fields.insert(field.to_string());
            }
        }
        visit::visit_expr_assign(self, a);
    }
}

/// Analyzes a workspace `#[derive(Parser)]` struct for simple long/short boolean flags.
fn analyze_clap_struct(ctx: &Ctx<'_>, start_doc: usize, ty_name: &str) -> Option<ParserModel> {
    let mut candidate_docs = vec![start_doc];
    if let Some(pkg) = ctx.ws.package_of(&ctx.ix.documents[start_doc].path) {
        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if di != start_doc
                && ctx
                    .ws
                    .package_of(&d.path)
                    .is_some_and(|p| p.name == pkg.name)
            {
                candidate_docs.push(di);
            }
        }
    }
    for di in candidate_docs {
        let Some(text) = ctx.text(di) else { continue };
        if !text.contains(ty_name) || !text.contains("Parser") {
            continue;
        }
        let Ok(file) = syn::parse_file(text) else {
            continue;
        };
        let mut found = None;
        for item in &file.items {
            if let syn::Item::Struct(s) = item
                && s.ident == ty_name
                && has_parser_derive(&s.attrs)
            {
                found = extract_clap_parser_model(s);
                break;
            }
        }
        proc_macro2::extra::invalidate_current_thread_spans();
        if found.is_some() {
            return found;
        }
    }
    None
}

fn has_parser_derive(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        if !a.path().is_ident("derive") {
            return false;
        }
        let mut hit = false;
        let _ = a.parse_nested_meta(|meta| {
            if meta
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "Parser")
            {
                hit = true;
            }
            Ok(())
        });
        hit
    })
}

fn extract_clap_parser_model(s: &syn::ItemStruct) -> Option<ParserModel> {
    let syn::Fields::Named(named) = &s.fields else {
        return None;
    };
    let mut model = ParserModel::default();
    for f in &named.named {
        let fname = f.ident.as_ref()?.to_string();
        let is_bool = matches!(&f.ty, syn::Type::Path(tp) if tp.path.is_ident("bool"));
        let is_optional_or_vec = matches!(
            &f.ty,
            syn::Type::Path(tp) if tp.path.segments.last().is_some_and(|seg| matches!(seg.ident.to_string().as_str(), "Option" | "Vec"))
        );
        let mut has_default = false;
        let mut long_name: Option<String> = None;
        let mut short_name: Option<String> = None;
        for attr in &f.attrs {
            if !attr.path().is_ident("arg") {
                continue;
            }
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("long") {
                    if meta.input.peek(syn::Token![=]) {
                        if let Ok(syn::Lit::Str(lit)) = meta.value()?.parse::<syn::Lit>() {
                            long_name = Some(format!("--{}", lit.value()));
                        }
                    } else {
                        long_name = Some(format!("--{}", fname.replace('_', "-")));
                    }
                } else if meta.path.is_ident("short") {
                    if meta.input.peek(syn::Token![=]) {
                        if let Ok(syn::Lit::Char(ch)) = meta.value()?.parse::<syn::Lit>() {
                            short_name = Some(format!("-{}", ch.value()));
                        }
                    } else if let Some(ch) = fname.chars().next() {
                        short_name = Some(format!("-{ch}"));
                    }
                } else if meta.path.is_ident("default_value")
                    || meta.path.is_ident("default_value_t")
                {
                    has_default = true;
                    if meta.input.peek(syn::Token![=]) {
                        let _ = meta.value()?.parse::<syn::Expr>();
                    }
                } else if meta.input.peek(syn::Token![=]) {
                    let _ = meta.value()?.parse::<syn::Expr>();
                } else if meta.input.peek(syn::token::Paren) {
                    let content;
                    let _ = syn::parenthesized!(content in meta.input);
                    let _: proc_macro2::TokenStream = content.parse()?;
                }
                Ok(())
            });
        }
        if is_bool {
            if long_name.is_some() || short_name.is_some() {
                model.bool_fields.insert(fname.clone());
                if let Some(l) = long_name {
                    model.simple_bool_flags.insert(l, fname.clone());
                }
                if let Some(sh) = short_name {
                    model.simple_bool_flags.insert(sh, fname.clone());
                }
            }
        } else if !is_optional_or_vec && !has_default {
            // A required non-bool field means passing only a bool flag fails clap parsing.
            model.has_post_loop_validation = true;
        }
    }
    (!model.is_empty()).then_some(model)
}
