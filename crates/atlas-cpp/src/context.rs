//! Program and incoming-receiver restrictions composed with the template call contexts.
use crate::direct::Site;
use crate::gather::{add_group, has_group};
use crate::parse::Tu;
use crate::placement::Placed;
use crate::{BuildReport, poly};
use atlas_model::schema::{Command, Confidence, Edge, EdgeContext, EdgeKind, Test, TestEntryCtx};
use indexmap::IndexSet;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

mod apply_edges;
mod owners;
mod programs;
#[cfg(test)]
mod tests;

use owners::Owners;
use programs::Programs;

type Entry<'a> = (usize, Option<poly::RecvStateId>, Option<&'a str>); // node, receiver state, template key

/// An edge a polymorphic handle's scope-exit destructor makes, not a callback.
fn implicit_dtor(via: Option<&str>) -> bool {
    via == Some("implicit dtor")
}

/// Indices (targets, edges or functions) as bits, in a set that only grows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Nodes(Vec<u64>);

impl Nodes {
    fn new() -> Self {
        Self::default()
    }

    fn insert(&mut self, v: usize) -> bool {
        let new = !has_group(&self.0, v);
        add_group(&mut self.0, v);
        new
    }

    fn contains(&self, v: &usize) -> bool {
        has_group(&self.0, *v)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (self.0.iter().enumerate()).flat_map(|(w, &bits)| {
            // each set bit, lowest first, then cleared
            std::iter::successors(Some(bits), |&b| Some(b & b.wrapping_sub(1)))
                .take_while(|&b| b != 0)
                .map(move |b| w * 64 + b.trailing_zeros() as usize)
        })
    }
}

impl Extend<usize> for Nodes {
    fn extend<I: IntoIterator<Item = usize>>(&mut self, iter: I) {
        for v in iter {
            self.insert(v);
        }
    }
}

impl FromIterator<usize> for Nodes {
    fn from_iter<I: IntoIterator<Item = usize>>(iter: I) -> Self {
        let mut set = Self::new();
        set.extend(iter);
        set
    }
}

/// A set [`expand`] grows; `grow` says whether `v` was new.
trait Grow<T> {
    fn grow(&mut self, v: T) -> bool;
}

impl<T: Ord> Grow<T> for BTreeSet<T> {
    fn grow(&mut self, v: T) -> bool {
        self.insert(v)
    }
}

impl Grow<usize> for Nodes {
    fn grow(&mut self, v: usize) -> bool {
        self.insert(v)
    }
}

fn expand<T: Copy>(
    set: &mut impl Grow<T>,
    seeds: impl IntoIterator<Item = T>,
    mut visit: impl FnMut(T, &mut Vec<T>),
) {
    let mut queue: Vec<_> = seeds.into_iter().collect();
    while let Some(v) = queue.pop() {
        if set.grow(v) {
            visit(v, &mut queue);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    p: &Placed,
    tus: &[Tu],
    test_units: &[bool],
    receivers: poly::ReceiverPlan,
    commands: &[Command],
    tests: &mut [Test],
    edges: &mut Vec<Edge>,
    sites: &[Vec<Site>],
    report: &mut BuildReport,
    jobs: usize,
) {
    let owners = Owners::new(p, tus, test_units);
    let graph = Graph::new(p, &owners, receivers, edges, sites);
    let programs = Programs::solve(&graph, &owners, commands, tests, jobs);
    if programs.programs.is_empty() && graph.receivers.is_empty() {
        return;
    }
    let rules = apply_edges::trace(&graph, &programs, tests);
    rules.apply(edges, report);
}

type Ids<'a> = HashMap<&'a String, usize>;
struct Graph<'a> {
    p: &'a Placed<'a>,
    ids: Ids<'a>,
    pairs: Vec<(usize, usize)>,
    outgoing: Vec<Vec<usize>>,
    incoming: Vec<Vec<usize>>,
    receivers: poly::ReceiverPlan,
    ordinary: Vec<bool>,
    classes: Vec<Option<usize>>,
    edges: &'a [Edge],
}

impl<'a> Graph<'a> {
    fn new(
        p: &'a Placed,
        owners: &Owners<'a>,
        receivers: poly::ReceiverPlan,
        edges: &'a [Edge],
        sites: &[Vec<Site>],
    ) -> Self {
        let ids: HashMap<_, _> = p.ids.iter().enumerate().map(|(i, id)| (id, i)).collect();
        let pairs: Vec<_> = edges.iter().map(|e| (ids[&e.from], ids[&e.to])).collect();
        let mut outgoing = vec![Vec::new(); ids.len()];
        let mut incoming = outgoing.clone();
        for (i, &(u, v)) in pairs.iter().enumerate() {
            outgoing[u].push(i);
            incoming[v].push(u);
        }
        let Owners {
            tus,
            test_units,
            methods,
            universe,
            class_ids,
            ..
        } = owners;
        let mut direct = HashSet::new();
        let mut callbacks = HashSet::new();
        for (u, list) in sites.iter().enumerate() {
            for s in list {
                if s.kind == EdgeKind::Call && !s.inferred {
                    direct.insert((u, s.to));
                } else if s.kind == EdgeKind::Dyn
                    && s.via.is_some()
                    && !implicit_dtor(s.via.as_deref())
                {
                    callbacks.insert((u, s.to));
                }
            }
        }
        // A concrete subclass no unit constructs is outside the universe, yet still never made.
        let concrete = poly::concrete(tus, test_units);
        let mut classes = Vec::new();
        let mut ordinary = Vec::new();
        for (e, &(u, v)) in edges.iter().zip(&pairs) {
            let dispatch = e.kind == EdgeKind::Dyn && !direct.contains(&(u, v));
            // Incoming receivers bind the callee's own virtual calls, not a callback to the same target.
            // A polymorphic handle's destructor dispatches on its receiver like a virtual call.
            let virtual_edge = dispatch
                && (e.via.is_none() || implicit_dtor(e.via.as_deref()))
                && !callbacks.contains(&(u, v));
            ordinary.push(virtual_edge);
            let class = methods.get(&p.merged[v].def.usr).map(|m| &m.class);
            // A callback may bind a root's method on an outside object (`std::bind(&C::f, get())`);
            // a concrete subclass's method still runs only on an object the program makes.
            let class = class.filter(|c| {
                (virtual_edge && universe.contains(c))
                    || (dispatch && concrete.contains(c.as_str()))
            });
            classes.push(class.and_then(|c| class_ids.get_index_of(c)));
        }
        Self {
            p,
            ids,
            pairs,
            outgoing,
            incoming,
            receivers,
            ordinary,
            classes,
            edges,
        }
    }

    // Both the maker fixed point and the final traversal must follow the same receiver paths.
    fn visit_entries(
        &self,
        i: usize,
        recv: Option<poly::RecvStateId>,
        template: Option<&str>,
        mut visit: impl FnMut(Entry<'a>),
    ) {
        let (u, v) = self.pairs[i];
        if self.ordinary[i] && self.receivers.blocks(recv, &self.p.merged[v].def.usr) {
            return;
        }
        let next = self.receivers.enter(recv, u, v);
        let edges: &'a [Edge] = self.edges;
        edges[i].visit_step_ctx(template, |tpl| visit((v, next, tpl)));
    }
}
