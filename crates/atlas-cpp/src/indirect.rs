//! Indirect edges (C2-1, docs/result-cpp2/C2-1-design.md): calls through function pointers,
//! tables, callbacks, `std::function` and `std::bind` (`dyn`, inferred), threads started with
//! `std::thread`, `std::jthread`, `std::async` and `pthread_create` (`spawn`), queues a condition
//! variable guards (`chan`), and functions handed to a function outside the repository (`call`).
//!
//! A worker collects [`Facts`] from each translation unit (`collect_children`); [`resolve`] joins
//! them over the merged functions. Synchronous callback calls follow the supplying call and named
//! record instance. Calls on unknown receivers use the field's pooled values. Arrays and
//! containers share a slot with their elements.
use crate::parse::{At, Call, Def, Scope, at_of, is_function, origin};
use atlas_model::fx::{FxBuild, FxHashMap, FxHashSet, FxIndexSet};
use atlas_model::schema::{Command, EdgeKind};
use clang::source::{Location, SourceLocation};
use clang::{Entity, EntityKind, EntityVisitResult, Type, TypeKind};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::BuildHasher;
use std::path::PathBuf;

mod bindings;
mod calls;
mod channels;
mod containers;
mod decls;
mod dispatch;
mod external;
mod facts;
mod flows;
mod index;
mod operators;
mod sites;
#[cfg(test)]
pub(crate) mod tests;
mod values;
mod walk;

use bindings::*;
use calls::*;
use channels::channels;
pub use facts::*;
use flows::*;
use index::Index;
use operators::*;
pub(crate) use operators::{binop, binop_kids, call_parts, tokens, unop_kids, with_file};
use sites::site_edges;

fn usr_of(e: &Entity) -> String {
    e.get_usr().map(|u| u.0).unwrap_or_default()
}

/// A parameter's slot: its function's USR and position (a declaration's and a definition's
/// parameters are the same slot).
fn param_key(p: &Entity) -> Option<String> {
    let f = p.get_semantic_parent()?;
    // a function template has no arguments to list: its parameters are its children
    let params = f.get_arguments().unwrap_or_else(|| {
        f.get_children()
            .into_iter()
            .filter(|k| k.get_kind() == EntityKind::ParmDecl)
            .collect()
    });
    let i = params.iter().position(|a| a == p)?;
    let usr = origin(f).get_usr()?.0;
    Some(format!("p:{usr}#{i}"))
}

fn dedup<T: Ord>(v: &mut Vec<T>) {
    v.sort();
    v.dedup();
}

// ---------------------------------------------------------------------------------------------
// resolving, over the merged functions

/// The merged functions, as `assemble` has them.
pub struct Graph<'a> {
    /// per function: USR, file, start line, target
    pub defs: Vec<(&'a str, &'a str, u32, usize)>,
    /// per function: unit indices that define it
    pub def_units: Vec<&'a [usize]>,
    /// per unit: its target
    pub unit_targets: &'a [Option<usize>],
    /// per target: the targets it links (CMake)
    pub linked: &'a [BTreeSet<usize>],
    /// virtual method → the methods overriding it, directly or through others, sorted
    /// (`direct::descendants`)
    pub bases: &'a FxHashMap<&'a str, Vec<&'a str>>,
    /// per unit: whether it belongs to tests (excluded from production resolution)
    pub test_units: &'a [bool],
}

/// An edge to add, after the direct ones.
pub struct Found {
    pub from: usize,
    pub to: usize,
    pub kind: EdgeKind,
    pub via: Option<String>,
    pub inferred: bool,
    pub at: Option<At>,
}

/// A spawned function whose loop waits on a sleep: an internal trigger command.
pub struct Timer {
    pub root: usize,
    pub period: Option<u64>,
    /// `file:line` of the thread start
    pub reg: String,
}

pub struct Resolved {
    pub edges: Vec<Found>,
    /// every unit's sites through every unit's values, with tests: tests' entries (C-1)
    pub test_edges: Vec<Found>,
    pub timers: Vec<Timer>,
    /// count of indirect call sites with zero resolved targets per merged function index
    pub unresolved_by_owner: HashMap<usize, u32>,
    pub report: Report,
}

pub fn resolve(tus: &[crate::parse::Tu], g: &Graph) -> Resolved {
    // production's sites through production's values (C-1)
    let prod: Vec<bool> = (0..tus.len())
        .map(|u| !g.test_units.get(u).copied().unwrap_or(false))
        .collect();
    let tests = prod.contains(&false);
    let ix = Index::new(g, prod);
    let ctors = thread_ctors(tus);
    if !tests {
        return finish(tus, &ix, flowed(tus, &ix, &ctors), &ctors);
    }
    // the tests' values beside production's, on the same lookups; then each pass's sites, which
    // take all the machine's threads, one pass after the other
    let all = ix.with_reads(vec![true; tus.len()]);
    let (test, prod) =
        atlas_common::par::both(|| flowed(tus, &all, &ctors), || flowed(tus, &ix, &ctors));
    let test_edges = test_edges(tus, &all, test, &ctors);
    let mut r = finish(tus, &ix, prod, &ctors);
    r.test_edges = test_edges;
    r
}

/// The tests' pass: only its edges are read, so nothing is counted or listed.
fn test_edges(
    tus: &[crate::parse::Tu],
    ix: &Index,
    mut flowed: Flowed,
    ctors: &FxHashSet<&str>,
) -> Vec<Found> {
    let mut edges = site_edges(tus, ix, &mut flowed.held, ctors, None).0;
    flowed.laps.lap("sites");
    edges.extend(flowed.channels.0);
    edges
}

/// The part of a pass that runs on one thread.
struct Flowed {
    held: Slots,
    next: Next,
    /// the channels' edges and how many channels
    channels: (Vec<Found>, usize),
    laps: crate::Laps,
}

fn flowed(tus: &[crate::parse::Tu], ix: &Index, ctors: &FxHashSet<&str>) -> Flowed {
    let mut laps = crate::Laps::new("indirect");
    // 1. slots: functions go in, slots flow into slots, to a fixed point
    let (mut held, mut next) = flows(tus, ix);
    laps.lap("flows");
    let work = (held.keys().filter(|k| next.contains_key(*k)).cloned()).collect();
    fixpoint(&mut held, &next, work);
    bind_args((tus, ctors), ix, &mut held, &mut next);
    laps.lap("fixpoint");
    let channels = channels(tus, ix);
    laps.lap("channels");
    Flowed {
        held,
        next,
        channels,
        laps,
    }
}

fn finish(
    tus: &[crate::parse::Tu],
    ix: &Index,
    flowed: Flowed,
    ctors: &FxHashSet<&str>,
) -> Resolved {
    let Flowed {
        mut held,
        next,
        channels: (chan, channels),
        mut laps,
    } = flowed;
    let mut report = Report::default();
    // the slots a leaf lambda reaches: a call through them has nothing to draw
    let (mut leafy, mut work) = (FxHashSet::default(), vec![LEAF]);
    while let Some(k) = work.pop() {
        for t in next.get(k).into_iter().flatten() {
            if leafy.insert(t.as_str()) {
                work.push(t);
            }
        }
    }

    // 2. sites, each once, in function and source order
    let (mut edges, timers, mut unresolved_at, unresolved_by_owner) =
        site_edges(tus, ix, &mut held, ctors, Some((&leafy, &mut report)));
    // 17-2: a set beside the list, which keeps its order
    let mut listed: FxHashSet<&str> = unresolved_at.iter().map(String::as_str).collect();
    let outside: Vec<&String> = (ix.units(tus).flat_map(|(_, tu)| &tu.indirect.outside))
        .filter(|o| listed.insert(o))
        .collect();
    report.unresolved += outside.len();
    unresolved_at.extend(outside.into_iter().cloned());
    report.timers = timers.len();

    laps.lap("sites");
    // 3. channels
    report.channels = channels;
    edges.extend(chan);
    report.unresolved_at = unresolved_at.into_iter().take(KEPT).collect();
    report.inline_timers.sort();
    report.inline_timers.dedup();
    Resolved {
        edges,
        test_edges: Vec::new(),
        timers,
        unresolved_by_owner,
        report,
    }
}

/// The internal trigger commands of spawned periodic functions (Rust's `TIMER`).
/// `summary` gives a function's summary by its index; `graph` whether it stays in the graph (test
/// code leaves it, C2-2).
pub fn commands(
    timers: &[Timer],
    ids: &[String],
    names: &[String],
    summary: &dyn Fn(usize) -> Option<String>,
    graph: &dyn Fn(usize) -> bool,
) -> Vec<Command> {
    timers
        .iter()
        .filter(|t| graph(t.root))
        .map(|t| {
            let i = t.root;
            Command {
                id: format!("TIMER {}", ids[i]),
                group: "내부 트리거".into(),
                verb: "TIMER".into(),
                label: match t.period {
                    Some(ms) => format!("{} ({})", names[i], period_label(ms)),
                    None => names[i].clone(),
                },
                root: ids[i].clone(),
                desc: summary(i),
                reg: Some(t.reg.clone()),
            }
        })
        .collect()
}
