//! Execution evidence for Rust callable references (function items, function pointers) and
//! closures (Plan §1 / RCA 1, 8).
//!
//! `reference_sites` previously treated every SCIP reference inside a function body as an
//! executed call (except `to == from`, which dropped all self-recursion). Here we distinguish
//! reading a function value or constructing a dormant closure from actually executing it:
//!
//! - Direct calls (`f(...)`, `x.m(...)`, including direct calls inside macro invocations) have
//!   execution evidence whenever every enclosing closure in the same function is active.
//! - Function values and closures have execution evidence when, within the enclosing function,
//!   they flow (through local bindings, casts, references, struct fields, tuples, branches, or
//!   passthrough wrappers like `black_box`, `Box::new`, `Some`, `AssertUnwindSafe`) into:
//!   1. a direct or indirect invocation (`f()`, `black_box(f)()`, `(|| ...)()`, `(*f)()`,
//!      `f.call(...)`),
//!   2. a spawn boundary (`std::thread::spawn`, `tokio::spawn`, or `adapters::Found::spawn`),
//!   3. an executing standard-library / external callback API (`Iterator::any`, `Option::map`,
//!      `panic::catch_unwind`, `panic::set_hook`, or an external function whose SCIP signature
//!      takes a callable parameter at that argument position), or
//!   4. a workspace function / trait method that executes that parameter (including across
//!      multi-hop forwarding wrappers).
//! - Self-recursion (`to == from`) uses the exact same execution evidence rule: direct
//!   self-calls, indirect self-pointer calls, and callback self-recursion (`iter().any(check)`)
//!   are retained, while merely storing a self-address (`let _ = black_box(f as fn());`) is
//!   rejected.

use crate::adapters;
use crate::index::{Pos, Range};
use crate::par;
use crate::symbol::Symbol;
use crate::syntax::{
    BindPat, CallArgs, CallableBind, CallableExpr, CallableFieldAssign, ClosureInfo, IndirectCall,
    MacroClosure, Syntax,
};
use crate::{Ctx, PhaseTiming, trait_key};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

#[derive(Default)]
struct FnFacts<'a> {
    closures: Vec<&'a ClosureInfo>,
    macro_closures: Vec<&'a MacroClosure>,
    binds: Vec<&'a CallableBind>,
    receiver_binds: Vec<&'a CallableBind>,
    indirect_calls: Vec<&'a IndirectCall>,
    // Local call heads inside macros and local futures polled by `.await`.
    local_calls: Vec<Pos>,
    field_writes: Vec<(&'a str, Pos, &'a CallableExpr)>,
    field_assigns: Vec<&'a CallableFieldAssign>,
    returns: Vec<&'a (Pos, CallableExpr)>,
    macro_callbacks: Vec<&'a (Pos, Pos)>,
}

#[derive(Default)]
struct DocumentFacts<'a> {
    by_fn: HashMap<usize, FnFacts<'a>>,
    discarded_lazy: HashSet<Pos>,
}

fn document_facts<'a>(
    ctx: &Ctx<'a>,
    doc: usize,
    syn: &'a Syntax,
    receiver_binds: &'a [CallableBind],
) -> DocumentFacts<'a> {
    let mut facts = HashMap::<_, FnFacts<'_>>::new();
    let c = &syn.callable;
    macro_rules! bucket {
        ($list:ident, $field:ident, $($pos:tt)+) => {
            for item in &c.$list {
                if let Some(owner) = ctx.enclosing(doc, item.$($pos)+) {
                    facts.entry(owner).or_default().$field.push(item);
                }
            }
        };
    }
    bucket!(closures, closures, at);
    bucket!(macro_closures, macro_closures, range.start);
    bucket!(indirect_calls, indirect_calls, at);
    for &at in c.macro_call_heads.iter().chain(&syn.local_awaits) {
        if let Some(owner) = ctx.enclosing(doc, at) {
            facts.entry(owner).or_default().local_calls.push(at);
        }
    }
    bucket!(field_assigns, field_assigns, base_at);
    for (at, value) in c
        .field_writes
        .iter()
        .map(|f| (f.field_at, &f.value))
        .chain(c.field_assigns.iter().map(|f| (f.field_at, &f.value)))
    {
        if let Some(owner) = ctx.enclosing(doc, at)
            && let Some(sym) = ctx.symbol_at(doc, at)
        {
            facts
                .entry(owner)
                .or_default()
                .field_writes
                .push((sym, at, value));
        }
    }
    bucket!(returns, returns, 0);
    bucket!(macro_callback_refs, macro_callbacks, 0);
    for (binds, receiver) in [(c.binds.as_slice(), false), (receiver_binds, true)] {
        for b in binds {
            let mut add = |i| {
                let f = facts.entry(i).or_default();
                let list = if receiver {
                    &mut f.receiver_binds
                } else {
                    &mut f.binds
                };
                if !list.last().is_some_and(|&last| std::ptr::eq(last, b)) {
                    list.push(b);
                }
            };
            match &b.pat {
                BindPat::Single(p) => ctx.enclosing(doc, *p).into_iter().for_each(add),
                BindPat::Tuple(ps) => ps
                    .iter()
                    .flatten()
                    .filter_map(|&p| ctx.enclosing(doc, p))
                    .for_each(&mut add),
                BindPat::Destructure(_) => {}
            }
        }
    }
    DocumentFacts {
        by_fn: facts,
        discarded_lazy: discarded_lazy_calls(ctx, doc, syn),
    }
}

const SPAWN_CRATES: [&str; 7] = [
    "tokio",
    "std",
    "async-std",
    "smol",
    "rayon",
    "rayon-core",
    "actix-rt",
];
const SPAWN_NAMES: [&str; 4] = ["spawn", "spawn_blocking", "spawn_local", "spawn_fifo"];

// The least certain enclosing closure determines whether a body can run.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ClosureExecution {
    Discarded,
    Dormant,
    Inferred,
    Confirmed,
}

/// Execution evidence for Rust function references across the workspace.
pub(crate) struct ExecEvidence {
    /// Per document: reference positions with execution evidence.
    active_refs: Vec<HashSet<Pos>>,
    /// Closures of each function without confirmed execution.
    closures: HashMap<usize, Vec<(Range, ClosureExecution)>>,
    /// Per document: reference positions reached via a spawn sink outside `found.spawn[doc]`
    /// (e.g. `let f = worker; thread::spawn(f);` or `let c = || worker(); thread::spawn(c);`).
    spawn_refs: Vec<HashSet<Pos>>,
    /// Per document: reference positions live only via an inferred external callback, with
    /// `"callback <package>::<method>"` provenance.
    inferred_refs: Vec<HashMap<Pos, String>>,
    /// Per document: whether AST syntax was available (`false` falls back to legacy non-self).
    has_syntax: Vec<bool>,
    /// `(caller, hof, target)`: `caller` passes the named function `target` into a parameter
    /// that the workspace function `hof` executes.
    hof_fn_args: Vec<(usize, usize, usize)>,
}

impl ExecEvidence {
    pub(crate) fn analyze<'a>(
        ctx: &Ctx<'a>,
        members: &HashSet<&str>,
        skip_doc: &[bool],
        impls: &crate::TraitImpls<'a>,
        found: &adapters::Found,
        timings: &mut Vec<PhaseTiming>,
    ) -> Self {
        let start = Instant::now();
        let doc_count = ctx.ix.documents.len();
        let has_syntax: Vec<bool> = (0..doc_count)
            .map(|di| !skip_doc[di] && ctx.syntax[di].is_some())
            .collect();
        let active_syntax = |doc: usize| ctx.syntax[doc].as_ref().filter(|_| has_syntax[doc]);
        let weight = |doc: usize| ctx.ix.documents[doc].refs.len();
        let receiver_binds = par::map(doc_count, weight, |doc| {
            active_syntax(doc).map_or_else(Vec::new, |syn| combinator_receiver_binds(ctx, doc, syn))
        });
        let facts = par::map(doc_count, weight, |doc| {
            active_syntax(doc).map_or_else(DocumentFacts::default, |syn| {
                document_facts(ctx, doc, syn, &receiver_binds[doc])
            })
        });
        let mut facts_visited = 0;
        let ws_summary =
            analyze_workspace_params(ctx, skip_doc, impls, found, &facts, &mut facts_visited);
        #[cfg(test)]
        assert_eq!(
            ws_summary,
            analyze_workspace_params_full_scan(ctx, skip_doc, impls, found, &facts, &mut 0)
        );
        timings.push(PhaseTiming::new(
            "callable.summary",
            start,
            &[("callableFactsVisited", facts_visited)],
        ));

        let start = Instant::now();
        let per_doc = par::map(
            doc_count,
            |di| ctx.ix.documents[di].refs.len(),
            |di| {
                if !has_syntax[di] {
                    return DocumentEvidence::default();
                }
                analyze_document(ctx, members, di, impls, found, &ws_summary, &facts[di])
            },
        );

        let mut active_refs = Vec::with_capacity(doc_count);
        let mut spawn_refs = Vec::with_capacity(doc_count);
        let mut inferred_refs = Vec::with_capacity(doc_count);
        let mut closures = HashMap::new();
        let mut hof_fn_args = Vec::new();
        let mut facts_visited = 0;
        for evidence in per_doc {
            facts_visited += evidence.facts_visited;
            hof_fn_args.extend(evidence.hof_fn_args);
            active_refs.push(evidence.active_refs);
            spawn_refs.push(evidence.spawn_refs);
            inferred_refs.push(evidence.inferred_refs);
            for (from, range, execution) in evidence.closures {
                closures
                    .entry(from)
                    .or_insert_with(Vec::new)
                    .push((range, execution));
            }
        }

        timings.push(PhaseTiming::new(
            "callable.documents",
            start,
            &[("callableFactsVisited", facts_visited)],
        ));
        Self {
            active_refs,
            closures,
            spawn_refs,
            inferred_refs,
            has_syntax,
            hof_fn_args,
        }
    }

    /// `(caller, hof, target)` for named functions passed into executed `hof` parameters.
    pub(crate) fn hof_fn_args(&self) -> &[(usize, usize, usize)] {
        &self.hof_fn_args
    }

    /// Whether the reference at `(doc, at)` has execution evidence.
    pub(crate) fn is_executed(&self, doc: usize, at: Pos) -> bool {
        if !self.has_syntax[doc] {
            return true;
        }
        self.active_refs[doc].contains(&at)
    }

    pub(crate) fn closure_execution(&self, from: usize, at: Pos) -> ClosureExecution {
        self.closures
            .get(&from)
            .into_iter()
            .flatten()
            .filter_map(|(range, execution)| range.contains(at).then_some(*execution))
            .min()
            .unwrap_or(ClosureExecution::Confirmed)
    }

    /// Whether syntax analysis was available for `doc`.
    pub(crate) fn has_syntax(&self, doc: usize) -> bool {
        self.has_syntax[doc]
    }

    /// Whether the reference at `(doc, at)` is reached through a spawn boundary.
    pub(crate) fn is_spawned(&self, doc: usize, at: Pos) -> bool {
        self.spawn_refs[doc].contains(&at)
    }

    /// Provenance label when `(doc, at)` is live only through an inferred external callback.
    pub(crate) fn inferred_via(&self, doc: usize, at: Pos) -> Option<&str> {
        self.inferred_refs[doc].get(&at).map(String::as_str)
    }
}

/// Workspace-level summary of which function / trait-method parameters, struct fields, and
/// returned callables are executed or forwarded.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct WorkspaceParamSummary<'a> {
    /// Workspace `Def` index -> parameter indices (in `FnSig::inputs`) that are executed.
    exec_params: HashMap<usize, HashSet<usize>>,
    /// Local call arguments executed by a workspace caller's actual runner.
    local_exec_args: HashSet<(usize, Pos, usize)>,
    /// Workspace `Def` index -> parameter index returned unchanged without executing it.
    passthrough_params: HashMap<usize, usize>,
    /// Workspace `Def` index -> whether `FnSig::inputs[0]` is `self`.
    has_self: Vec<bool>,
    /// Workspace trait `(trait_symbol, method_name)` -> parameter indices (in `FnSig::inputs`)
    /// that at least one implementation executes (or whose trait signature declares callable).
    trait_exec_params: HashMap<(&'a str, &'a str), HashSet<usize>>,
    /// SCIP field symbols that are read and executed somewhere in the workspace
    /// (e.g. `SessionDeps::make_meter`).
    executed_fields: HashSet<&'a str>,
    /// Workspace `Def` indices whose returned callable value is executed (or returned as a
    /// boxed callback factory like `Box<dyn Fn(...)>` / `*Sink` to a caller).
    return_executed_fns: HashSet<usize>,
}

/// A callable value tracked inside one function body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CallableVal {
    /// A non-call-head function reference written at `Pos` in the current document.
    FnRef(Pos),
    /// Closure index in the current function's closure list.
    Closure(usize),
}

/// A callable or parameter value tracked while summarizing a workspace function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ParamVal {
    Param(usize),
    Closure(usize),
    Function(usize),
}

/// A parameter key inside a workspace function: SCIP local symbol when present, or identifier
/// name fallback for synthetic indexes without `local_occ`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum LocalKey<'a> {
    Sym(&'a str),
    Name(&'a str),
}

fn local_sym_at<'a>(ctx: &'a Ctx<'a>, doc: usize, at: Pos) -> Option<&'a str> {
    let occ = &ctx.ix.documents[doc].local_occ;
    let i = occ.partition_point(|(q, _, _)| *q < at);
    occ.get(i)
        .filter(|(q, _, _)| *q == at)
        .map(|(_, s, _)| &**s)
}

fn ident_at<'a>(ctx: &'a Ctx<'a>, doc: usize, at: Pos) -> Option<&'a str> {
    let line = ctx.line(doc, at.line)?;
    let rest = line.get(at.col as usize..)?;
    let len = rest
        .bytes()
        .take_while(|&b| b.is_ascii_alphanumeric() || b == b'_')
        .count();
    (len > 0).then(|| &rest[..len])
}

fn local_key_at<'a>(ctx: &'a Ctx<'a>, doc: usize, at: Pos) -> Option<LocalKey<'a>> {
    if let Some(sym) = local_sym_at(ctx, doc, at) {
        return Some(LocalKey::Sym(sym));
    }
    if let Some(bind) = local_closure_bind(ctx, doc, at)
        && let Some(sym) = local_sym_at(ctx, doc, bind)
    {
        return Some(LocalKey::Sym(sym));
    }
    if ctx.ix.documents[doc].local_occ.is_empty()
        && ctx.symbol_at(doc, at).is_none()
        && let Some(name) = ident_at(ctx, doc, at)
    {
        return Some(LocalKey::Name(name));
    }
    None
}

fn call_at(syn: &Syntax, at: Pos) -> Option<&crate::syntax::Call> {
    let i = syn.calls.partition_point(|c| c.at < at);
    syn.calls.get(i).filter(|c| c.at == at)
}

/// Checks whether `r.at` is a direct call head in `syn.calls` (including synthetic indexes that
/// place a method-call reference at `c.range.start` instead of `c.at`).
fn is_direct_call_head(syn: &Syntax, at: Pos, raw_sym: &str) -> bool {
    if call_at(syn, at).is_some() {
        return true;
    }
    if syn.callable.macro_call_heads.binary_search(&at).is_ok()
        || syn.callable.operator_calls.binary_search(&at).is_ok()
    {
        return true;
    }
    // Synthetic tests may record a method call ref at `recv.method()`'s start (`c.range.start`).
    if let Some(method) = Symbol::parse(raw_sym).and_then(|s| s.method().map(str::to_string)) {
        return syn
            .calls
            .iter()
            .any(|c| c.method && c.range.start == at && c.name == method);
    }
    false
}

/// The binding of the local closure a bare call argument names, which rust-analyzer can index as
/// a same-named function in a cfg-inactive statement.
fn local_closure_bind(ctx: &Ctx<'_>, doc: usize, at: Pos) -> Option<Pos> {
    ctx.syntax[doc].as_ref()?.local_closure_bind(at)
}

fn is_fn_ref(ctx: &Ctx<'_>, doc: usize, at: Pos) -> bool {
    let Some(raw) = ctx.symbol_at(doc, at) else {
        return false;
    };
    if local_closure_bind(ctx, doc, at).is_some() {
        return false;
    }
    ctx.resolve(raw, doc, at).is_some() || ctx.ix.is_trait_method(raw)
}

fn call_arg_to_param(method: bool, callee_has_self: bool, arg_idx: usize) -> usize {
    if method && callee_has_self {
        arg_idx + 1
    } else {
        arg_idx
    }
}

fn is_direct_spawn_symbol(raw: &str, sym: &Symbol, arg_idx: Option<usize>) -> bool {
    if !SPAWN_CRATES.contains(&sym.package.as_str()) {
        return false;
    }
    let Some(name) = sym.method() else {
        return false;
    };
    if sym.package == "std" && raw.contains("thread/") && name == "spawn_scoped" {
        return arg_idx.is_none_or(|i| i == 1);
    }
    if SPAWN_NAMES.contains(&name) && !raw.contains("process/") {
        return true;
    }
    matches!(sym.package.as_str(), "rayon" | "rayon-core")
        && name == "join"
        && arg_idx.is_none_or(|i| i <= 1)
}

fn is_direct_spawn_call(ctx: &Ctx<'_>, doc: usize, at: Pos) -> bool {
    let Some(raw) = ctx.symbol_at(doc, at) else {
        return false;
    };
    let Some(sym) = Symbol::parse(raw) else {
        return false;
    };
    is_direct_spawn_symbol(raw, &sym, None)
}

/// External / std symbols that NEVER execute a callable passed as an argument (value sinks,
/// opaque hints, identity/wrapper constructors, container insertions).
fn is_non_executing_symbol(raw: &str, sym: &Symbol) -> bool {
    let pkg = sym.package.as_str();
    let method = sym.method().unwrap_or("");
    if matches!(pkg, "core" | "std" | "alloc") {
        if matches!(
            method,
            "black_box"
                | "identity"
                | "drop"
                | "forget"
                | "size_of_val"
                | "align_of_val"
                | "type_name_of_val"
                | "addr_of"
                | "addr_of_mut"
                | "fn_addr_eq"
                | "transmute"
                | "transmute_copy"
                | "replace"
                | "swap"
                | "take"
                | "write"
                | "eq"
        ) {
            return true;
        }
        if matches!(method, "new" | "new_unchecked" | "pin" | "leak")
            && [
                "Box",
                "Arc",
                "Rc",
                "Pin",
                "ManuallyDrop",
                "MaybeUninit",
                "NonNull",
                "UnsafeCell",
                "Cell",
                "RefCell",
                "Mutex",
                "RwLock",
            ]
            .iter()
            .any(|t| raw.contains(t))
        {
            return true;
        }
        if raw.contains("AssertUnwindSafe")
            || raw.ends_with("Option#Some#")
            || raw.ends_with("Result#Ok#")
            || raw.ends_with("Result#Err#")
        {
            return true;
        }
    }
    false
}

/// Whether `call_at` is a transparent passthrough / wrapper call whose `returned_arg` flows into
/// its return value (e.g. `black_box(x)`, `Box::new(x)`, `Some(x)`, `AssertUnwindSafe(x)`, or a
/// workspace passthrough function `fn id<F>(f: F) -> F { f }`).
fn passthrough_call_arg(
    ctx: &Ctx<'_>,
    doc: usize,
    syn: &Syntax,
    at: Pos,
    passthrough_params: &impl Fn(usize) -> Option<usize>,
) -> Option<usize> {
    if let Some(raw) = ctx.symbol_at(doc, at) {
        if let Some(callee) = ctx.resolve(raw, doc, at) {
            return passthrough_params(callee);
        }
        if let Some(sym) = Symbol::parse(raw) {
            let pkg = sym.package.as_str();
            let method = sym.method().unwrap_or("");
            if matches!(pkg, "core" | "std" | "alloc") {
                if method == "clone"
                    && call_at(syn, at)
                        .and_then(|c| c.qual.as_ref())
                        .is_some_and(|q| matches!(q.name.as_str(), "Arc" | "Rc"))
                {
                    return Some(0);
                }
                if matches!(method, "black_box" | "identity") {
                    return Some(0);
                }
                if matches!(method, "new" | "new_unchecked" | "pin" | "leak")
                    && [
                        "Box",
                        "Arc",
                        "Rc",
                        "Pin",
                        "ManuallyDrop",
                        "Cell",
                        "RefCell",
                        "Mutex",
                        "RwLock",
                    ]
                    .iter()
                    .any(|t| raw.contains(t))
                {
                    return Some(0);
                }
                if raw.contains("AssertUnwindSafe")
                    || raw.ends_with("Option#Some#")
                    || raw.ends_with("Result#Ok#")
                {
                    return Some(0);
                }
            }
        }
        return None;
    }
    // Fallback when SCIP has no symbol for a std wrapper in a synthetic test.
    let call = call_at(syn, at)?;
    let qual = call.qual.as_ref().map(|q| q.name.as_str());
    match (qual, call.name.as_str()) {
        (Some("Arc" | "Rc"), "clone") => Some(0),
        (_, "black_box" | "identity" | "Some" | "Ok" | "AssertUnwindSafe") => Some(0),
        (
            Some(
                "Box" | "Arc" | "Rc" | "Pin" | "ManuallyDrop" | "Cell" | "RefCell" | "Mutex"
                | "RwLock",
            ),
            "new" | "pin" | "leak",
        ) => Some(0),
        _ => None,
    }
}

fn is_passthrough_method(name: &str) -> bool {
    matches!(
        name,
        "clone"
            | "as_ref"
            | "as_mut"
            | "deref"
            | "deref_mut"
            | "as_deref"
            | "as_deref_mut"
            | "unwrap"
            | "expect"
            | "lock"
            | "read"
            | "write"
            | "borrow"
            | "borrow_mut"
            | "into_inner"
            | "get_mut"
            | "take"
            | "cloned"
            | "copied"
            | "ok"
            | "iter"
            | "into_iter"
            | "iter_mut"
    )
}

/// Known standard-library / common ecosystem APIs that execute their callable argument at
/// `arg_idx`. Used both alongside SCIP signature checks and when synthetic unit tests omit std
/// SCIP signatures.
fn is_known_exec_api_name(name: &str, method: bool, arg_idx: usize) -> bool {
    if method {
        match name {
            // Arg 0 is the callback
            "any"
            | "all"
            | "find"
            | "find_map"
            | "try_find"
            | "position"
            | "rposition"
            | "map"
            | "map_err"
            | "map_while"
            | "filter"
            | "filter_map"
            | "flat_map"
            | "for_each"
            | "try_for_each"
            | "reduce"
            | "try_reduce"
            | "inspect"
            | "inspect_err"
            | "take_while"
            | "skip_while"
            | "partition"
            | "partition_in_place"
            | "max_by"
            | "max_by_key"
            | "min_by"
            | "min_by_key"
            | "is_sorted_by"
            | "is_sorted_by_key"
            | "dedup_by"
            | "dedup_by_key"
            | "and_then"
            | "or_else"
            | "unwrap_or_else"
            | "ok_or_else"
            | "is_some_and"
            | "is_none_or"
            | "is_ok_and"
            | "is_err_and"
            | "get_or_insert_with"
            | "then"
            | "then_with"
            | "retain"
            | "retain_mut"
            | "sort_by"
            | "sort_by_key"
            | "sort_by_cached_key"
            | "sort_unstable_by"
            | "sort_unstable_by_key"
            | "binary_search_by"
            | "partition_point"
            | "chunk_by"
            | "chunk_by_mut"
            | "split"
            | "split_mut"
            | "rsplit"
            | "rsplit_mut"
            | "split_inclusive"
            | "split_inclusive_mut"
            | "trim_matches"
            | "trim_start_matches"
            | "trim_end_matches"
            | "matches"
            | "rmatches"
            | "match_indices"
            | "rmatch_indices"
            | "extract_if"
            | "drain_filter"
            | "fill_with"
            | "or_insert_with"
            | "or_insert_with_key"
            | "and_modify"
            | "call_once"
            | "call_once_force"
            | "get_or_init"
            | "get_or_try_init"
            | "with"
            | "try_with"
            | "with_borrow"
            | "with_borrow_mut"
            | "update"
            | "spawn"
            | "spawn_blocking"
            | "spawn_local"
            | "block_on"
            | "configure" => arg_idx == 0,
            "spawn_scoped" => arg_idx == 1,
            // Arg 1 is the callback
            "fold"
            | "try_fold"
            | "rfold"
            | "try_rfold"
            | "scan"
            | "map_or"
            | "map_or_default"
            | "zip_with"
            | "cmp_by"
            | "partial_cmp_by"
            | "eq_by"
            | "select_nth_unstable_by"
            | "select_nth_unstable_by_key"
            | "binary_search_by_key"
            | "splitn"
            | "rsplitn"
            | "resize_with" => arg_idx == 1,
            // Both args 0 and 1 are callbacks
            "map_or_else" => arg_idx <= 1,
            _ => false,
        }
    } else {
        match name {
            "spawn" | "spawn_blocking" | "spawn_local" | "spawn_fifo" | "scope" | "scope_fifo"
            | "in_place_scope" | "catch_unwind" | "set_hook" | "update_hook" | "from_fn"
            | "repeat_with" | "poll_fn" | "block_on" => arg_idx == 0,
            "successors" => arg_idx == 1,
            "join" | "try_join" => arg_idx <= 1,
            _ => false,
        }
    }
}

/// Checks whether a Rust function signature (from SCIP `signature_documentation`) declares
/// argument `arg_idx` (excluding `self` when `method == true`) with a callable type (`Fn`,
/// `FnMut`, `FnOnce`, `fn(...)`, or FFI callback proc/handler alias).
pub(crate) fn sig_param_is_callable(sig: &str, method: bool, arg_idx: usize) -> bool {
    let Some(fn_pos) = sig.find("fn ") else {
        return false;
    };
    let after_fn = &sig[fn_pos + 3..];
    // Find parameter list `(...)` skipping any generic list `<...>` on the function name.
    let bytes = after_fn.as_bytes();
    let mut i = 0;
    let mut angle = 0usize;
    let mut lparen = None;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => angle += 1,
            b'>' => angle = angle.saturating_sub(1),
            b'(' if angle == 0 => {
                lparen = Some(i);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let Some(lp) = lparen else {
        return false;
    };
    let generics_part = &after_fn[..lp];
    let Some(rp_rel) = find_matching_delim(&after_fn[lp..], b'(', b')') else {
        return false;
    };
    let params_str = &after_fn[lp + 1..lp + rp_rel];
    let tail = &after_fn[lp + rp_rel + 1..];

    let mut params = split_top_level(params_str, b',');
    if method && params.first().is_some_and(|p| is_self_param(p.trim())) {
        params.remove(0);
    }
    let Some(param) = params.get(arg_idx) else {
        return false;
    };
    let param = param.trim();
    let ty = match param.split_once(':') {
        Some((_, t)) => t.trim(),
        None => param,
    };
    if ty_contains_callable_syntax(ty) {
        return true;
    }
    // Check generic bounds in `<...>` and `where ...` for any type parameter named in `ty`.
    let mut bounds_text = String::new();
    if let Some(lt) = generics_part.find('<')
        && let Some(gt) = generics_part.rfind('>')
        && gt > lt
    {
        bounds_text.push_str(&generics_part[lt + 1..gt]);
    }
    if let Some(wp) = tail.find("where") {
        if !bounds_text.is_empty() {
            bounds_text.push(',');
        }
        bounds_text.push_str(&tail[wp + 5..]);
    }
    if bounds_text.is_empty() {
        return false;
    }
    let idents = type_idents(ty);
    if idents.is_empty() {
        return false;
    }
    for clause in split_top_level(&bounds_text, b',') {
        let clause = clause.trim();
        let Some((lhs, rhs)) = clause.split_once(':') else {
            continue;
        };
        let lhs = lhs.trim();
        if idents.iter().any(|id| id == lhs) && ty_contains_callable_syntax(rhs) {
            return true;
        }
    }
    false
}

fn is_self_param(p: &str) -> bool {
    let p = p.trim();
    p == "self"
        || p == "mut self"
        || p.starts_with("&self")
        || p.starts_with("&mut self")
        || p.starts_with("&'") && p.ends_with(" self")
        || p.starts_with("self:")
        || p.starts_with("mut self:")
}

fn ty_contains_callable_syntax(s: &str) -> bool {
    if contains_word_followed_by(s, "Fn", '(')
        || contains_word_followed_by(s, "FnMut", '(')
        || contains_word_followed_by(s, "FnOnce", '(')
        || contains_word_followed_by(s, "fn", '(')
    {
        return true;
    }
    // FFI / callback type aliases (e.g. Win32 `WNDENUMPROC`, `HOOKPROC`, `CaptionSink`,
    // `UiCommandSink`, `Callback`).
    type_idents(s).iter().any(|id| {
        (id.len() > 4 && id.ends_with("PROC"))
            || (id.len() > 4 && id.ends_with("Sink"))
            || (id.len() > 8 && id.ends_with("Callback"))
    })
}

fn contains_word_followed_by(s: &str, word: &str, ch: char) -> bool {
    let bytes = s.as_bytes();
    let wlen = word.len();
    let mut start = 0;
    while let Some(rel) = s[start..].find(word) {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let after_idx = idx + wlen;
        if before_ok {
            let rest = s[after_idx..].trim_start();
            if rest.starts_with(ch) {
                return true;
            }
        }
        start = idx + wlen;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn type_idents(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let word = &s[start..i];
            if !matches!(
                word,
                "dyn" | "impl" | "mut" | "const" | "for" | "unsafe" | "extern" | "static"
            ) {
                out.push(word.to_string());
            }
        } else {
            i += 1;
        }
    }
    out
}

fn find_matching_delim(s: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if b == open {
            depth += 1;
        } else if b == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn split_top_level(s: &str, sep: u8) -> Vec<&str> {
    let mut out = Vec::new();
    let mut paren = 0usize;
    let mut angle = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => {
                // Ignore `->` arrow when tracking angle brackets.
                if i == 0 || bytes[i - 1] != b'-' {
                    angle = angle.saturating_sub(1);
                }
            }
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            c if c == sep && paren == 0 && angle == 0 && bracket == 0 && brace == 0 => {
                let part = s[start..i].trim();
                if !part.is_empty() {
                    out.push(part);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Callback positions at dependency boundaries with no signature in the workspace index.
/// The crate and descriptor identify the API even when unrelated functions share its name.
fn dependency_callback(package: &str, raw: &str, arg: usize) -> bool {
    let descriptor = raw.splitn(5, ' ').nth(4);
    matches!(
        (package, descriptor, arg),
        (
            "actix-web",
            Some(
                "app/impl#[`App<T>`]configure()."
                    | "scope/impl#[`Scope<T>`]configure()."
                    | "server/impl#[`HttpServer<F, I, S, B>`]new()."
            ),
            0
        ) | (
            "cpal",
            Some("traits/DeviceTrait#build_input_stream()."),
            1 | 2
        ) | (
            "ratatui-core",
            Some("terminal/render/impl#[`Terminal<B>`]draw()."),
            0
        ) | (
            "rodio",
            Some("stream/impl#[`DeviceSinkBuilder<E>`]with_error_callback()."),
            0
        ) | (
            "windows",
            Some("Win32/UI/WindowsAndMessaging/EnumWindows()."),
            0
        )
    )
}

fn is_core_iterator_symbol(sym: &Symbol) -> bool {
    sym.package == "core"
        && (sym.owner_type() == Some("Iterator")
            || sym.impl_of().is_some_and(|(_, tr)| tr == Some("Iterator")))
}

fn is_lazy_iterator_adapter_name(name: &str) -> bool {
    matches!(
        name,
        "map"
            | "map_while"
            | "filter"
            | "filter_map"
            | "flat_map"
            | "inspect"
            | "take_while"
            | "skip_while"
            | "scan"
    )
}

fn is_passthrough_iterator_adapter_name(name: &str) -> bool {
    is_lazy_iterator_adapter_name(name)
        || matches!(
            name,
            "enumerate"
                | "peekable"
                | "skip"
                | "take"
                | "step_by"
                | "chain"
                | "zip"
                | "rev"
                | "cloned"
                | "copied"
                | "fuse"
                | "cycle"
                | "flatten"
                | "by_ref"
        )
}

/// Collects `core::iter::Iterator` lazy adapter calls whose result chain is proven discarded
/// (`expr;`, `let _ = expr;`, or `let x = expr;` where `x` is never referenced afterwards).
fn discarded_lazy_calls(ctx: &Ctx<'_>, doc: usize, syn: &Syntax) -> HashSet<Pos> {
    if syn.callable.discarded_method_roots.is_empty() {
        return HashSet::new();
    }
    let referenced_locals: HashSet<&str> = ctx.ix.documents[doc]
        .local_occ
        .iter()
        .filter_map(|(_, sym, is_def)| (!is_def).then_some(&**sym))
        .collect();
    let mut out = HashSet::new();
    for &(root_at, bind_ident) in &syn.callable.discarded_method_roots {
        let discarded = match bind_ident {
            None => true,
            Some(id_pos) => {
                local_sym_at(ctx, doc, id_pos).is_some_and(|sym| !referenced_locals.contains(sym))
            }
        };
        if !discarded {
            continue;
        }
        let mut cur_at = Some(root_at);
        while let Some(at) = cur_at {
            let Some(sym) = ctx.symbol_at(doc, at).and_then(Symbol::parse) else {
                break;
            };
            let Some(name) = sym.method() else {
                break;
            };
            if !is_core_iterator_symbol(&sym) || !is_passthrough_iterator_adapter_name(name) {
                break;
            }
            if is_lazy_iterator_adapter_name(name) {
                out.insert(at);
            }
            cur_at = match call_at(syn, at).and_then(|c| c.recv.as_ref()) {
                Some(crate::syntax::Shape::MethodCall(_, _, prev_at)) => Some(*prev_at),
                _ => None,
            };
        }
    }
    out
}

enum ArgExec {
    None,
    Confirmed { spawn: bool },
    Inferred(String),
}

/// Returns `"callback <package>::<method>"` when `raw` is a non-workspace, non-std function or
/// method symbol that is not known to be non-executing.
fn external_inferred_callback_via(raw: &str, members: &HashSet<&str>) -> Option<String> {
    let sym = Symbol::parse(raw)?;
    if members.contains(sym.package.as_str())
        || matches!(sym.package.as_str(), "core" | "std" | "alloc")
        || is_non_executing_symbol(raw, &sym)
    {
        return None;
    }
    let method = sym.method()?;
    Some(format!("callback {}::{method}", sym.package))
}

/// Checks whether an external (non-workspace) call at `(doc, at)` executes argument `arg_idx`.
/// When `inferred_members` is `Some`, non-std external calls outside `inferred_members` that match
/// no confirmed rule return [`ArgExec::Inferred`].
#[allow(clippy::too_many_arguments)]
fn external_call_executes_arg(
    ctx: &Ctx<'_>,
    doc: usize,
    syn: &Syntax,
    at: Pos,
    method: bool,
    arg_idx: usize,
    discarded_lazy: &HashSet<Pos>,
    inferred_members: Option<&HashSet<&str>>,
) -> ArgExec {
    if let Some(raw) = ctx.symbol_at(doc, at) {
        if let Some(sym) = Symbol::parse(raw) {
            if is_non_executing_symbol(raw, &sym) {
                return ArgExec::None;
            }
            if is_direct_spawn_symbol(raw, &sym, Some(arg_idx)) {
                return ArgExec::Confirmed { spawn: true };
            }
            if dependency_callback(sym.package.as_str(), raw, arg_idx) {
                return ArgExec::Confirmed { spawn: false };
            }
            if matches!(
                sym.package.as_str(),
                "core"
                    | "std"
                    | "alloc"
                    | "tokio"
                    | "rayon"
                    | "rayon-core"
                    | "futures"
                    | "futures-util"
                    | "itertools"
            ) && let Some(name) = sym.method()
                && is_known_exec_api_name(name, method, arg_idx)
            {
                if method
                    && is_core_iterator_symbol(&sym)
                    && is_lazy_iterator_adapter_name(name)
                    && discarded_lazy.contains(&at)
                {
                    return ArgExec::None;
                }
                return ArgExec::Confirmed { spawn: false };
            }
        }
        if let Some(sig) = ctx.ix.symbols.get(raw).and_then(|info| info.sig.as_deref())
            && sig_param_is_callable(sig, method, arg_idx)
        {
            return ArgExec::Confirmed { spawn: false };
        }
        if let Some(members) = inferred_members
            && let Some(via) = external_inferred_callback_via(raw, members)
        {
            return ArgExec::Inferred(via);
        }
        return ArgExec::None;
    }
    // No SCIP symbol at call head (e.g. synthetic test without std symbol entries): fall back to
    // known std executing method/function names, while respecting non-executing wrappers.
    let Some(call) = call_at(syn, at) else {
        return ArgExec::None;
    };
    if matches!(
        call.name.as_str(),
        "black_box" | "identity" | "drop" | "forget" | "Some" | "Ok" | "Err" | "AssertUnwindSafe"
    ) {
        return ArgExec::None;
    }
    if SPAWN_NAMES.contains(&call.name.as_str()) {
        return ArgExec::Confirmed { spawn: true };
    }
    if is_known_exec_api_name(&call.name, method, arg_idx) {
        return ArgExec::Confirmed { spawn: false };
    }
    ArgExec::None
}

/// Checks whether a macro call site `(doc, callee_at)` executes any callable argument.
fn macro_callee_executes(
    ctx: &Ctx<'_>,
    doc: usize,
    callee_at: Pos,
    impls: &crate::TraitImpls<'_>,
    ws: &WorkspaceParamSummary<'_>,
) -> (bool, bool) {
    let Some(raw) = ctx.symbol_at(doc, callee_at) else {
        return (false, false);
    };
    if let Some(callee) = ctx.resolve(raw, doc, callee_at) {
        let exec = ws.exec_params.get(&callee).is_some_and(|s| !s.is_empty());
        return (exec, false);
    }
    if ctx.ix.is_trait_method(raw)
        && let Some(sym) = Symbol::parse(raw)
        && let Some(key) = trait_key(raw, &sym)
    {
        if ws
            .trait_exec_params
            .get(&key)
            .is_some_and(|s| !s.is_empty())
        {
            return (true, false);
        }
        if let Some(list) = impls.get(&key)
            && list
                .iter()
                .any(|imp| ws.exec_params.get(imp).is_some_and(|s| !s.is_empty()))
        {
            return (true, false);
        }
    }
    if let Some(sym) = Symbol::parse(raw) {
        if is_non_executing_symbol(raw, &sym) {
            return (false, false);
        }
        if is_direct_spawn_symbol(raw, &sym, None) {
            return (true, true);
        }
        if let Some(name) = sym.method() {
            // Check arg 0 or arg 1 for known std executing combinators inside macros.
            if (is_known_exec_api_name(name, true, 0)
                || is_known_exec_api_name(name, true, 1)
                || is_known_exec_api_name(name, false, 0))
                && matches!(
                    sym.package.as_str(),
                    "core"
                        | "std"
                        | "alloc"
                        | "tokio"
                        | "rayon"
                        | "futures"
                        | "futures-util"
                        | "itertools"
                )
            {
                return (true, false);
            }
        }
    }
    if let Some(sig) = ctx.ix.symbols.get(raw).and_then(|i| i.sig.as_deref()) {
        for idx in 0..4 {
            if sig_param_is_callable(sig, true, idx) || sig_param_is_callable(sig, false, idx) {
                return (true, false);
            }
        }
    }
    (false, false)
}

/// Checks whether a call `ca` at `(doc, ca.at)` executes argument `arg_idx`.
#[allow(clippy::too_many_arguments)]
fn call_executes_arg(
    ctx: &Ctx<'_>,
    doc: usize,
    syn: &Syntax,
    found: &adapters::Found,
    ws: &WorkspaceParamSummary<'_>,
    discarded_lazy: &HashSet<Pos>,
    ca: &CallArgs,
    arg_idx: usize,
    inferred_members: Option<&HashSet<&str>>,
) -> ArgExec {
    // 1. Spawn range already established by adapters (direct spawn or spawn wrapper).
    if let Some(call) = call_at(syn, ca.at)
        && let Some(arg_range) = call.args.get(arg_idx)
        && found.spawn[doc]
            .iter()
            .any(|sr| sr.start <= arg_range.start && arg_range.end <= sr.end)
    {
        return ArgExec::Confirmed { spawn: true };
    }

    if let Some(raw) = ctx.symbol_at(doc, ca.at) {
        // 2. Workspace function call.
        if let Some(callee) = ctx.resolve(raw, doc, ca.at) {
            let p_idx = call_arg_to_param(ca.method, ws.has_self[callee], arg_idx);
            let exec = ws
                .exec_params
                .get(&callee)
                .is_some_and(|ps| ps.contains(&p_idx));
            if exec {
                return ArgExec::Confirmed { spawn: false };
            }
            // Fall through only if `raw` is a workspace trait method (defaulted trait method
            // whose overriding impls may execute the parameter).
            if !ctx.ix.is_trait_method(raw) {
                return ArgExec::None;
            }
        }
        // 3. Workspace trait method call.
        if ctx.ix.is_trait_method(raw)
            && let Some(sym) = Symbol::parse(raw)
            && let Some(key) = trait_key(raw, &sym)
        {
            if let Some(ps) = ws.trait_exec_params.get(&key) {
                let p_idx = call_arg_to_param(ca.method, true, arg_idx);
                if ps.contains(&p_idx) || (!ca.method && ps.contains(&arg_idx)) {
                    return ArgExec::Confirmed { spawn: false };
                }
            }
            if let Some(sig) = ctx.ix.symbols.get(raw).and_then(|i| i.sig.as_deref())
                && sig_param_is_callable(sig, ca.method, arg_idx)
            {
                return ArgExec::Confirmed { spawn: false };
            }
            return ArgExec::None;
        }
    }

    // 4. External / std call.
    external_call_executes_arg(
        ctx,
        doc,
        syn,
        ca.at,
        ca.method,
        arg_idx,
        discarded_lazy,
        inferred_members,
    )
}

/// Treat an inline combinator callback's first parameter like a binding of the payload.
fn combinator_receiver_binds(ctx: &Ctx<'_>, doc: usize, syn: &Syntax) -> Vec<CallableBind> {
    syn.callable
        .call_args
        .iter()
        .filter_map(|ca| {
            let receiver = ca.recv.as_ref()?;
            let sym = Symbol::parse(ctx.symbol_at(doc, ca.at)?)?;
            if sym.package != "core" {
                return None;
            }
            let owner = sym.owner_type().or_else(|| {
                sym.impl_of()
                    .map(|(ty, _)| ty.split('<').next().unwrap_or(ty))
            })?;
            let arg = match (owner, sym.method()?) {
                ("Option" | "Result", "map" | "and_then" | "inspect") => 0,
                ("Option", "map_or" | "map_or_else") => 1,
                _ => return None,
            };
            let (_, CallableExpr::Closure(at)) = ca.args.iter().find(|(i, _)| *i == arg)? else {
                return None;
            };
            let closure = {
                let i = syn.callable.closures.partition_point(|cl| cl.at < *at);
                syn.callable.closures.get(i).filter(|cl| cl.at == *at)?
            };
            Some(CallableBind {
                pat: BindPat::Single(closure.params.first().copied().flatten()?),
                init: receiver.clone(),
            })
        })
        .collect()
}

/// Collects every `CallableExpr::Tuple` branch reachable directly or through `CallableExpr::AnyOf`
/// (e.g. `if c { (a, f1) } else { (b, f2) }`), preserving per-slot element positions.
fn collect_tuple_branches<'a>(expr: &'a CallableExpr, out: &mut Vec<&'a [CallableExpr]>) {
    match expr {
        CallableExpr::Tuple(elems) => out.push(elems),
        CallableExpr::AnyOf(opts) => {
            for o in opts {
                collect_tuple_branches(o, out);
            }
        }
        _ => {}
    }
}

/// Evaluates a [`CallableExpr`] into a set of tracked [`ParamVal`]s inside a workspace function.
#[allow(clippy::too_many_arguments)]
fn eval_param_expr<'a>(
    ctx: &'a Ctx<'a>,
    doc: usize,
    syn: &Syntax,
    expr: &CallableExpr,
    tuple_slot: Option<usize>,
    local_vals: &HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
    local_tuple_vals: &HashMap<(LocalKey<'a>, usize), BTreeSet<ParamVal>>,
    closure_idx_by_at: &HashMap<Pos, usize>,
    passthrough_params: &impl Fn(usize) -> Option<usize>,
    depth: usize,
) -> BTreeSet<ParamVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    let rec = |e, s| {
        eval_param_expr(
            ctx,
            doc,
            syn,
            e,
            s,
            local_vals,
            local_tuple_vals,
            closure_idx_by_at,
            passthrough_params,
            depth + 1,
        )
    };
    if let Some(slot) = tuple_slot {
        return match expr {
            CallableExpr::Tuple(elems) => elems.get(slot).map(|e| rec(e, None)).unwrap_or_default(),
            CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, Some(slot))).collect(),
            CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
                .and_then(|s| local_tuple_vals.get(&(s, slot)))
                .cloned()
                .unwrap_or_default(),
            CallableExpr::Call { at, args } => {
                passthrough_call_arg(ctx, doc, syn, *at, passthrough_params)
                    .and_then(|p_arg| args.get(p_arg))
                    .map(|a| rec(a, Some(slot)))
                    .unwrap_or_default()
            }
            CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
                rec(recv, Some(slot))
            }
            _ => BTreeSet::new(),
        };
    }
    match expr {
        CallableExpr::Local(pos) | CallableExpr::Path(pos) => {
            if let Some(vals) = local_key_at(ctx, doc, *pos).and_then(|key| local_vals.get(&key)) {
                vals.clone()
            } else {
                ctx.symbol_at(doc, *pos)
                    .and_then(|raw| ctx.resolve(raw, doc, *pos))
                    .map(|callee| BTreeSet::from([ParamVal::Function(callee)]))
                    .unwrap_or_default()
            }
        }
        CallableExpr::Closure(at) => closure_idx_by_at
            .get(at)
            .copied()
            .map(|k| BTreeSet::from([ParamVal::Closure(k)]))
            .unwrap_or_default(),
        CallableExpr::Call { at, args } => {
            passthrough_call_arg(ctx, doc, syn, *at, passthrough_params)
                .and_then(|p_arg| args.get(p_arg))
                .map(|a| rec(a, None))
                .unwrap_or_default()
        }
        CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
            rec(recv, None)
        }
        CallableExpr::Field(base, field, _) => field
            .parse::<usize>()
            .ok()
            .map(|slot| rec(base, Some(slot)))
            .unwrap_or_default(),
        CallableExpr::Index(base) => rec(base, None),
        CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, None)).collect(),
        CallableExpr::MethodCall { .. }
        | CallableExpr::Struct(_)
        | CallableExpr::Tuple(_)
        | CallableExpr::Other => BTreeSet::new(),
    }
}

/// Evaluates a returned [`CallableExpr`] deeply (unwrapping `Tuple`, `Ok`, `Some`, `Box::new`,
/// etc.) into all [`ParamVal`]s contained in the returned value.
#[allow(clippy::too_many_arguments)]
fn eval_returned_param_expr<'a>(
    ctx: &'a Ctx<'a>,
    doc: usize,
    syn: &Syntax,
    expr: &CallableExpr,
    local_vals: &HashMap<LocalKey<'a>, BTreeSet<ParamVal>>,
    closure_idx_by_at: &HashMap<Pos, usize>,
    passthrough_params: &impl Fn(usize) -> Option<usize>,
    depth: usize,
) -> BTreeSet<ParamVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    match expr {
        CallableExpr::Tuple(elems) => {
            let mut out = BTreeSet::new();
            for e in elems {
                out.extend(eval_returned_param_expr(
                    ctx,
                    doc,
                    syn,
                    e,
                    local_vals,
                    closure_idx_by_at,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        CallableExpr::Call { at, args } => {
            if let Some(p_arg) = passthrough_call_arg(ctx, doc, syn, *at, passthrough_params)
                && let Some(a) = args.get(p_arg)
            {
                return eval_returned_param_expr(
                    ctx,
                    doc,
                    syn,
                    a,
                    local_vals,
                    closure_idx_by_at,
                    passthrough_params,
                    depth + 1,
                );
            }
            BTreeSet::new()
        }
        CallableExpr::AnyOf(opts) => {
            let mut out = BTreeSet::new();
            for o in opts {
                out.extend(eval_returned_param_expr(
                    ctx,
                    doc,
                    syn,
                    o,
                    local_vals,
                    closure_idx_by_at,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        _ => {
            let empty_tuples = HashMap::new();
            eval_param_expr(
                ctx,
                doc,
                syn,
                expr,
                None,
                local_vals,
                &empty_tuples,
                closure_idx_by_at,
                passthrough_params,
                depth + 1,
            )
        }
    }
}

/// Tracks which SCIP struct fields and workspace function return values flow into an execution
/// sink anywhere in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum OriginTag<'a> {
    Field(&'a str),
    CallRet(usize),
}

fn eval_origin_expr<'a>(
    ctx: &'a Ctx<'a>,
    doc: usize,
    syn: &Syntax,
    expr: &CallableExpr,
    locals: &HashMap<LocalKey<'a>, BTreeSet<OriginTag<'a>>>,
    passthrough_params: &HashMap<usize, usize>,
    depth: usize,
) -> BTreeSet<OriginTag<'a>> {
    if depth > 12 {
        return BTreeSet::new();
    }
    match expr {
        CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
            .and_then(|k| locals.get(&k))
            .cloned()
            .unwrap_or_default(),
        CallableExpr::Field(_, _, field_at) => {
            if let Some(sym) = ctx.symbol_at(doc, *field_at)
                && ctx.ix.kind(sym) == crate::index::Kind::Field
            {
                return BTreeSet::from([OriginTag::Field(sym)]);
            }
            BTreeSet::new()
        }
        CallableExpr::Call { at, args } => {
            if let Some(raw) = ctx.symbol_at(doc, *at)
                && let Some(callee) = ctx.resolve(raw, doc, *at)
            {
                let mut out = BTreeSet::from([OriginTag::CallRet(callee)]);
                if let Some(p_arg) = passthrough_call_arg(ctx, doc, syn, *at, &|f| {
                    passthrough_params.get(&f).copied()
                }) && let Some(a) = args.get(p_arg)
                {
                    out.extend(eval_origin_expr(
                        ctx,
                        doc,
                        syn,
                        a,
                        locals,
                        passthrough_params,
                        depth + 1,
                    ));
                }
                return out;
            }
            if let Some(p_arg) =
                passthrough_call_arg(ctx, doc, syn, *at, &|f| passthrough_params.get(&f).copied())
                && let Some(a) = args.get(p_arg)
            {
                return eval_origin_expr(ctx, doc, syn, a, locals, passthrough_params, depth + 1);
            }
            BTreeSet::new()
        }
        CallableExpr::MethodCall { recv, name, at } => {
            let mut out = BTreeSet::new();
            if let Some(raw) = ctx.symbol_at(doc, *at)
                && let Some(callee) = ctx.resolve(raw, doc, *at)
            {
                out.insert(OriginTag::CallRet(callee));
            }
            if is_passthrough_method(name) {
                out.extend(eval_origin_expr(
                    ctx,
                    doc,
                    syn,
                    recv,
                    locals,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        CallableExpr::Index(base) => {
            eval_origin_expr(ctx, doc, syn, base, locals, passthrough_params, depth + 1)
        }
        CallableExpr::AnyOf(opts) | CallableExpr::Tuple(opts) => {
            let mut out = BTreeSet::new();
            for o in opts {
                out.extend(eval_origin_expr(
                    ctx,
                    doc,
                    syn,
                    o,
                    locals,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        CallableExpr::Path(_)
        | CallableExpr::Closure(_)
        | CallableExpr::Struct(_)
        | CallableExpr::Other => BTreeSet::new(),
    }
}

/// Whether a workspace function's signature returns a boxed/trait-object callback factory (e.g.
/// `-> io::Result<(Self, UiCommandSink)>` or `-> Box<dyn Fn(...)>`).
fn sig_returns_callback_factory(sig: &str) -> bool {
    let Some((_, ret)) = sig.split_once("->") else {
        return false;
    };
    let ret = ret.split("where").next().unwrap_or(ret);
    ty_contains_callable_syntax(ret)
}

struct FnBody<'a> {
    def_idx: usize,
    doc: usize,
    range: Range,
    closures: Vec<ClosureInfo>,
    closure_by_at: HashMap<Pos, usize>,
    analyze_params: bool,
    param_count: usize,
    param_syms: Vec<(usize, LocalKey<'a>)>,
}

fn seed_workspace_params<'a>(
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    impls: &crate::TraitImpls<'a>,
    facts: &[DocumentFacts<'_>],
    facts_visited: &mut usize,
) -> (Vec<FnBody<'a>>, WorkspaceParamSummary<'a>) {
    let empty = FnFacts::default();
    let mut has_self = vec![false; ctx.defs.len()];
    let mut bodies: Vec<FnBody<'_>> = Vec::new();

    for (i, def) in ctx.defs.iter().enumerate() {
        let doc = def.doc;
        if skip_doc[doc] {
            continue;
        }
        let Some(syn) = ctx.syntax[doc].as_ref() else {
            continue;
        };
        let Some(sig) = syn.fn_sig_at(def.at) else {
            continue;
        };
        has_self[i] = sig.inputs.first().is_some_and(|inp| inp.is_self);
        let mut param_syms = Vec::new();
        for (p_idx, inp) in sig.inputs.iter().enumerate() {
            if inp.is_self {
                continue;
            }
            if let Some(at) = inp.at
                && let Some(key) = local_key_at(ctx, doc, at)
            {
                param_syms.push((p_idx, key));
            }
        }
        let range = def.range;
        let calls = &syn.callable.call_args;
        let call_start = calls.partition_point(|c| c.at < range.start);
        let facts = facts[doc].by_fn.get(&i).unwrap_or(&empty);
        let analyze_params = !param_syms.is_empty()
            || calls[call_start..]
                .iter()
                .take_while(|c| range.contains(c.at))
                .any(|c| {
                    ctx.symbol_at(doc, c.at)
                        .is_some_and(|raw| ctx.resolve(raw, doc, c.at).is_some())
                });
        *facts_visited += facts.closures.len();
        let closures = facts
            .closures
            .iter()
            .map(|&cl| cl.clone())
            .collect::<Vec<_>>();
        let closure_by_at: HashMap<Pos, usize> = closures
            .iter()
            .enumerate()
            .map(|(k, cl)| (cl.at, k))
            .collect();
        bodies.push(FnBody {
            def_idx: i,
            doc,
            range,
            closures,
            closure_by_at,
            analyze_params,
            param_count: sig.inputs.len(),
            param_syms,
        });
    }

    let mut passthrough_params: HashMap<usize, usize> = HashMap::new();
    let mut trait_exec_params: HashMap<(&'a str, &'a str), HashSet<usize>> = HashMap::new();
    let mut return_executed_fns: HashSet<usize> = HashSet::new();

    // Seed `return_executed_fns` for workspace functions that explicitly return a callback
    // factory type (`Box<dyn Fn...>`, `*Sink`, `fn(...)`) and are called somewhere in the
    // workspace (e.g. `AssembledRuntime::start_gated_inner`, `AppRuntime::start`).
    let mut called_workspace_fns: HashSet<usize> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        let Some(syn) = ctx.syntax[di].as_ref() else {
            continue;
        };
        for r in &d.refs {
            if let Some(callee) = ctx.resolve(&r.symbol, di, r.at)
                && is_direct_call_head(syn, r.at, &r.symbol)
            {
                called_workspace_fns.insert(callee);
            }
        }
    }
    for i in called_workspace_fns {
        let def = &ctx.defs[i];
        if let Some(sig) = ctx
            .ix
            .symbols
            .get(&def.symbol)
            .and_then(|info| info.sig.as_deref())
            && sig_returns_callback_factory(sig)
        {
            return_executed_fns.insert(i);
        }
    }

    // Seed passthrough functions (`fn pass_only<F>(job: F) -> F { job }`).
    for body in bodies.iter().filter(|b| !b.param_syms.is_empty()) {
        let doc_facts = &facts[body.doc];
        let facts = doc_facts.by_fn.get(&body.def_idx).unwrap_or(&empty);
        let Some(syn) = ctx.syntax[body.doc].as_ref() else {
            continue;
        };
        let mut local_vals: HashMap<LocalKey<'_>, BTreeSet<ParamVal>> = HashMap::new();
        for (p_idx, sym) in &body.param_syms {
            local_vals
                .entry(sym.clone())
                .or_default()
                .insert(ParamVal::Param(*p_idx));
        }
        // Simple local aliases for passthrough return detection.
        for _ in 0..4 {
            let mut changed = false;
            for b in &facts.binds {
                *facts_visited += 1;
                if let BindPat::Single(p) = &b.pat
                    && let Some(lsym) = local_key_at(ctx, body.doc, *p)
                {
                    let empty_tuples = HashMap::new();
                    let vals = eval_param_expr(
                        ctx,
                        body.doc,
                        syn,
                        &b.init,
                        None,
                        &local_vals,
                        &empty_tuples,
                        &body.closure_by_at,
                        &|f| passthrough_params.get(&f).copied(),
                        0,
                    );
                    if !vals.is_empty() {
                        let entry = local_vals.entry(lsym).or_default();
                        for v in vals {
                            changed |= entry.insert(v);
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let mut returned_params = BTreeSet::new();
        for (ret_at, ret_shape) in &syn.returns {
            if !body.range.contains(*ret_at)
                || ctx.enclosing(body.doc, *ret_at) != Some(body.def_idx)
            {
                continue;
            }
            if let crate::syntax::Shape::Local(p) = ret_shape
                && let Some(lsym) = local_key_at(ctx, body.doc, *p)
                && let Some(vals) = local_vals.get(&lsym)
            {
                for v in vals {
                    if let ParamVal::Param(p_idx) = v {
                        returned_params.insert(*p_idx);
                    }
                }
            }
        }
        if returned_params.len() == 1 {
            let p_idx = *returned_params.iter().next().expect("one");
            let arg_idx = if has_self[body.def_idx] {
                p_idx.checked_sub(1)
            } else {
                Some(p_idx)
            };
            if let Some(arg_idx) = arg_idx {
                passthrough_params.insert(body.def_idx, arg_idx);
            }
        }
    }

    // Seed trait_exec_params from trait method SCIP signatures (for traits with dyn/Fn params
    // whose impls may not all be in scope).
    for (&(tr, m), list) in impls {
        for &imp in list {
            let doc = ctx.defs[imp].doc;
            if let Some(syn) = ctx.syntax[doc].as_ref()
                && let Some(sig) = syn.fn_sig_at(ctx.defs[imp].at)
                && let Some(raw_sig) = ctx
                    .ix
                    .symbols
                    .get(&ctx.defs[imp].symbol)
                    .and_then(|info| info.sig.as_deref())
            {
                let imp_has_self = sig.inputs.first().is_some_and(|i| i.is_self);
                let non_self = sig.inputs.len().saturating_sub(usize::from(imp_has_self));
                for arg_idx in 0..non_self {
                    if sig_param_is_callable(raw_sig, imp_has_self, arg_idx) {
                        let p_idx = call_arg_to_param(imp_has_self, imp_has_self, arg_idx);
                        trait_exec_params.entry((tr, m)).or_default().insert(p_idx);
                    }
                }
            }
        }
    }

    (
        bodies,
        WorkspaceParamSummary {
            exec_params: HashMap::new(),
            local_exec_args: HashSet::new(),
            passthrough_params,
            has_self,
            trait_exec_params,
            executed_fields: HashSet::new(),
            return_executed_fns,
        },
    )
}

/// The keys read from the round-start snapshot. A factory return and a runner slot
/// are consumed only by their owning body, so they can wake that definition directly.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SummaryRead<'a> {
    Function(usize),
    Trait(usize),
    Field(&'a str),
    Passthrough(usize),
}

#[derive(Default)]
struct Consumers<'a>(HashMap<SummaryRead<'a>, HashSet<usize>>);

impl<'a> Consumers<'a> {
    fn record(&mut self, key: SummaryRead<'a>, body: usize) {
        self.0.entry(key).or_default().insert(body);
    }

    fn wake(&self, key: SummaryRead<'a>, pending: &mut [bool]) {
        if let Some(bodies) = self.0.get(&key) {
            for &body in bodies {
                pending[body] = true;
            }
        }
    }
}

/// Computes which parameters of workspace functions and workspace trait methods are executed or
/// returned unchanged.
fn analyze_workspace_params<'a>(
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    impls: &crate::TraitImpls<'a>,
    found: &adapters::Found,
    facts: &[DocumentFacts<'_>],
    facts_visited: &mut usize,
) -> WorkspaceParamSummary<'a> {
    let (bodies, seed) = seed_workspace_params(ctx, skip_doc, impls, facts, facts_visited);
    let WorkspaceParamSummary {
        mut exec_params,
        mut local_exec_args,
        mut passthrough_params,
        has_self,
        mut trait_exec_params,
        mut executed_fields,
        mut return_executed_fns,
    } = seed;
    let mut runner_exec_args: HashMap<(usize, usize), HashSet<usize>> = HashMap::new();
    let empty = FnFacts::default();
    // Fixed-point propagation of `exec_params` and `trait_exec_params` across workspace calls
    // (capped at 32 iterations to cover deep chains like RTT's 8-hop `make_source` forwarding).
    let mut origin_version = None;
    enum OriginUse<'a> {
        Call,
        Argument(&'a CallArgs, usize),
        Field(&'a str),
    }
    let mut origin_uses = HashMap::<usize, Vec<_>>::new();
    let mut param_values = HashMap::new();
    let trait_ids: HashMap<_, _> = impls.keys().copied().zip(0..).collect();
    let mut consumers = Consumers::default();
    let mut pending = vec![true; has_self.len()];
    let mut next = vec![false; has_self.len()];
    for round in 0..32 {
        let mut changed_keys = HashSet::new();
        let mut changed = false;
        let snapshot_ws = WorkspaceParamSummary {
            exec_params: exec_params.clone(),
            local_exec_args: HashSet::new(),
            passthrough_params: passthrough_params.clone(),
            has_self: has_self.clone(),
            trait_exec_params: trait_exec_params.clone(),
            executed_fields: executed_fields.clone(),
            return_executed_fns: return_executed_fns.clone(),
        };

        // Origins depend on passthrough mappings, which only shrink after seeding.
        let origins_changed = origin_version != Some(snapshot_ws.passthrough_params.len());
        let docs = if origins_changed {
            origin_version = Some(snapshot_ws.passthrough_params.len());
            origin_uses.clear();
            param_values.clear();
            &ctx.syntax[..]
        } else {
            &[]
        };
        for (di, syn) in docs.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let Some(syn) = syn.as_ref() else {
                continue;
            };
            let mut origin_locals: HashMap<LocalKey<'_>, BTreeSet<OriginTag<'_>>> = HashMap::new();
            // Struct/variant patterns bind the callable stored in the corresponding field.
            for bind in &syn.locals {
                if let BindPat::Destructure(fields) = &bind.pat {
                    for (projection, pat) in fields {
                        if let (crate::syntax::BindProjection::Field(at), BindPat::Single(local)) =
                            (projection, pat)
                            && let Some(sym) = ctx.symbol_at(di, *at)
                            && ctx.ix.kind(sym) == crate::index::Kind::Field
                            && let Some(key) = local_key_at(ctx, di, *local)
                        {
                            origin_locals
                                .entry(key)
                                .or_default()
                                .insert(OriginTag::Field(sym));
                        }
                    }
                }
            }
            for _ in 0..4 {
                let mut ochanged = false;
                for b in &syn.callable.binds {
                    *facts_visited += 1;
                    let tags = eval_origin_expr(
                        ctx,
                        di,
                        syn,
                        &b.init,
                        &origin_locals,
                        &snapshot_ws.passthrough_params,
                        0,
                    );
                    if tags.is_empty() {
                        continue;
                    }
                    match &b.pat {
                        BindPat::Single(p) => {
                            if let Some(k) = local_key_at(ctx, di, *p) {
                                let entry = origin_locals.entry(k).or_default();
                                for t in tags {
                                    ochanged |= entry.insert(t);
                                }
                            }
                        }
                        BindPat::Tuple(elems) => {
                            for p in elems.iter().flatten() {
                                if let Some(k) = local_key_at(ctx, di, *p) {
                                    let entry = origin_locals.entry(k).or_default();
                                    for t in &tags {
                                        ochanged |= entry.insert(t.clone());
                                    }
                                }
                            }
                        }
                        BindPat::Destructure(_) => {}
                    }
                }
                if !ochanged {
                    break;
                }
            }
            let mut record = |at, usage, tags: BTreeSet<_>| {
                if !tags.is_empty()
                    && let Some(owner) = ctx.enclosing(di, at)
                {
                    origin_uses
                        .entry(owner)
                        .or_default()
                        .push((at, usage, tags));
                }
            };
            for c in &syn.calls {
                if !c.method
                    && c.qual.is_none()
                    && ctx.symbol_at(di, c.at).is_none()
                    && let Some(k) = local_key_at(ctx, di, c.at)
                    && let Some(tags) = origin_locals.get(&k)
                {
                    record(c.at, OriginUse::Call, tags.clone());
                }
            }
            for f in facts[di].by_fn.values() {
                for &(field, at, value) in &f.field_writes {
                    let tags = eval_origin_expr(
                        ctx,
                        di,
                        syn,
                        value,
                        &origin_locals,
                        &snapshot_ws.passthrough_params,
                        0,
                    );
                    record(at, OriginUse::Field(field), tags);
                }
            }
            for ic in &syn.callable.indirect_calls {
                let tags = eval_origin_expr(
                    ctx,
                    di,
                    syn,
                    &ic.callee,
                    &origin_locals,
                    &snapshot_ws.passthrough_params,
                    0,
                );
                record(ic.at, OriginUse::Call, tags);
            }
            for ca in &syn.callable.call_args {
                for (arg_idx, arg_expr) in &ca.args {
                    let tags = eval_origin_expr(
                        ctx,
                        di,
                        syn,
                        arg_expr,
                        &origin_locals,
                        &snapshot_ws.passthrough_params,
                        0,
                    );
                    record(ca.at, OriginUse::Argument(ca, *arg_idx), tags);
                }
            }
        }
        for body in &bodies {
            if !pending[body.def_idx] {
                continue;
            }
            let uses = origin_uses.get(&body.def_idx);
            if !body.analyze_params && uses.is_none() {
                continue;
            }
            let doc_facts = &facts[body.doc];
            let facts = doc_facts.by_fn.get(&body.def_idx).unwrap_or(&empty);
            let Some(syn) = ctx.syntax[body.doc].as_ref() else {
                continue;
            };
            // A removed passthrough can affect a nested argument or cached local binding.
            let pass_reads = std::cell::RefCell::new(Vec::new());
            let lookup_pass = |callee| {
                let arg = snapshot_ws.passthrough_params.get(&callee).copied()?;
                pass_reads.borrow_mut().push(callee);
                Some(arg)
            };
            if round == 0 {
                for &(field, _, _) in &facts.field_writes {
                    consumers.record(SummaryRead::Field(field), body.def_idx);
                }
            }
            let first_closure_slot = body.param_count;
            let (local_vals, local_tuple_vals, closure_param_slots) =
                &*param_values.entry(body.def_idx).or_insert_with(|| {
                    let mut local_vals: HashMap<LocalKey<'_>, BTreeSet<ParamVal>> = HashMap::new();
                    let mut local_tuple_vals: HashMap<(LocalKey<'_>, usize), BTreeSet<ParamVal>> =
                        HashMap::new();
                    for (p_idx, sym) in &body.param_syms {
                        local_vals
                            .entry(sym.clone())
                            .or_default()
                            .insert(ParamVal::Param(*p_idx));
                    }
                    // Closure inputs occupy their own slots after the function's parameter indices.
                    let mut closure_param_slots = Vec::new();
                    for (k, cl) in body.closures.iter().enumerate() {
                        for (arg, pos) in cl.params.iter().enumerate() {
                            if let Some(key) = pos.and_then(|p| local_key_at(ctx, body.doc, p)) {
                                let slot = first_closure_slot + closure_param_slots.len();
                                closure_param_slots.push((k, arg));
                                local_vals
                                    .entry(key)
                                    .or_default()
                                    .insert(ParamVal::Param(slot));
                            }
                        }
                    }
                    // Local value propagation within `body`.
                    for _ in 0..8 {
                        let mut lchanged = false;
                        for b in facts.binds.iter().chain(&facts.receiver_binds) {
                            *facts_visited += 1;
                            match &b.pat {
                                BindPat::Single(p) => {
                                    if let Some(lsym) = local_key_at(ctx, body.doc, *p) {
                                        let mut tuples = Vec::new();
                                        collect_tuple_branches(&b.init, &mut tuples);
                                        if !tuples.is_empty() {
                                            for elems in tuples {
                                                for (slot, elem) in elems.iter().enumerate() {
                                                    let vals = eval_param_expr(
                                                        ctx,
                                                        body.doc,
                                                        syn,
                                                        elem,
                                                        None,
                                                        &local_vals,
                                                        &local_tuple_vals,
                                                        &body.closure_by_at,
                                                        &lookup_pass,
                                                        0,
                                                    );
                                                    if !vals.is_empty() {
                                                        let entry = local_tuple_vals
                                                            .entry((lsym.clone(), slot))
                                                            .or_default();
                                                        for v in vals {
                                                            lchanged |= entry.insert(v);
                                                        }
                                                    }
                                                }
                                            }
                                        } else {
                                            let vals = eval_param_expr(
                                                ctx,
                                                body.doc,
                                                syn,
                                                &b.init,
                                                None,
                                                &local_vals,
                                                &local_tuple_vals,
                                                &body.closure_by_at,
                                                &lookup_pass,
                                                0,
                                            );
                                            if !vals.is_empty() {
                                                let entry = local_vals.entry(lsym).or_default();
                                                for v in vals {
                                                    lchanged |= entry.insert(v);
                                                }
                                            }
                                        }
                                    }
                                }
                                BindPat::Tuple(elems) => {
                                    for (slot, opt_p) in elems.iter().enumerate() {
                                        let Some(p) = opt_p else { continue };
                                        if !body.range.contains(*p)
                                            || ctx.enclosing(body.doc, *p) != Some(body.def_idx)
                                        {
                                            continue;
                                        }
                                        if let Some(lsym) = local_key_at(ctx, body.doc, *p) {
                                            let vals = eval_param_expr(
                                                ctx,
                                                body.doc,
                                                syn,
                                                &b.init,
                                                Some(slot),
                                                &local_vals,
                                                &local_tuple_vals,
                                                &body.closure_by_at,
                                                &lookup_pass,
                                                0,
                                            );
                                            if !vals.is_empty() {
                                                let entry = local_vals.entry(lsym).or_default();
                                                for v in vals {
                                                    lchanged |= entry.insert(v);
                                                }
                                            }
                                        }
                                    }
                                }
                                BindPat::Destructure(_) => {}
                            }
                        }
                        if !lchanged {
                            break;
                        }
                    }

                    (local_vals, local_tuple_vals, closure_param_slots)
                });
            // Activated closures can in turn execute parameters.
            let mut active_closures: HashSet<usize> = HashSet::new();
            let mut found_params: HashSet<usize> = HashSet::new();
            let is_live = |pos: Pos, active: &HashSet<usize>| -> bool {
                body.closures
                    .iter()
                    .enumerate()
                    .all(|(k, cl)| !cl.body.contains(pos) || active.contains(&k))
            };

            let call_start = syn.calls.partition_point(|c| c.at < body.range.start);
            let ca_start = syn
                .callable
                .call_args
                .partition_point(|c| c.at < body.range.start);

            fn apply_param_vals(
                vals: BTreeSet<ParamVal>,
                found_params: &mut HashSet<usize>,
                active_closures: &mut HashSet<usize>,
                inner_changed: &mut bool,
            ) {
                for v in vals {
                    match v {
                        ParamVal::Param(p) => {
                            found_params.insert(p);
                        }
                        ParamVal::Closure(k) => {
                            *inner_changed |= active_closures.insert(k);
                        }
                        ParamVal::Function(_) => {}
                    }
                }
            }

            for _ in 0..16 {
                let mut inner_changed = false;

                // 1. Direct calls to local/parameter variables (`param()`).
                let calls = syn.calls[call_start..]
                    .iter()
                    .take_while(|c| body.range.contains(c.at))
                    .filter(|c| !c.method && c.qual.is_none())
                    .map(|c| c.at);
                let local_calls = facts.local_calls.iter().copied().filter(|p| {
                    !facts
                        .macro_closures
                        .iter()
                        .any(|mc| mc.range.contains(*p) && !mc.immediately_called)
                });
                for at in calls.chain(local_calls) {
                    if ctx.enclosing(body.doc, at) == Some(body.def_idx)
                        && is_live(at, &active_closures)
                        && ctx.symbol_at(body.doc, at).is_none()
                        && let Some(lsym) = local_key_at(ctx, body.doc, at)
                        && let Some(vals) = local_vals.get(&lsym)
                    {
                        apply_param_vals(
                            vals.clone(),
                            &mut found_params,
                            &mut active_closures,
                            &mut inner_changed,
                        );
                    }
                }

                // 2. Indirect calls (`(*param)()`, `black_box(param)()`).
                for ic in &facts.indirect_calls {
                    *facts_visited += 1;
                    if !is_live(ic.at, &active_closures) {
                        continue;
                    }
                    let vals = eval_param_expr(
                        ctx,
                        body.doc,
                        syn,
                        &ic.callee,
                        None,
                        local_vals,
                        local_tuple_vals,
                        &body.closure_by_at,
                        &lookup_pass,
                        0,
                    );
                    apply_param_vals(
                        vals,
                        &mut found_params,
                        &mut active_closures,
                        &mut inner_changed,
                    );
                }

                // 3. Explicit `Fn`/`FnMut`/`FnOnce` calls and executing API / workspace calls.
                for ca in syn.callable.call_args[ca_start..]
                    .iter()
                    .take_while(|c| body.range.contains(c.at))
                {
                    if ctx.enclosing(body.doc, ca.at) != Some(body.def_idx)
                        || !is_live(ca.at, &active_closures)
                    {
                        continue;
                    }
                    if ca.method
                        && let Some(call) = call_at(syn, ca.at)
                        && matches!(call.name.as_str(), "call" | "call_mut" | "call_once")
                        && let Some(recv) = &ca.recv
                    {
                        let vals = eval_param_expr(
                            ctx,
                            body.doc,
                            syn,
                            recv,
                            None,
                            local_vals,
                            local_tuple_vals,
                            &body.closure_by_at,
                            &lookup_pass,
                            0,
                        );
                        apply_param_vals(
                            vals,
                            &mut found_params,
                            &mut active_closures,
                            &mut inner_changed,
                        );
                    }
                    for (arg_idx, arg_expr) in &ca.args {
                        let exec = matches!(
                            call_executes_arg(
                                ctx,
                                body.doc,
                                syn,
                                found,
                                &snapshot_ws,
                                &doc_facts.discarded_lazy,
                                ca,
                                *arg_idx,
                                None,
                            ),
                            ArgExec::Confirmed { .. }
                        );
                        if exec {
                            let vals = eval_param_expr(
                                ctx,
                                body.doc,
                                syn,
                                arg_expr,
                                None,
                                local_vals,
                                local_tuple_vals,
                                &body.closure_by_at,
                                &lookup_pass,
                                0,
                            );
                            apply_param_vals(
                                vals,
                                &mut found_params,
                                &mut active_closures,
                                &mut inner_changed,
                            );
                        }
                    }
                }

                // 4. Returned callables when this function's return value is executed by callers.
                if snapshot_ws.return_executed_fns.contains(&body.def_idx) {
                    for (ret_at, ret_expr) in &facts.returns {
                        *facts_visited += 1;
                        if !is_live(*ret_at, &active_closures) {
                            continue;
                        }
                        let vals = eval_returned_param_expr(
                            ctx,
                            body.doc,
                            syn,
                            ret_expr,
                            local_vals,
                            &body.closure_by_at,
                            &lookup_pass,
                            0,
                        );
                        apply_param_vals(
                            vals,
                            &mut found_params,
                            &mut active_closures,
                            &mut inner_changed,
                        );
                    }
                }

                // 5. Writes to struct fields that are executed elsewhere in the workspace.
                if !snapshot_ws.executed_fields.is_empty() {
                    for &(fsym, at, value) in &facts.field_writes {
                        *facts_visited += 1;
                        if !is_live(at, &active_closures) {
                            continue;
                        }
                        if snapshot_ws.executed_fields.contains(fsym) {
                            let vals = eval_param_expr(
                                ctx,
                                body.doc,
                                syn,
                                value,
                                None,
                                local_vals,
                                local_tuple_vals,
                                &body.closure_by_at,
                                &lookup_pass,
                                0,
                            );
                            apply_param_vals(
                                vals,
                                &mut found_params,
                                &mut active_closures,
                                &mut inner_changed,
                            );
                        }
                    }
                }

                if !inner_changed {
                    break;
                }
            }

            // A stored field or a factory return becomes live only at an executed use site.
            for (at, usage, origins) in uses.into_iter().flatten() {
                // Origin propagation is document-wide. A local can depend on a passthrough
                // in another body; eval_origin_expr carries its CallRet tag with the payload.
                if origins_changed {
                    for origin in origins {
                        if let OriginTag::CallRet(f) = origin
                            && snapshot_ws.passthrough_params.contains_key(f)
                        {
                            consumers.record(SummaryRead::Passthrough(*f), body.def_idx);
                        }
                    }
                }
                if !is_live(*at, &active_closures) {
                    continue;
                }
                let executed = match usage {
                    OriginUse::Call => true,
                    OriginUse::Field(f) => snapshot_ws.executed_fields.contains(f),
                    OriginUse::Argument(ca, i) => matches!(
                        call_executes_arg(
                            ctx,
                            body.doc,
                            syn,
                            found,
                            &snapshot_ws,
                            &doc_facts.discarded_lazy,
                            ca,
                            *i,
                            None
                        ),
                        ArgExec::Confirmed { .. }
                    ),
                };
                if executed {
                    for origin in origins {
                        match origin {
                            OriginTag::Field(f) => {
                                if executed_fields.insert(*f) {
                                    changed = true;
                                    changed_keys.insert(SummaryRead::Field(f));
                                }
                            }
                            OriginTag::CallRet(f)
                                if !snapshot_ws.passthrough_params.contains_key(f) =>
                            {
                                if return_executed_fns.insert(*f) {
                                    changed = true;
                                    next[*f] = true;
                                }
                            }
                            OriginTag::CallRet(_) => {}
                        }
                    }
                }
            }

            let mut closure_exec_args: HashMap<usize, HashSet<usize>> = HashMap::new();
            for slot in found_params.extract_if(|p| *p >= first_closure_slot) {
                let (closure, arg) = closure_param_slots[slot - first_closure_slot];
                closure_exec_args.entry(closure).or_default().insert(arg);
            }

            // Use only actual runners supplied at live call sites. Record their callback effects
            // separately, so executing one runner doesn't mark every caller's values as executed.
            for ca in syn.callable.call_args[ca_start..]
                .iter()
                .take_while(|c| body.range.contains(c.at))
            {
                if ctx.enclosing(body.doc, ca.at) != Some(body.def_idx) {
                    continue;
                }
                let raw = ctx.symbol_at(body.doc, ca.at);
                let callee = raw.and_then(|raw| ctx.resolve(raw, body.doc, ca.at));
                if round == 0 {
                    if let Some(callee) = callee {
                        consumers.record(SummaryRead::Function(callee), body.def_idx);
                    }
                    if let Some(raw) = raw
                        && ctx.ix.is_trait_method(raw)
                        && let Some(sym) = Symbol::parse(raw)
                        && let Some(key) = trait_key(raw, &sym)
                        && let Some(&id) = trait_ids.get(&key)
                    {
                        consumers.record(SummaryRead::Trait(id), body.def_idx);
                    }
                }
                if !is_live(ca.at, &active_closures) {
                    continue;
                }
                if let Some(callee) = callee {
                    for (arg_idx, arg_expr) in &ca.args {
                        let idx = call_arg_to_param(ca.method, has_self[callee], *arg_idx);
                        let actuals = eval_param_expr(
                            ctx,
                            body.doc,
                            syn,
                            arg_expr,
                            None,
                            local_vals,
                            local_tuple_vals,
                            &body.closure_by_at,
                            &lookup_pass,
                            0,
                        );
                        for actual in actuals {
                            let executed = match actual {
                                ParamVal::Closure(k) => closure_exec_args.get(&k),
                                ParamVal::Function(f) => {
                                    consumers.record(SummaryRead::Function(f), body.def_idx);
                                    snapshot_ws.exec_params.get(&f)
                                }
                                ParamVal::Param(p) => runner_exec_args.get(&(body.def_idx, p)),
                            };
                            if let Some(args) = executed.cloned() {
                                let entry = runner_exec_args.entry((callee, idx)).or_default();
                                for arg in args {
                                    if entry.insert(arg) {
                                        changed = true;
                                        // Runner effects are visible immediately, in definition order.
                                        if callee > body.def_idx {
                                            pending[callee] = true;
                                        } else {
                                            next[callee] = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if raw.is_none()
                    && !ca.method
                    && let Some(key) = local_key_at(ctx, body.doc, ca.at)
                    && let Some(runners) = local_vals.get(&key)
                {
                    for runner in runners {
                        if let ParamVal::Param(p) = runner
                            && let Some(args) = runner_exec_args.get(&(body.def_idx, *p))
                        {
                            local_exec_args.extend(args.iter().map(|&arg| (body.doc, ca.at, arg)));
                        }
                    }
                }
            }

            for callee in pass_reads.into_inner() {
                consumers.record(SummaryRead::Passthrough(callee), body.def_idx);
            }
            if !found_params.is_empty() {
                // If a function executes its parameter, it is not a dormant passthrough.
                if let Some(&pass_arg) = passthrough_params.get(&body.def_idx) {
                    let pass_p =
                        call_arg_to_param(has_self[body.def_idx], has_self[body.def_idx], pass_arg);
                    if found_params.contains(&pass_p) {
                        passthrough_params.remove(&body.def_idx);
                        changed_keys.insert(SummaryRead::Passthrough(body.def_idx));
                    }
                }
                let entry = exec_params.entry(body.def_idx).or_default();
                for p in found_params {
                    if entry.insert(p) {
                        changed = true;
                        changed_keys.insert(SummaryRead::Function(body.def_idx));
                    }
                }
            }
        }

        // Propagate impl `exec_params` up to their workspace trait method.
        for (&(tr, m), list) in impls {
            for &imp in list {
                if let Some(ps) = exec_params.get(&imp) {
                    let entry = trait_exec_params.entry((tr, m)).or_default();
                    for &p in ps {
                        if entry.insert(p) {
                            changed = true;
                            changed_keys.insert(SummaryRead::Trait(trait_ids[&(tr, m)]));
                        }
                    }
                }
            }
        }

        if !changed {
            break;
        }
        for key in changed_keys {
            consumers.wake(key, &mut next);
        }
        std::mem::swap(&mut pending, &mut next);
        next.fill(false);
    }

    WorkspaceParamSummary {
        exec_params,
        local_exec_args,
        passthrough_params,
        has_self,
        trait_exec_params,
        executed_fields,
        return_executed_fns,
    }
}

#[cfg(test)]
include!("../tests/parity/full_scan.rs");

/// Evaluates a [`CallableExpr`] into tracked [`CallableVal`]s inside one function.
#[allow(clippy::too_many_arguments)]
fn eval_callable_expr<'a>(
    ctx: &'a Ctx<'a>,
    doc: usize,
    syn: &Syntax,
    expr: &CallableExpr,
    tuple_slot: Option<usize>,
    local_vals: &HashMap<LocalKey<'a>, BTreeSet<CallableVal>>,
    local_field_vals: &HashMap<(LocalKey<'a>, String), BTreeSet<CallableVal>>,
    closure_by_at: &HashMap<Pos, usize>,
    passthrough_params: &HashMap<usize, usize>,
    depth: usize,
) -> BTreeSet<CallableVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    let rec = |e, s| {
        eval_callable_expr(
            ctx,
            doc,
            syn,
            e,
            s,
            local_vals,
            local_field_vals,
            closure_by_at,
            passthrough_params,
            depth + 1,
        )
    };
    if let Some(slot) = tuple_slot {
        return match expr {
            CallableExpr::Tuple(elems) => elems.get(slot).map(|e| rec(e, None)).unwrap_or_default(),
            CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, Some(slot))).collect(),
            CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
                .and_then(|lsym| local_field_vals.get(&(lsym, slot.to_string())))
                .cloned()
                .unwrap_or_default(),
            CallableExpr::Call { at, args } => {
                passthrough_call_arg(ctx, doc, syn, *at, &|f| passthrough_params.get(&f).copied())
                    .and_then(|p_arg| args.get(p_arg))
                    .map(|a| rec(a, Some(slot)))
                    .unwrap_or_default()
            }
            CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
                rec(recv, Some(slot))
            }
            _ => BTreeSet::new(),
        };
    }
    match expr {
        CallableExpr::Local(pos) => {
            if is_fn_ref(ctx, doc, *pos) {
                return BTreeSet::from([CallableVal::FnRef(*pos)]);
            }
            if let Some(lsym) = local_key_at(ctx, doc, *pos) {
                return local_vals.get(&lsym).cloned().unwrap_or_default();
            }
            BTreeSet::new()
        }
        CallableExpr::Path(pos) => {
            if is_fn_ref(ctx, doc, *pos) {
                BTreeSet::from([CallableVal::FnRef(*pos)])
            } else {
                BTreeSet::new()
            }
        }
        CallableExpr::Closure(at) => closure_by_at
            .get(at)
            .copied()
            .map(|k| BTreeSet::from([CallableVal::Closure(k)]))
            .unwrap_or_default(),
        CallableExpr::Call { at, args } => {
            passthrough_call_arg(ctx, doc, syn, *at, &|f| passthrough_params.get(&f).copied())
                .and_then(|p_arg| args.get(p_arg))
                .map(|a| rec(a, None))
                .unwrap_or_default()
        }
        CallableExpr::MethodCall { recv, name, .. } if is_passthrough_method(name) => {
            rec(recv, None)
        }
        CallableExpr::Field(base, field, _) => {
            if let Ok(slot) = field.parse::<usize>() {
                return rec(base, Some(slot));
            }
            match &**base {
                CallableExpr::Local(pos) => local_key_at(ctx, doc, *pos)
                    .and_then(|lsym| local_field_vals.get(&(lsym, field.clone())))
                    .cloned()
                    .unwrap_or_default(),
                CallableExpr::Struct(fields) => fields
                    .iter()
                    .find(|(n, _)| n == field)
                    .map(|(_, v)| rec(v, None))
                    .unwrap_or_default(),
                _ => BTreeSet::new(),
            }
        }
        CallableExpr::Index(base) => rec(base, None),
        CallableExpr::AnyOf(opts) => opts.iter().flat_map(|o| rec(o, None)).collect(),
        CallableExpr::MethodCall { .. }
        | CallableExpr::Struct(_)
        | CallableExpr::Tuple(_)
        | CallableExpr::Other => BTreeSet::new(),
    }
}

/// Evaluates a returned [`CallableExpr`] deeply (unwrapping `Tuple`, `Ok`, `Some`, `Box::new`,
/// etc.) into all [`CallableVal`]s contained in the returned value.
#[allow(clippy::too_many_arguments)]
fn eval_returned_callable_expr<'a>(
    ctx: &'a Ctx<'a>,
    doc: usize,
    syn: &Syntax,
    expr: &CallableExpr,
    local_vals: &HashMap<LocalKey<'a>, BTreeSet<CallableVal>>,
    local_field_vals: &HashMap<(LocalKey<'a>, String), BTreeSet<CallableVal>>,
    closure_by_at: &HashMap<Pos, usize>,
    passthrough_params: &HashMap<usize, usize>,
    depth: usize,
) -> BTreeSet<CallableVal> {
    if depth > 12 {
        return BTreeSet::new();
    }
    match expr {
        CallableExpr::Tuple(elems) => {
            let mut out = BTreeSet::new();
            for e in elems {
                out.extend(eval_returned_callable_expr(
                    ctx,
                    doc,
                    syn,
                    e,
                    local_vals,
                    local_field_vals,
                    closure_by_at,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        CallableExpr::Call { at, args } => {
            if let Some(p_arg) =
                passthrough_call_arg(ctx, doc, syn, *at, &|f| passthrough_params.get(&f).copied())
                && let Some(a) = args.get(p_arg)
            {
                return eval_returned_callable_expr(
                    ctx,
                    doc,
                    syn,
                    a,
                    local_vals,
                    local_field_vals,
                    closure_by_at,
                    passthrough_params,
                    depth + 1,
                );
            }
            BTreeSet::new()
        }
        CallableExpr::AnyOf(opts) => {
            let mut out = BTreeSet::new();
            for o in opts {
                out.extend(eval_returned_callable_expr(
                    ctx,
                    doc,
                    syn,
                    o,
                    local_vals,
                    local_field_vals,
                    closure_by_at,
                    passthrough_params,
                    depth + 1,
                ));
            }
            out
        }
        _ => eval_callable_expr(
            ctx,
            doc,
            syn,
            expr,
            None,
            local_vals,
            local_field_vals,
            closure_by_at,
            passthrough_params,
            depth + 1,
        ),
    }
}

#[derive(Default)]
struct DocumentEvidence {
    facts_visited: usize,
    active_refs: HashSet<Pos>,
    spawn_refs: HashSet<Pos>,
    inferred_refs: HashMap<Pos, String>,
    closures: Vec<(usize, Range, ClosureExecution)>,
    hof_fn_args: HashSet<(usize, usize, usize)>,
}

/// Runs per-function execution evidence analysis for one document.
fn analyze_document(
    ctx: &Ctx<'_>,
    members: &HashSet<&str>,
    doc: usize,
    impls: &crate::TraitImpls<'_>,
    found: &adapters::Found,
    ws: &WorkspaceParamSummary<'_>,
    doc_facts: &DocumentFacts<'_>,
) -> DocumentEvidence {
    let mut evidence = DocumentEvidence::default();
    let Some(syn) = ctx.syntax[doc].as_ref() else {
        return evidence;
    };
    let d = &ctx.ix.documents[doc];
    let empty = FnFacts::default();
    let discarded_lazy = &doc_facts.discarded_lazy;
    for &from in &ctx.per_doc[doc] {
        let range = ctx.defs[from].range;
        let facts = doc_facts.by_fn.get(&from).unwrap_or(&empty);
        let closures = &facts.closures;
        let macro_closures = &facts.macro_closures;
        evidence.facts_visited += closures.len() + macro_closures.len();
        let closure_by_at: HashMap<Pos, usize> = closures
            .iter()
            .enumerate()
            .map(|(k, cl)| (cl.at, k))
            .collect();

        // 1. Local callable value propagation within `from`.
        let mut local_vals: HashMap<LocalKey<'_>, BTreeSet<CallableVal>> = HashMap::new();
        let mut local_field_vals: HashMap<(LocalKey<'_>, String), BTreeSet<CallableVal>> =
            HashMap::new();

        for _ in 0..16 {
            let mut changed = false;
            for b in facts.binds.iter().chain(&facts.receiver_binds) {
                evidence.facts_visited += 1;
                match &b.pat {
                    BindPat::Single(p) => {
                        let Some(lsym) = local_key_at(ctx, doc, *p) else {
                            continue;
                        };
                        // Record struct literal fields directly on `(lsym, field)`.
                        if let CallableExpr::Struct(fields) = &b.init {
                            for (fname, fexpr) in fields {
                                let vals = eval_callable_expr(
                                    ctx,
                                    doc,
                                    syn,
                                    fexpr,
                                    None,
                                    &local_vals,
                                    &local_field_vals,
                                    &closure_by_at,
                                    &ws.passthrough_params,
                                    0,
                                );
                                if !vals.is_empty() {
                                    let entry = local_field_vals
                                        .entry((lsym.clone(), fname.clone()))
                                        .or_default();
                                    for v in vals {
                                        changed |= entry.insert(v);
                                    }
                                }
                            }
                        } else {
                            let mut tuples = Vec::new();
                            collect_tuple_branches(&b.init, &mut tuples);
                            if !tuples.is_empty() {
                                for elems in tuples {
                                    for (idx, elem) in elems.iter().enumerate() {
                                        let vals = eval_callable_expr(
                                            ctx,
                                            doc,
                                            syn,
                                            elem,
                                            None,
                                            &local_vals,
                                            &local_field_vals,
                                            &closure_by_at,
                                            &ws.passthrough_params,
                                            0,
                                        );
                                        if !vals.is_empty() {
                                            let entry = local_field_vals
                                                .entry((lsym.clone(), idx.to_string()))
                                                .or_default();
                                            for v in vals {
                                                changed |= entry.insert(v);
                                            }
                                        }
                                    }
                                }
                            } else {
                                let vals = eval_callable_expr(
                                    ctx,
                                    doc,
                                    syn,
                                    &b.init,
                                    None,
                                    &local_vals,
                                    &local_field_vals,
                                    &closure_by_at,
                                    &ws.passthrough_params,
                                    0,
                                );
                                if !vals.is_empty() {
                                    let entry = local_vals.entry(lsym).or_default();
                                    for v in vals {
                                        changed |= entry.insert(v);
                                    }
                                }
                            }
                        }
                    }
                    BindPat::Tuple(elems) => {
                        for (slot, opt_p) in elems.iter().enumerate() {
                            let Some(p) = opt_p else { continue };
                            if !range.contains(*p) || ctx.enclosing(doc, *p) != Some(from) {
                                continue;
                            }
                            let Some(lsym) = local_key_at(ctx, doc, *p) else {
                                continue;
                            };
                            let vals = eval_callable_expr(
                                ctx,
                                doc,
                                syn,
                                &b.init,
                                Some(slot),
                                &local_vals,
                                &local_field_vals,
                                &closure_by_at,
                                &ws.passthrough_params,
                                0,
                            );
                            if !vals.is_empty() {
                                let entry = local_vals.entry(lsym).or_default();
                                for v in vals {
                                    changed |= entry.insert(v);
                                }
                            }
                        }
                    }
                    BindPat::Destructure(_) => {}
                }
            }
            for fa in &facts.field_assigns {
                evidence.facts_visited += 1;
                let Some(lsym) = local_key_at(ctx, doc, fa.base_at) else {
                    continue;
                };
                let vals = eval_callable_expr(
                    ctx,
                    doc,
                    syn,
                    &fa.value,
                    None,
                    &local_vals,
                    &local_field_vals,
                    &closure_by_at,
                    &ws.passthrough_params,
                    0,
                );
                if !vals.is_empty() {
                    let entry = local_field_vals
                        .entry((lsym, fa.field.clone()))
                        .or_default();
                    for v in vals {
                        changed |= entry.insert(v);
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // 2. Top-down activation fixed point for closures and callable values inside `from`.
        #[derive(Default)]
        struct ActState {
            active_closures: HashSet<usize>,
            spawned_closures: HashSet<usize>,
            inferred_closures: HashMap<usize, String>,
            active_macro_closures: HashSet<usize>,
            spawned_macro_closures: HashSet<usize>,
            inferred_macro_closures: HashMap<usize, String>,
            active_fn_refs: HashSet<Pos>,
            spawned_fn_refs: HashSet<Pos>,
            inferred_fn_refs: HashMap<Pos, String>,
        }
        let mut st = ActState::default();

        let is_live = |pos: Pos, st: &ActState| -> bool {
            closures.iter().enumerate().all(|(k, cl)| {
                !cl.body.contains(pos)
                    || st.active_closures.contains(&k)
                    || st.inferred_closures.contains_key(&k)
            }) && macro_closures.iter().enumerate().all(|(k, mc)| {
                !mc.range.contains(pos)
                    || st.active_macro_closures.contains(&k)
                    || st.inferred_macro_closures.contains_key(&k)
            })
        };
        let inferred_ctx = |pos: Pos, st: &ActState| -> Option<String> {
            closures
                .iter()
                .enumerate()
                .rfind(|(k, cl)| cl.body.contains(pos) && !st.active_closures.contains(k))
                .and_then(|(k, _)| st.inferred_closures.get(&k).cloned())
                .or_else(|| {
                    macro_closures
                        .iter()
                        .enumerate()
                        .rfind(|(k, mc)| {
                            mc.range.contains(pos) && !st.active_macro_closures.contains(k)
                        })
                        .and_then(|(k, _)| st.inferred_macro_closures.get(&k).cloned())
                })
        };
        let is_spawn_ctx = |pos: Pos, st: &ActState| -> bool {
            found.spawn[doc].iter().any(|r| r.contains(pos))
                || closures
                    .iter()
                    .enumerate()
                    .any(|(k, cl)| cl.body.contains(pos) && st.spawned_closures.contains(&k))
                || macro_closures
                    .iter()
                    .enumerate()
                    .any(|(k, mc)| mc.range.contains(pos) && st.spawned_macro_closures.contains(&k))
        };

        let call_start = syn.calls.partition_point(|c| c.at < range.start);
        let ca_start = syn
            .callable
            .call_args
            .partition_point(|c| c.at < range.start);

        fn apply_callable_vals(
            vals: BTreeSet<CallableVal>,
            spawned: bool,
            inferred_via: Option<&str>,
            st: &mut ActState,
            changed: &mut bool,
        ) {
            for v in vals {
                if let Some(via) = inferred_via {
                    match v {
                        CallableVal::FnRef(pos) => {
                            if let std::collections::hash_map::Entry::Vacant(e) =
                                st.inferred_fn_refs.entry(pos)
                            {
                                e.insert(via.to_string());
                                *changed = true;
                            }
                        }
                        CallableVal::Closure(k) => {
                            if let std::collections::hash_map::Entry::Vacant(e) =
                                st.inferred_closures.entry(k)
                            {
                                e.insert(via.to_string());
                                *changed = true;
                            }
                        }
                    }
                } else {
                    match v {
                        CallableVal::FnRef(pos) => {
                            *changed |= st.active_fn_refs.insert(pos);
                            if spawned {
                                *changed |= st.spawned_fn_refs.insert(pos);
                            }
                        }
                        CallableVal::Closure(k) => {
                            *changed |= st.active_closures.insert(k);
                            if spawned {
                                *changed |= st.spawned_closures.insert(k);
                            }
                        }
                    }
                }
            }
        }

        for _ in 0..32 {
            let mut changed = false;

            // 2a. Local variable direct calls (`f()`), including calls inside macro invocations
            // (`vec![row_val_style(...)]`).
            for c in syn.calls[call_start..]
                .iter()
                .take_while(|c| range.contains(c.at))
            {
                if ctx.enclosing(doc, c.at) != Some(from) || !is_live(c.at, &st) {
                    continue;
                }
                if !c.method
                    && c.qual.is_none()
                    && ctx.symbol_at(doc, c.at).is_none()
                    && let Some(lsym) = local_key_at(ctx, doc, c.at)
                    && let Some(vals) = local_vals.get(&lsym)
                {
                    let sp = is_spawn_ctx(c.at, &st);
                    let inf = inferred_ctx(c.at, &st);
                    apply_callable_vals(vals.clone(), sp, inf.as_deref(), &mut st, &mut changed);
                }
            }
            for &at in &facts.local_calls {
                if !is_live(at, &st) {
                    continue;
                }
                if ctx.symbol_at(doc, at).is_none()
                    && let Some(lsym) = local_key_at(ctx, doc, at)
                    && let Some(vals) = local_vals.get(&lsym)
                {
                    let sp = is_spawn_ctx(at, &st);
                    let inf = inferred_ctx(at, &st);
                    apply_callable_vals(vals.clone(), sp, inf.as_deref(), &mut st, &mut changed);
                }
            }

            // 2b. Indirect calls (`(|| body())()`, `black_box(f)()`, `(*f)()`, `(s.cb)()`).
            for ic in &facts.indirect_calls {
                evidence.facts_visited += 1;
                if !is_live(ic.at, &st) {
                    continue;
                }
                let vals = eval_callable_expr(
                    ctx,
                    doc,
                    syn,
                    &ic.callee,
                    None,
                    &local_vals,
                    &local_field_vals,
                    &closure_by_at,
                    &ws.passthrough_params,
                    0,
                );
                let sp = is_spawn_ctx(ic.at, &st);
                let inf = inferred_ctx(ic.at, &st);
                apply_callable_vals(vals, sp, inf.as_deref(), &mut st, &mut changed);
            }

            // 2c. Explicit `Fn`/`FnMut`/`FnOnce` calls, external receiver methods, and executing
            // API / workspace / spawn calls.
            for ca in syn.callable.call_args[ca_start..]
                .iter()
                .take_while(|c| range.contains(c.at))
            {
                if ctx.enclosing(doc, ca.at) != Some(from) || !is_live(ca.at, &st) {
                    continue;
                }
                let base_spawn = is_spawn_ctx(ca.at, &st);
                let base_inf = inferred_ctx(ca.at, &st);
                if ca.method
                    && let Some(recv) = &ca.recv
                {
                    let confirmed_recv = call_at(syn, ca.at).is_some_and(|c| {
                        matches!(c.name.as_str(), "call" | "call_mut" | "call_once")
                    });
                    let inferred_recv = if confirmed_recv {
                        None
                    } else {
                        ctx.symbol_at(doc, ca.at)
                            .filter(|raw| {
                                ctx.resolve(raw, doc, ca.at).is_none()
                                    && !ctx.ix.is_trait_method(raw)
                            })
                            .and_then(|raw| external_inferred_callback_via(raw, members))
                    };
                    if confirmed_recv || inferred_recv.is_some() {
                        let vals = eval_callable_expr(
                            ctx,
                            doc,
                            syn,
                            recv,
                            None,
                            &local_vals,
                            &local_field_vals,
                            &closure_by_at,
                            &ws.passthrough_params,
                            0,
                        );
                        let via = inferred_recv.as_deref().or(base_inf.as_deref());
                        apply_callable_vals(vals, base_spawn, via, &mut st, &mut changed);
                    }
                }
                for (arg_idx, arg_expr) in &ca.args {
                    let arg_exec = call_executes_arg(
                        ctx,
                        doc,
                        syn,
                        found,
                        ws,
                        discarded_lazy,
                        ca,
                        *arg_idx,
                        Some(members),
                    );
                    let confirmed = matches!(arg_exec, ArgExec::Confirmed { .. });
                    let (arg_spawn, arg_inf) = match arg_exec {
                        ArgExec::None if ws.local_exec_args.contains(&(doc, ca.at, *arg_idx)) => {
                            (false, None)
                        }
                        ArgExec::None => continue,
                        ArgExec::Confirmed { spawn } => (spawn, None),
                        ArgExec::Inferred(via) => (false, Some(via)),
                    };
                    let vals = eval_callable_expr(
                        ctx,
                        doc,
                        syn,
                        arg_expr,
                        None,
                        &local_vals,
                        &local_field_vals,
                        &closure_by_at,
                        &ws.passthrough_params,
                        0,
                    );
                    if confirmed
                        && let Some(hof) = ctx
                            .symbol_at(doc, ca.at)
                            .and_then(|raw| ctx.resolve(raw, doc, ca.at))
                    {
                        for val in &vals {
                            if let CallableVal::FnRef(pos) = *val
                                && let Some(target) = ctx
                                    .symbol_at(doc, pos)
                                    .and_then(|raw| ctx.resolve(raw, doc, pos))
                            {
                                evidence.hof_fn_args.insert((from, hof, target));
                            }
                        }
                    }
                    let via = arg_inf.as_deref().or(base_inf.as_deref());
                    // Mark `spawn_refs` only for direct spawn calls or already-spawned
                    // contexts so we preserve `adapters::spawn_wrappers` boundaries cleanly.
                    let sp = base_spawn || arg_spawn || is_direct_spawn_call(ctx, doc, ca.at);
                    apply_callable_vals(vals, sp, via, &mut st, &mut changed);
                }
            }

            // 2d. Closures inside macro invocations.
            for (k, mc) in macro_closures.iter().enumerate() {
                evidence.facts_visited += 1;
                if st.active_macro_closures.contains(&k) {
                    continue;
                }
                // Check enclosing AST closures (and strictly enclosing macro closures).
                let outer_live = closures.iter().enumerate().all(|(ci, cl)| {
                    !cl.body.contains(mc.range.start)
                        || st.active_closures.contains(&ci)
                        || st.inferred_closures.contains_key(&ci)
                }) && macro_closures.iter().enumerate().all(|(mk, omc)| {
                    mk == k
                        || !(omc.range.start <= mc.range.start && mc.range.end <= omc.range.end)
                        || st.active_macro_closures.contains(&mk)
                        || st.inferred_macro_closures.contains_key(&mk)
                });
                if !outer_live {
                    continue;
                }
                let outer_inf = inferred_ctx(mc.range.start, &st);
                let (exec, sp) = if mc.immediately_called {
                    (true, false)
                } else if let Some(callee_at) = mc.arg_of {
                    macro_callee_executes(ctx, doc, callee_at, impls, ws)
                } else {
                    (false, false)
                };
                if exec {
                    if let Some(via) = outer_inf {
                        if let std::collections::hash_map::Entry::Vacant(e) =
                            st.inferred_macro_closures.entry(k)
                        {
                            e.insert(via);
                            changed = true;
                        }
                    } else {
                        changed |= st.active_macro_closures.insert(k);
                        if sp || is_spawn_ctx(mc.range.start, &st) {
                            changed |= st.spawned_macro_closures.insert(k);
                        }
                    }
                }
            }

            // 2e. Callback function refs passed to executing calls inside macros.
            for &&(callee_at, arg_pos) in &facts.macro_callbacks {
                evidence.facts_visited += 1;
                if !is_live(callee_at, &st) {
                    continue;
                }
                let (exec, sp) = macro_callee_executes(ctx, doc, callee_at, impls, ws);
                if exec {
                    let sp = sp || is_spawn_ctx(callee_at, &st);
                    let inf = inferred_ctx(callee_at, &st);
                    if let Some(lsym) = local_key_at(ctx, doc, arg_pos)
                        && let Some(vals) = local_vals.get(&lsym)
                    {
                        apply_callable_vals(
                            vals.clone(),
                            sp,
                            inf.as_deref(),
                            &mut st,
                            &mut changed,
                        );
                    } else if is_fn_ref(ctx, doc, arg_pos) {
                        apply_callable_vals(
                            BTreeSet::from([CallableVal::FnRef(arg_pos)]),
                            sp,
                            inf.as_deref(),
                            &mut st,
                            &mut changed,
                        );
                    }
                }
            }

            // 2f. Returned callables when `from`'s return value is executed by callers.
            if ws.return_executed_fns.contains(&from) {
                for (ret_at, ret_expr) in &facts.returns {
                    evidence.facts_visited += 1;
                    if !is_live(*ret_at, &st) {
                        continue;
                    }
                    let vals = eval_returned_callable_expr(
                        ctx,
                        doc,
                        syn,
                        ret_expr,
                        &local_vals,
                        &local_field_vals,
                        &closure_by_at,
                        &ws.passthrough_params,
                        0,
                    );
                    let sp = is_spawn_ctx(*ret_at, &st);
                    let inf = inferred_ctx(*ret_at, &st);
                    apply_callable_vals(vals, sp, inf.as_deref(), &mut st, &mut changed);
                }
            }

            // 2g. Struct field writes / assignments to fields executed elsewhere in the workspace.
            if !ws.executed_fields.is_empty() {
                for &(fsym, at, value) in &facts.field_writes {
                    evidence.facts_visited += 1;
                    if !is_live(at, &st) {
                        continue;
                    }
                    if ws.executed_fields.contains(fsym) {
                        let vals = eval_callable_expr(
                            ctx,
                            doc,
                            syn,
                            value,
                            None,
                            &local_vals,
                            &local_field_vals,
                            &closure_by_at,
                            &ws.passthrough_params,
                            0,
                        );
                        let sp = is_spawn_ctx(at, &st);
                        let inf = inferred_ctx(at, &st);
                        apply_callable_vals(vals, sp, inf.as_deref(), &mut st, &mut changed);
                    }
                }
            }

            if !changed {
                break;
            }
        }

        // Track closures passed to discarded adapters even inside dormant bodies.
        let mut discarded_closures = HashSet::new();
        for ca in syn.callable.call_args[ca_start..]
            .iter()
            .take_while(|c| range.contains(c.at))
            .filter(|ca| discarded_lazy.contains(&ca.at) && ctx.enclosing(doc, ca.at) == Some(from))
        {
            for (_, arg) in &ca.args {
                let vals = eval_callable_expr(
                    ctx,
                    doc,
                    syn,
                    arg,
                    None,
                    &local_vals,
                    &local_field_vals,
                    &closure_by_at,
                    &ws.passthrough_params,
                    0,
                );
                discarded_closures.extend(vals.into_iter().filter_map(|val| match val {
                    CallableVal::Closure(k) => Some(k),
                    CallableVal::FnRef(_) => None,
                }));
            }
        }

        // Like is_live and inferred_ctx, skip active closures and consider enclosing ones.
        let closures = closures.iter().enumerate().map(|(k, cl)| {
            (
                cl.range,
                st.active_closures.contains(&k),
                st.inferred_closures.contains_key(&k),
                discarded_closures.contains(&k),
            )
        });
        let macro_closures = macro_closures.iter().enumerate().map(|(k, cl)| {
            (
                cl.range,
                st.active_macro_closures.contains(&k),
                st.inferred_macro_closures.contains_key(&k),
                false,
            )
        });
        for (range, active, inferred, discarded) in closures.chain(macro_closures) {
            if !active {
                let execution = if inferred {
                    ClosureExecution::Inferred
                } else if discarded {
                    ClosureExecution::Discarded
                } else {
                    ClosureExecution::Dormant
                };
                evidence.closures.push((from, range, execution));
            }
        }

        // 3. Record all executed references inside `from`.
        let ref_start = d.refs.partition_point(|r| r.at < range.start);
        for r in d.refs[ref_start..]
            .iter()
            .take_while(|r| range.contains(r.at))
        {
            if ctx.enclosing(doc, r.at) != Some(from) || !is_live(r.at, &st) {
                continue;
            }
            let is_direct_head = is_direct_call_head(syn, r.at, &r.symbol);
            let ctx_via = inferred_ctx(r.at, &st);
            let confirmed_fn = is_direct_head || st.active_fn_refs.contains(&r.at);
            if confirmed_fn && ctx_via.is_none() {
                evidence.active_refs.insert(r.at);
                if st.spawned_fn_refs.contains(&r.at) || is_spawn_ctx(r.at, &st) {
                    evidence.spawn_refs.insert(r.at);
                }
            } else if let Some(via) = if confirmed_fn {
                ctx_via
            } else {
                ctx_via.or_else(|| st.inferred_fn_refs.get(&r.at).cloned())
            } {
                evidence.active_refs.insert(r.at);
                evidence.inferred_refs.insert(r.at, via);
            }
        }
    }

    evidence
}

#[cfg(test)]
#[path = "../tests/parity/rounds.rs"]
mod rounds;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_contracts_apply_to_the_registered_argument() {
        let input = "rust-analyzer cargo cpal 0.18.2 traits/DeviceTrait#build_input_stream().";
        assert!(dependency_callback("cpal", input, 1));
        assert!(dependency_callback("cpal", input, 2));
        assert!(!dependency_callback("cpal", input, 0));
        assert!(!dependency_callback(
            "external",
            "rust-analyzer cargo external 0.1.0 register().",
            0
        ));
    }

    #[test]
    fn sig_param_detects_callables_and_rejects_generic_value_sinks() {
        assert!(!sig_param_is_callable(
            "pub const fn black_box<T>(dummy: T) -> T",
            false,
            0
        ));
        assert!(!sig_param_is_callable("pub fn drop<T>(_x: T)", false, 0));
        assert!(!sig_param_is_callable(
            "pub fn push(&mut self, value: T)",
            true,
            0
        ));
        assert!(!sig_param_is_callable(
            "pub fn new(x: T) -> Box<T>",
            false,
            0
        ));

        assert!(sig_param_is_callable(
            "fn any<F>(&mut self, f: F) -> bool where Self: Sized, F: FnMut(Self::Item) -> bool",
            true,
            0
        ));
        assert!(sig_param_is_callable(
            "pub fn map<U, F>(self, f: F) -> Option<U> where F: FnOnce(T) -> U",
            true,
            0
        ));
        assert!(sig_param_is_callable(
            "pub fn draw<F>(&mut self, f: F) -> io::Result<CompletedFrame<'_>> where F: FnOnce(&mut Frame)",
            true,
            0
        ));
        assert!(sig_param_is_callable(
            "pub fn new<F, I, S, B>(factory: F) -> Self where F: Fn() -> I + Send + Clone + 'static",
            false,
            0
        ));
        assert!(sig_param_is_callable(
            "pub fn configure<F>(self, f: F) -> Self where F: FnOnce(&mut ServiceConfig)",
            true,
            0
        ));
        assert!(sig_param_is_callable(
            "fn build_input_stream<T, D, E>(&self, config: &StreamConfig, data_callback: D, error_callback: E, timeout: Option<Duration>) -> Result<Self::Stream, BuildStreamError> where D: FnMut(&[T], &InputCallbackInfo) + Send + 'static, E: FnMut(StreamError) + Send + 'static",
            true,
            1
        ));
        assert!(sig_param_is_callable(
            "fn build_input_stream<T, D, E>(&self, config: &StreamConfig, data_callback: D, error_callback: E, timeout: Option<Duration>) -> Result<Self::Stream, BuildStreamError> where D: FnMut(&[T], &InputCallbackInfo) + Send + 'static, E: FnMut(StreamError) + Send + 'static",
            true,
            2
        ));
        assert!(!sig_param_is_callable(
            "fn build_input_stream<T, D, E>(&self, config: &StreamConfig, data_callback: D, error_callback: E, timeout: Option<Duration>) -> Result<Self::Stream, BuildStreamError> where D: FnMut(&[T], &InputCallbackInfo) + Send + 'static, E: FnMut(StreamError) + Send + 'static",
            true,
            0
        ));
        assert!(sig_param_is_callable(
            "pub unsafe fn EnumWindows(lpenumfunc: WNDENUMPROC, lparam: LPARAM) -> Result<()>",
            false,
            0
        ));
        assert!(sig_param_is_callable(
            "pub fn set_hook(hook: Box<dyn for<'a, 'b> Fn(&'a PanicHookInfo<'b>) + Sync + Send + 'static>)",
            false,
            0
        ));
        assert!(sig_param_is_callable(
            "pub fn spawn<F, T>(f: F) -> JoinHandle<T> where F: FnOnce() -> T + Send + 'static",
            false,
            0
        ));
    }

    #[test]
    fn rayon_core_scip_symbols_are_recognized_for_spawn_and_scope() {
        for raw in [
            "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn().",
            "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn_fifo().",
            "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`Scope<'scope>`]spawn().",
            "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`ScopeFifo<'scope>`]spawn_fifo().",
            "rust-analyzer cargo rayon 1.12.0 spawn/spawn().",
        ] {
            let sym = Symbol::parse(raw).expect("symbol");
            assert!(
                is_direct_spawn_symbol(raw, &sym, Some(0)),
                "expected direct spawn for {raw}"
            );
        }

        for raw in [
            "rust-analyzer cargo rayon-core 1.13.0 join/join().",
            "rust-analyzer cargo rayon 1.12.0 join/join().",
        ] {
            let sym = Symbol::parse(raw).expect("symbol");
            assert!(is_direct_spawn_symbol(raw, &sym, Some(0)), "{raw} arg 0");
            assert!(is_direct_spawn_symbol(raw, &sym, Some(1)), "{raw} arg 1");
            assert!(!is_direct_spawn_symbol(raw, &sym, Some(2)), "{raw} arg 2");
        }

        for raw in [
            "rust-analyzer cargo rayon-core 1.13.0 thread_pool/impl#[ThreadPoolBuilder]spawn_handler().",
            "rust-analyzer cargo other 0.1.0 join/join().",
        ] {
            let sym = Symbol::parse(raw).expect("symbol");
            assert!(
                !is_direct_spawn_symbol(raw, &sym, Some(0)),
                "did not expect direct spawn for {raw}"
            );
        }

        for name in ["scope", "scope_fifo", "in_place_scope"] {
            assert!(is_known_exec_api_name(name, false, 0), "{name} arg 0");
            assert!(!is_known_exec_api_name(name, false, 1), "{name} arg 1");
        }
    }

    #[test]
    fn rayon_core_callbacks_connect_and_unused_closure_stays_unlinked() {
        use crate::index::{Def, Document, Index, Info, Kind, Ref, Sym};
        use crate::workspace::{Package, Target, Workspace};
        use crate::{Input, config::Config};
        use atlas_model::schema::{BaseCommit, EdgeKind, Repo};

        let src = r#"fn cb_join_a() {}
fn cb_join_b() {}
fn cb_scope() {}
fn cb_scope_fifo() {}
fn cb_in_place() {}
fn cb_spawn() {}
fn cb_spawn_fifo() {}
fn cb_unused() {}

fn caller_join() {
    rayon::join(|| cb_join_a(), || cb_join_b());
}

fn caller_scope() {
    rayon::scope(|s| { s.spawn(|_| cb_scope()); });
}

fn caller_scope_fifo() {
    rayon::scope_fifo(|s| { s.spawn_fifo(|_| cb_scope_fifo()); });
}

fn caller_in_place() {
    rayon::in_place_scope(|s| { s.spawn(|_| cb_in_place()); });
}

fn caller_spawn() {
    rayon::spawn(|| cb_spawn());
}

fn caller_spawn_fifo() {
    rayon::spawn_fifo(|| cb_spawn_fifo());
}

fn caller_unused() {
    let _cl = || cb_unused();
}
"#;
        let find = |needle: &str| -> Pos {
            let off = src.find(needle).expect(needle);
            let before = &src[..off];
            let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
            let col = before.rsplit('\n').next().unwrap_or("").len() as u32;
            Pos { line, col }
        };
        let find_after = |anchor: &str, needle: &str| -> Pos {
            let start = src.find(anchor).expect(anchor);
            let rel = src[start..].find(needle).expect(needle);
            let off = start + rel;
            let before = &src[..off];
            let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
            let col = before.rsplit('\n').next().unwrap_or("").len() as u32;
            Pos { line, col }
        };

        let fn_names = [
            "cb_join_a",
            "cb_join_b",
            "cb_scope",
            "cb_scope_fifo",
            "cb_in_place",
            "cb_spawn",
            "cb_spawn_fifo",
            "cb_unused",
            "caller_join",
            "caller_scope",
            "caller_scope_fifo",
            "caller_in_place",
            "caller_spawn",
            "caller_spawn_fifo",
            "caller_unused",
        ];
        let lines: Vec<&str> = src.lines().collect();
        let mut defs = Vec::new();
        let mut symbols = HashMap::new();
        for name in fn_names {
            let sym: Sym = format!("rust-analyzer cargo demo 0.1.0 {name}().").into();
            let at = find(&format!("fn {name}("));
            let end_line = (at.line as usize..lines.len())
                .find(|&l| lines[l].ends_with('}'))
                .expect("closing brace") as u32;
            defs.push(Def {
                symbol: sym.clone(),
                at: Pos {
                    line: at.line,
                    col: at.col + 3,
                },
                range: Range {
                    start: Pos {
                        line: at.line,
                        col: 0,
                    },
                    end: Pos {
                        line: end_line,
                        col: lines[end_line as usize].len() as u32,
                    },
                },
            });
            symbols.insert(
                sym,
                Info {
                    kind: Kind::Function,
                    doc: None,
                    sig: None,
                },
            );
        }

        let find_call = |anchor: &str, needle: &str, skip: u32| -> Pos {
            let start = src.find(anchor).expect(anchor);
            let rel = src[start..].find(needle).expect(needle);
            let off = start + rel + skip as usize;
            let before = &src[..off];
            let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
            let col = before.rsplit('\n').next().unwrap_or("").len() as u32;
            Pos { line, col }
        };

        let refs = vec![
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 join/join().".into(),
                at: find_call("fn caller_join", "::join(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_join_a().".into(),
                at: find_after("fn caller_join", "cb_join_a"),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_join_b().".into(),
                at: find_after("fn caller_join", "cb_join_b"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/scope().".into(),
                at: find_call("fn caller_scope()", "::scope(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`Scope<'scope>`]spawn()."
                    .into(),
                at: find_call("fn caller_scope()", ".spawn(", 1),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_scope().".into(),
                at: find_after("fn caller_scope()", "cb_scope"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/scope_fifo().".into(),
                at: find_call("fn caller_scope_fifo", "::scope_fifo(", 2),
            },
            Ref {
                symbol:
                    "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`ScopeFifo<'scope>`]spawn_fifo()."
                        .into(),
                at: find_call("fn caller_scope_fifo", ".spawn_fifo(", 1),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_scope_fifo().".into(),
                at: find_after("fn caller_scope_fifo", "cb_scope_fifo"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/in_place_scope().".into(),
                at: find_call("fn caller_in_place", "::in_place_scope(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`Scope<'scope>`]spawn()."
                    .into(),
                at: find_call("fn caller_in_place", ".spawn(", 1),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_in_place().".into(),
                at: find_after("fn caller_in_place", "cb_in_place"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn().".into(),
                at: find_call("fn caller_spawn()", "::spawn(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_spawn().".into(),
                at: find_after("fn caller_spawn()", "cb_spawn"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn_fifo().".into(),
                at: find_call("fn caller_spawn_fifo", "::spawn_fifo(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_spawn_fifo().".into(),
                at: find_after("fn caller_spawn_fifo", "cb_spawn_fifo"),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_unused().".into(),
                at: find_after("fn caller_unused", "cb_unused"),
            },
        ];

        let mut ix = Index {
            documents: vec![Document {
                path: "demo/src/lib.rs".into(),
                defs,
                refs,
                locals: Vec::new(),
                local_occ: Vec::new(),
                local_info: HashMap::new(),
            }],
            symbols,
        };
        ix.documents[0].refs.sort_by_key(|r| r.at);

        let ws = Workspace {
            packages: vec![Package {
                name: "demo".into(),
                dir: "demo".into(),
                description: None,
                deps: Some(vec!["rayon".into(), "rayon-core".into()]),
                dev_deps: Some(Vec::new()),
                targets: vec![Target {
                    name: "demo".into(),
                    kind: vec!["lib".into()],
                    src_path: "demo/src/lib.rs".into(),
                    optional_feature: false,
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let repo = Repo {
            name: "demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        };
        let commit = BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        };
        let read = |p: &str| (p == "demo/src/lib.rs").then(|| src.to_string());
        let (atlas, _) = crate::extract(&Input {
            index: &ix,
            workspace: &ws,
            config: &Config::default(),
            repo,
            commit,
            read: &read,
        });

        let name_by_id: HashMap<&str, &str> = atlas
            .base
            .functions
            .iter()
            .map(|f| (f.id.as_str(), f.name.as_str()))
            .collect();
        let edge_kinds = |from: &str, to: &str| -> Vec<EdgeKind> {
            atlas
                .base
                .edges
                .iter()
                .filter(|e| {
                    name_by_id.get(e.from.as_str()) == Some(&from)
                        && name_by_id.get(e.to.as_str()) == Some(&to)
                })
                .map(|e| e.kind)
                .collect()
        };

        for (from, to) in [
            ("caller_join", "cb_join_a"),
            ("caller_join", "cb_join_b"),
            ("caller_scope", "cb_scope"),
            ("caller_scope_fifo", "cb_scope_fifo"),
            ("caller_in_place", "cb_in_place"),
            ("caller_spawn", "cb_spawn"),
            ("caller_spawn_fifo", "cb_spawn_fifo"),
        ] {
            assert_eq!(
                edge_kinds(from, to),
                vec![EdgeKind::Spawn],
                "expected spawn edge for {from} -> {to}"
            );
        }
        assert_eq!(
            edge_kinds("caller_unused", "cb_unused"),
            vec![],
            "unused closure must not create an edge"
        );
    }
}
