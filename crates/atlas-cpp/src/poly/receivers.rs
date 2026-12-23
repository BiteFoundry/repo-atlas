use super::{Origin, Origins, Slot, facts::Flow, origins::Val};
use crate::parse::{Receiver, Tu};
use atlas_model::fx::{FxHashMap, FxHashSet, FxIndexMap, FxIndexSet};
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// Repository subclasses not kept abstract by a pure method of their own.
pub(crate) fn concrete<'a>(tus: &'a [Tu], test_units: &[bool]) -> FxHashSet<&'a str> {
    let facts = || {
        tus.iter()
            .enumerate()
            .filter(|&(i, _)| !test_units.get(i).copied().unwrap_or(false))
            .map(|(_, t)| &t.poly)
    };
    let pure: FxHashSet<_> = facts()
        .flat_map(|f| f.methods.values())
        .filter_map(|m| m.pure.then_some(m.class.as_str()))
        .collect();
    facts()
        .flat_map(|f| &f.bases)
        .filter(|(c, bases)| !bases.is_empty() && !pure.contains(c.as_str()))
        .map(|(c, _)| c.as_str())
        .collect()
}

/// A function's dispatches: its calls, and the destructors its polymorphic handles run at their
/// end (`std::unique_ptr<Base>`).
fn dispatched(d: &crate::Merged) -> impl Iterator<Item = (&str, bool, Option<&Receiver>)> {
    let calls = d
        .calls
        .iter()
        .map(|(c, _)| (c.usr.as_str(), c.dynamic, c.recv_slot.as_deref()));
    let dtors =
        (d.implicit_dtors.iter()).map(|(t, _)| (t.usr.as_str(), t.dynamic, t.recv_slot.as_deref()));
    calls.chain(dtors)
}

/// A receiver state's index in a [`ReceiverPlan`].
pub(crate) type RecvStateId = usize;

/// The classes a function's formals receive in one calling context, for the virtual calls it makes
/// on them and on locals they reach. A direct call enters its callee's state from the caller's base
/// state (one hop) or from the caller's own state (two hops); further hops take the base transition.
#[derive(Default)]
pub(crate) struct ReceiverPlan {
    // the virtual destinations each state's function cannot dispatch to: every definition, sorted
    blocked: Vec<Vec<usize>>,
    // (caller's state, caller, callee) → callee's state; `None` is the caller's base state
    enter: FxHashMap<(Option<RecvStateId>, usize, usize), RecvStateId>,
}

/// A variable of one call: Clang names a function's locals by their offset in the file
/// (`c:f.cc@120@F@g#@q`), namespace-scope variables by name alone; `static` locals persist across
/// calls and stay global.
fn call_local(usr: &str, static_locals: &FxHashSet<&str>) -> bool {
    !static_locals.contains(usr)
        && usr
            .split('@')
            .nth(1)
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn uses_own(f: &str, from: &Origin, static_locals: &FxHashSet<&str>) -> bool {
    match from {
        Origin::Slot(Slot::Param(g, _)) => g == f,
        Origin::Slot(Slot::Local(u)) => call_local(u, static_locals),
        Origin::Any(items) => items.iter().any(|o| uses_own(f, o, static_locals)),
        Origin::Cast(v, _) => uses_own(f, v, static_locals),
        _ => false,
    }
}

/// One function in one calling context: the classes its narrowed formals receive, and the values of
/// those formals and of its locals, each the union of that and every write in the function.
struct Frame<'a, 'f> {
    usr: &'f str,
    formals: &'f [(usize, Vec<&'a str>)],
    static_locals: &'f FxHashSet<&'a str>,
    values: FxIndexMap<&'a Slot, Val<'a>>,
}

impl<'a> Frame<'a, '_> {
    fn start(&self, slot: &Slot) -> Option<Val<'a>> {
        match slot {
            Slot::Param(f, i) if f == self.usr => self
                .formals
                .iter()
                .find(|(j, _)| j == i)
                .map(|(_, set)| Val::Set(set.clone())),
            Slot::Local(u) if call_local(u, self.static_locals) => Some(Val::Set(Vec::new())),
            _ => None,
        }
    }

    fn eval<'o>(
        &mut self,
        origins: &Origins<'a>,
        overrides: &impl Fn(&str) -> &'o [&'o str],
        from: &'a Origin,
    ) -> Val<'a> {
        match from {
            Origin::Slot(slot) => {
                if let Some(v) = self.values.get(slot) {
                    return v.clone();
                }
                let Some(v) = self.start(slot) else {
                    return origins.eval(from, overrides);
                };
                self.values.insert(slot, v.clone());
                v
            }
            Origin::Any(items) => {
                // every item is read, also past `Top`: its slots join the frame
                let mut v = Val::Set(Vec::new());
                for item in items {
                    v.extend(self.eval(origins, overrides, item));
                }
                v
            }
            Origin::Cast(value, class) => match self.eval(origins, overrides, value) {
                Val::Set(set) => Val::Set(
                    (set.into_iter())
                        .filter(|c| {
                            origins
                                .ancestors
                                .get(c)
                                .is_none_or(|a| a.contains(class.as_str()))
                        })
                        .collect(),
                ),
                top => top,
            },
            _ => origins.eval(from, overrides),
        }
    }

    fn solve<'o>(
        &mut self,
        origins: &Origins<'a>,
        overrides: &impl Fn(&str) -> &'o [&'o str],
        writes: &FxHashMap<&'a Slot, Vec<&'a Origin>>,
        roots: impl IntoIterator<Item = &'a Origin>,
    ) {
        for from in roots {
            self.eval(origins, overrides, from);
        }
        let mut changed = true;
        while changed {
            changed = false;
            let mut k = 0;
            while let Some((&slot, _)) = self.values.get_index(k) {
                let mut v = self.start(slot).expect("a frame slot");
                for &from in writes.get(slot).into_iter().flatten() {
                    v.extend(self.eval(origins, overrides, from));
                }
                if self.values[k] != v {
                    self.values[k] = v;
                    changed = true;
                }
                k += 1;
            }
        }
    }

    fn blocked(
        &mut self,
        d: &'a crate::Merged,
        origins: &Origins<'a>,
        overrides: &impl Fn(&str) -> &'a [&'a str],
        (index, bases): (&Defined, &[Targets<'a>]),
    ) -> Vec<usize> {
        let mut excluded = FxHashSet::default();
        let mut admitted = FxHashSet::default();
        for ((usr, dynamic, recv), base) in dispatched(d).zip(bases) {
            let children = overrides(usr);
            let narrowed = recv
                .filter(|r| dynamic && uses_own(self.usr, &r.origin, self.static_locals))
                .and_then(|r| {
                    let value = self.eval(origins, overrides, &r.origin);
                    origins.class_targets(value, usr, children, overrides)
                });
            for target in std::iter::once(usr)
                .chain(children.iter().copied().filter(|_| dynamic))
                .filter(|t| {
                    index.prod_of(t).next().is_some() && base.as_ref().is_none_or(|b| b.contains(t))
                })
            {
                if narrowed.as_ref().is_some_and(|ts| !ts.contains(target)) {
                    excluded.insert(target);
                } else {
                    admitted.insert(target);
                }
            }
        }
        let mut blocked: Vec<usize> = (excluded.difference(&admitted))
            .flat_map(|&u| index.all_of(u).iter().copied())
            .collect();
        blocked.sort_unstable();
        blocked
    }
}

/// The destinations a dispatch may reach, when [`Origins`] narrow them.
type Targets<'a> = Option<BTreeSet<&'a str>>;

/// Each dispatch's destinations [`Origins`] narrow its receiver to in every calling context,
/// in [`dispatched`] order.
fn base_targets<'a>(
    d: &'a crate::Merged,
    origins: &Origins<'a>,
    overrides: &impl Fn(&str) -> &'a [&'a str],
) -> Vec<Targets<'a>> {
    dispatched(d)
        .map(|(usr, dynamic, recv)| {
            recv.filter(|_| dynamic)
                .and_then(|r| origins.targets(&r.origin, usr, overrides(usr), overrides))
        })
        .collect()
}

/// The definitions by USR, and which are production's ([`prod_def`]).
struct Defined<'d> {
    by_usr: FxHashMap<&'d str, Vec<usize>>,
    prod: Vec<bool>,
}

impl Defined<'_> {
    fn all_of(&self, usr: &str) -> &[usize] {
        self.by_usr.get(usr).map_or(&[], Vec::as_slice)
    }

    fn prod_of(&self, usr: &str) -> impl Iterator<Item = usize> {
        (self.all_of(usr).iter().copied()).filter(|&i| self.prod[i])
    }
}

/// Formals by index, each with the classes it receives, sorted.
type Formals<'a> = Vec<(usize, Vec<&'a str>)>;

/// Each callee's formals as a caller's sites pass them, sorted by callee then formal: per formal,
/// the union over every site, leaving out formals that may receive any class.
fn incoming<'a>(
    sites: &[(usize, usize, &'a Origin)],
    keep: impl Fn(usize) -> bool,
    mut eval: impl FnMut(&'a Origin) -> Val<'a>,
) -> Vec<(usize, Formals<'a>)> {
    let mut out = Vec::new();
    for callee in sites.chunk_by(|a, b| a.0 == b.0) {
        if !keep(callee[0].0) {
            continue;
        }
        let mut formals = Vec::new();
        for formal in callee.chunk_by(|a, b| a.1 == b.1) {
            let mut value = Val::Set(Vec::new());
            for &(_, _, from) in formal {
                value.extend(eval(from));
            }
            if let Val::Set(set) = value {
                formals.push((formal[0].1, set));
            }
        }
        if !formals.is_empty() {
            out.push((callee[0].0, formals));
        }
    }
    out
}

struct DirectCalls<'a> {
    calls: Vec<Vec<(usize, usize, &'a Origin)>>,
    writes: FxHashMap<&'a Slot, Vec<&'a Origin>>,
}

fn direct_sites<'a>(
    tus: &'a [Tu],
    defs: &[crate::Merged],
    prod: impl Fn(usize) -> bool,
    index: &Defined,
) -> DirectCalls<'a> {
    // Every write of a slot. A function's calls of itself write its formals too: the
    // recursive entry joins the incoming one (`direct_sites` keeps no self edge).
    let mut flows: FxHashSet<&Flow> = FxHashSet::default();
    // each function's bindings in its production units, from the units' side (`units` is sorted)
    let mut bound: FxHashMap<usize, FxHashSet<&Flow>> = FxHashMap::default();
    for (unit, t) in tus.iter().enumerate().filter(|&(i, _)| prod(i)) {
        flows.extend(&t.poly.flows);
        for (caller, sites) in &t.poly.bindings {
            for &u in index.all_of(caller) {
                if defs[u].units.binary_search(&unit).is_ok() {
                    bound.entry(u).or_default().extend(sites);
                }
            }
        }
    }
    // each function's direct calls: (callee, formal, actual), sorted by callee then formal
    let mut calls = Vec::with_capacity(defs.len());
    for (u, d) in defs.iter().enumerate() {
        let mut out = Vec::new();
        for flow in bound.remove(&u).into_iter().flatten() {
            let Flow(Slot::Param(callee, i), from) = flow else {
                continue;
            };
            if callee == &d.def.usr {
                flows.insert(flow);
            }
            for v in index.prod_of(callee) {
                if v != u {
                    out.push((v, *i, from));
                }
            }
        }
        out.sort_by_key(|&(v, i, _)| (v, i));
        calls.push(out);
    }
    let mut writes: FxHashMap<&Slot, Vec<&Origin>> = FxHashMap::default();
    for Flow(slot, from) in flows {
        if *from != Origin::OpenEntry {
            writes.entry(slot).or_default().push(from);
        }
    }

    DirectCalls { calls, writes }
}

/// A definition production units show, or one no unit shows.
fn prod_def(d: &crate::Merged, test_units: &[bool]) -> bool {
    d.units.is_empty() || (d.units.iter()).any(|&u| !test_units.get(u).copied().unwrap_or(false))
}

impl ReceiverPlan {
    /// Whether `graph` (`Role::Graph`) keeps exactly the production definitions: then
    /// [`Origins::solve`] over the graph's definitions solves what [`Self::new`] would.
    pub(crate) fn same_defined(
        defs: &[crate::Merged],
        test_units: &[bool],
        graph: impl Fn(usize) -> bool,
    ) -> bool {
        (defs.iter().enumerate()).all(|(k, d)| graph(k) == prod_def(d, test_units))
    }

    /// The plan for the production calls; `overrides` gives each method's overrides
    /// (`direct::descendants`), `solved` the [`Origins`] of the production definitions when
    /// already solved with them.
    pub(crate) fn new<'o, 'a: 'o>(
        tus: &'a [Tu],
        test_units: &[bool],
        defs: &'a [crate::Merged],
        overrides: &(impl Fn(&str) -> &'o [&'o str] + Sync),
        solved: Option<&Origins<'o>>,
    ) -> Self {
        let prod = |unit: usize| !test_units.get(unit).copied().unwrap_or(false);
        let prod_def = |d: &crate::Merged| prod_def(d, test_units);
        let static_locals: FxHashSet<&str> = tus
            .iter()
            .enumerate()
            .filter(|&(i, _)| prod(i))
            .flat_map(|(_, t)| t.poly.static_locals.iter().map(String::as_str))
            .collect();
        // a formal of `f` or a local of a call: its value may differ per calling context
        let own = |f: &str, from: &Origin| uses_own(f, from, &static_locals);
        let dispatches: Vec<bool> = defs
            .iter()
            .map(|d| {
                prod_def(d)
                    && dispatched(d).any(|(_, dynamic, recv)| {
                        dynamic && recv.is_some_and(|r| own(&d.def.usr, &r.origin))
                    })
            })
            .collect();
        if !dispatches.contains(&true) {
            return Self::default();
        }
        let mut index = Defined {
            by_usr: FxHashMap::default(),
            prod: defs.iter().map(prod_def).collect(),
        };
        for (i, d) in defs.iter().enumerate() {
            index.by_usr.entry(&d.def.usr).or_default().push(i);
        }

        let DirectCalls { calls, writes } = direct_sites(tus, defs, prod, &index);
        let forwards: Vec<bool> = calls
            .iter()
            .zip(defs)
            .map(|(sites, d)| {
                sites
                    .iter()
                    .any(|&(v, _, from)| dispatches[v] && own(&d.def.usr, from))
            })
            .collect();
        let solving = solved.is_none().then_some(defs).map(|defs| {
            let defined = defs.iter().filter(|d| prod_def(d));
            Origins::solve(
                tus,
                test_units,
                defined.map(|d| d.def.usr.as_str()),
                overrides,
            )
        });
        let origins = solved.or(solving.as_ref()).expect("given or solved");

        // One id per (callee, formals) however many callers pass the same classes.
        let mut states = FxIndexSet::default();
        let mut transitions = Vec::new();
        for (u, sites) in calls.iter().enumerate() {
            let keep = |v: usize| dispatches[v] || forwards[v];
            for state in incoming(sites, keep, |from| origins.eval(from, overrides)) {
                let v = state.0;
                let (id, _) = states.insert_full(state);
                transitions.push((None, u, v, id));
            }
        }
        let first_hop = states.len();
        // a function's base targets are the same in all its states
        let bases: Vec<OnceLock<Vec<Targets>>> = defs.iter().map(|_| OnceLock::new()).collect();
        // what a state blocks, and the states its function's calls enter from one of the first hop
        let solve = |(v, formals): &(usize, Formals<'o>), first: bool| {
            let v = *v;
            let d = &defs[v];
            let mut frame = Frame {
                usr: &d.def.usr,
                formals,
                static_locals: &static_locals,
                values: FxIndexMap::default(),
            };
            let receivers = dispatched(d).filter_map(|(_, dynamic, recv)| {
                recv.filter(|r| dynamic && own(&d.def.usr, &r.origin))
                    .map(|r| &r.origin)
            });
            let forwarded = calls[v].iter().map(|&(_, _, from)| from);
            let forwarded = forwarded.filter(|_| first);
            frame.solve(origins, overrides, &writes, receivers.chain(forwarded));

            let base = bases[v].get_or_init(|| base_targets(d, origins, overrides));
            let blocked = frame.blocked(d, origins, overrides, (&index, base));
            if !first {
                return (blocked, Vec::new());
            }
            let keep = |w: usize| dispatches[w];
            let eval = |from| frame.eval(origins, overrides, from);
            (blocked, incoming(&calls[v], keep, eval))
        };
        // each hop's states on the machine's threads; what they enter is numbered in their order
        let weight = |v: usize| calls[v].len() + defs[v].calls.len();
        let hop = atlas_common::par::map(
            first_hop,
            |k| weight(states[k].0),
            |k| solve(&states[k], true),
        );
        let mut blocked = Vec::with_capacity(first_hop);
        for (k, (blocks, entered)) in hop.into_iter().enumerate() {
            blocked.push(blocks);
            let v = states[k].0;
            for state in entered {
                let w = state.0;
                let (id, _) = states.insert_full(state);
                transitions.push((Some(k), v, w, id));
            }
        }
        blocked.extend(atlas_common::par::map(
            states.len() - first_hop,
            |k| weight(states[first_hop + k].0),
            |k| solve(&states[first_hop + k], false).0,
        ));

        Self::from_transitions(blocked, transitions)
    }

    fn from_transitions(
        blocked: Vec<Vec<usize>>,
        transitions: Vec<(Option<RecvStateId>, usize, usize, RecvStateId)>,
    ) -> Self {
        // A state matters when its function blocks a destination or enters a state that does.
        let mut useful: Vec<bool> = blocked.iter().map(|b| !b.is_empty()).collect();
        let mut changed = true;
        while changed {
            changed = false;
            for &(from, _, _, to) in &transitions {
                if let Some(s) = from
                    && useful[to]
                    && !useful[s]
                {
                    useful[s] = true;
                    changed = true;
                }
            }
        }
        Self {
            blocked,
            enter: transitions
                .into_iter()
                .filter(|&(_, _, _, to)| useful[to])
                .map(|(from, u, v, to)| ((from, u, v), to))
                .collect(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.enter.is_empty()
    }

    /// The state a direct call from `u` in `state` enters `v` with.
    pub(crate) fn enter(
        &self,
        state: Option<RecvStateId>,
        u: usize,
        v: usize,
    ) -> Option<RecvStateId> {
        state
            .and_then(|s| self.enter.get(&(Some(s), u, v)))
            .or_else(|| self.enter.get(&(None, u, v)))
            .copied()
    }

    /// Whether the function in `state` cannot dispatch to the function `target`.
    pub(crate) fn blocks(&self, state: Option<RecvStateId>, target: usize) -> bool {
        state.is_some_and(|s| self.blocked[s].binary_search(&target).is_ok())
    }
}
