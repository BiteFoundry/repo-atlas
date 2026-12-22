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
use crate::symbol::{Symbol, package_of};
use crate::syntax::{
    BindPat, CallArgs, CallableBind, CallableExpr, CallableFieldAssign, ClosureInfo, IndirectCall,
    MacroClosure, Syntax,
};
use crate::{Ctx, PhaseTiming, trait_key};
use atlas_common::par;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

mod contracts;
mod document;
mod facts;
mod local;
mod origins;
mod params;
mod propagate;
mod seed;
mod signatures;

use contracts::*;
use document::{DocumentEvidence, analyze_document};
use facts::*;
use local::*;
use origins::*;
use params::*;
use propagate::analyze_workspace_params;
use seed::*;
pub(crate) use signatures::sig_param_is_callable;
use signatures::sig_returns_callback_factory;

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
        tests::assert_full_scan(&ws_summary, ctx, skip_doc, impls, found, &facts);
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

/// The document a callable expression is evaluated in.
#[derive(Clone, Copy)]
struct DocRef<'a> {
    ctx: &'a Ctx<'a>,
    doc: usize,
    syn: &'a Syntax,
}

#[cfg(test)]
#[path = "../tests/parity/full_scan.rs"]
mod full_scan;

#[cfg(test)]
#[path = "../tests/parity/rounds.rs"]
mod rounds;

#[cfg(test)]
mod tests;
