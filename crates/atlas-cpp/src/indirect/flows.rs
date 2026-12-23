use super::*;

pub(super) type Held = BTreeSet<(usize, Option<String>)>;
pub(super) type Next = FxHashMap<String, FxIndexSet<String>>;
/// Slot → the functions it holds.
pub(super) type Slots<S = FxBuild> = HashMap<String, Held, S>;

// Flows and argument binding share the same ordered adjacency lists.
fn connect(next: &mut Next, source: &str, to: &str) -> bool {
    let targets = match next.get_mut(source) {
        Some(targets) => targets,
        None => next.entry(source.to_owned()).or_default(),
    };
    if targets.contains(to) {
        return false;
    }
    targets.insert(to.to_owned())
}

/// What a value reaches: (function, table, called directly).
pub(super) type Reach<'h> = (usize, Option<&'h str>, bool);

/// Slots' flows: the functions put in each slot (with their table) and the slots each slot
/// flows into.
pub(super) fn flows<S: BuildHasher + Default>(
    tus: &[crate::parse::Tu],
    ix: &Index,
) -> (Slots<S>, Next) {
    let mut held = Slots::default();
    let mut next = Next::default();
    // 17-2: a header's flows come again from every unit that reads it. What a slot or a return
    // value adds to `next` does not depend on the unit, so a flow seen before adds it no more; a
    // function still resolves in its own unit
    type FlowKey<'t> = (
        &'t str,
        &'t [Val],
        Option<&'t str>,
        Option<(&'t str, usize)>,
    );
    let mut seen_flows: FxHashSet<FlowKey> = FxHashSet::default();
    for (unit, tu) in ix.units(tus) {
        for f in &tu.indirect.flows {
            let first = seen_flows.insert((
                f.to.as_str(),
                f.from.as_slice(),
                f.table.as_deref(),
                f.virt.as_ref().map(|(u, i)| (u.as_str(), *i)),
            ));
            if !first && !f.from.iter().any(|v| matches!(v, Val::Fn { .. })) {
                continue;
            }
            add_flow(ix, unit, f, first, &mut held, &mut next);
        }
    }
    for v in next.values_mut() {
        v.sort();
    }
    (held, next)
}

fn add_flow<S: BuildHasher>(
    ix: &Index,
    unit: usize,
    f: &Flow,
    first: bool,
    held: &mut Slots<S>,
    next: &mut Next,
) {
    let mut overrides = Vec::new();
    if let Some((u, i)) = &f.virt {
        overrides.extend(ix.overrides(u).iter().map(|o| format!("p:{o}#{i}")));
    }
    let destinations = std::iter::once(&f.to).chain(&overrides);
    for v in &f.from {
        match v {
            Val::Fn { usr, def, dynamic } => {
                for i in ix.function(usr, def, *dynamic, None, unit) {
                    for t in destinations.clone() {
                        let dst = match held.get_mut(t.as_str()) {
                            Some(dst) => dst,
                            None => held.entry(t.clone()).or_default(),
                        };
                        dst.insert((i, f.table.clone()));
                    }
                }
            }
            _ if !first => {}
            _ => {
                for k in sources(ix, v) {
                    for t in destinations.clone() {
                        connect(next, &k, t);
                    }
                }
            }
        }
    }
}

/// The pseudo slot leaf lambdas flow from.
pub(super) const LEAF: &str = "leaf:";

/// The slots a value reads: a slot, a pooled field, a return value (and its overrides').
fn sources<'v>(ix: &'v Index, v: &'v Val) -> impl Iterator<Item = Cow<'v, str>> {
    let own = match v {
        Val::Slot(k) | Val::Member { field: k, .. } => Some(Cow::Borrowed(k.as_str())),
        Val::Ret { usr, .. } => Some(Cow::Owned(format!("r:{usr}"))),
        Val::Leaf => Some(Cow::Borrowed(LEAF)),
        Val::Fn { .. } | Val::Null => None,
    };
    let overrides = match v {
        Val::Ret { usr, dynamic: true } => ix.overrides(usr),
        _ => &[],
    };
    let overrides = overrides.iter().map(|o| Cow::Owned(format!("r:{o}")));
    own.into_iter().chain(overrides)
}

/// Slots flow into slots, from the slots in `work`, to a fixed point.
pub(super) fn fixpoint<S: BuildHasher>(held: &mut Slots<S>, next: &Next, mut work: Vec<String>) {
    // One source may have acquired many new parameter destinations this round.
    dedup(&mut work);
    // a slot that flows nowhere has nothing to copy: it never waits
    let mut work: Vec<(&String, &FxIndexSet<String>)> =
        work.iter().filter_map(|k| next.get_key_value(k)).collect();
    // a slot waiting already takes what it gained since when its turn comes
    let mut queued: FxHashSet<&str> = work.iter().map(|(k, _)| k.as_str()).collect();
    while let Some((k, targets)) = work.pop() {
        queued.remove(k.as_str());
        // taken while its targets grow, then put back: it has nothing new for itself
        let Some(src) = held.get_mut(k).map(std::mem::take) else {
            continue;
        };
        for t in targets.iter().filter(|t| *t != k) {
            let dst = match held.get_mut(t) {
                Some(dst) => dst,
                None => held.entry(t.clone()).or_default(),
            };
            let before = dst.len();
            for f in &src {
                if !dst.contains(f) {
                    dst.insert(f.clone());
                }
            }
            if dst.len() > before
                && let Some(flow) = next.get_key_value(t)
                && queued.insert(t)
            {
                work.push(flow);
            }
        }
        *held.get_mut(k).expect("the slot taken") = src;
    }
}

/// The functions value `v` holds, in function `from` of unit `unit`.
pub(super) fn held_of<'h>(
    ix: &Index,
    held: &'h Slots,
    v: &Val,
    from: usize,
    unit: usize,
) -> Vec<Reach<'h>> {
    match v {
        Val::Fn { usr, def, dynamic } => ix
            .function(usr, def, *dynamic, Some(from), unit)
            .map(|i| (i, None, true))
            .collect(),
        _ => sources(ix, v)
            .filter_map(|k| held.get(&*k))
            .flatten()
            .map(|(i, t)| (*i, t.as_deref(), false))
            .collect(),
    }
}

// The direct targets and source slots depend only on the unit and caller.
// Slot contents, in contrast, can grow in every round.
#[derive(Default)]
struct Inputs<'t> {
    direct: Vec<usize>,
    slots: Vec<Cow<'t, str>>,
}

impl<'t> Inputs<'t> {
    fn resolve(ix: &'t Index, from: usize, unit: usize, values: &'t [Val]) -> Self {
        let mut inputs = Self::default();
        for value in values {
            match value {
                Val::Fn { usr, def, dynamic } => {
                    inputs
                        .direct
                        .extend(ix.function(usr, def, *dynamic, Some(from), unit))
                }
                _ => inputs.slots.extend(sources(ix, value)),
            }
        }
        inputs
    }

    fn targets<S: BuildHasher>(&self, held: &Slots<S>) -> Vec<usize> {
        let mut targets = self.direct.clone();
        for slot in &self.slots {
            if let Some(values) = held.get(&**slot) {
                targets.extend(values.iter().map(|(id, _)| *id));
            }
        }
        dedup(&mut targets);
        targets
    }

    fn bind<S: BuildHasher>(
        &self,
        to: &str,
        held: &mut Slots<S>,
        next: &mut Next,
        work: &mut Vec<String>,
    ) {
        if !self.direct.is_empty() {
            let dst = match held.get_mut(to) {
                Some(dst) => dst,
                None => held.entry(to.to_owned()).or_default(),
            };
            let before = dst.len();
            dst.extend(self.direct.iter().map(|&id| (id, None)));
            if dst.len() != before {
                work.push(to.to_owned());
            }
        }
        for source in &self.slots {
            if connect(next, source, to) {
                work.push(source.to_string());
            }
        }
    }
}

struct ArgumentSite<'a> {
    from: usize,
    unit: usize,
    callee: Inputs<'a>,
    args: &'a [(usize, Vec<Val>)],
    prepared: Option<Vec<(usize, Inputs<'a>)>>,
    linked: FxHashSet<usize>,
    /// how many functions the callee's slots held when the site was last bound: they only grow
    bound_at: Option<usize>,
}

impl<'a> ArgumentSite<'a> {
    fn bind<S: BuildHasher>(
        &mut self,
        ix: &'a Index,
        held: &mut Slots<S>,
        next: &mut Next,
        work: &mut Vec<String>,
    ) {
        let size = (self.callee.slots.iter())
            .map(|s| held.get(&**s).map_or(0, BTreeSet::len))
            .sum();
        if self.bound_at.replace(size) == Some(size) {
            return;
        }
        for target in self.callee.targets(held) {
            if !self.linked.insert(target) {
                continue;
            }
            let args = self.prepared.get_or_insert_with(|| {
                self.args
                    .iter()
                    .map(|(i, vals)| (*i, Inputs::resolve(ix, self.from, self.unit, vals)))
                    .collect()
            });
            for (i, inputs) in args.iter() {
                let to = format!("p:{}#{i}", ix.g.defs[target].0);
                inputs.bind(&to, held, next, work);
            }
        }
    }
}

/// A function pointer call's arguments go into the parameters of the functions it reaches; what
/// they reach in turn can widen other calls, to a fixed point.
pub(super) fn bind_args<S: BuildHasher>(
    tus: &[crate::parse::Tu],
    ix: &Index,
    held: &mut Slots<S>,
    next: &mut Next,
) {
    let ctors = thread_ctors(tus);
    let mut sites = Vec::new();
    for (unit, tu) in ix.units(tus) {
        for s in tu
            .indirect
            .sites
            .iter()
            .filter(|s| !s.args.is_empty() && !rejected(s, &ctors))
        {
            let Some(from) = ix.owner(tu.indirect.owner(s.owner), unit) else {
                continue;
            };
            sites.push(ArgumentSite {
                from,
                unit,
                callee: Inputs::resolve(ix, from, unit, &s.from),
                args: &s.args,
                prepared: None,
                linked: FxHashSet::default(),
                bound_at: None,
            });
        }
    }
    loop {
        let mut work = Vec::new();
        for site in &mut sites {
            site.bind(ix, held, next, &mut work);
        }
        if work.is_empty() {
            return;
        }
        fixpoint(held, next, work);
    }
}

/// Constructors (and their records) whose methods start a thread.
pub(super) fn thread_ctors(tus: &[crate::parse::Tu]) -> FxHashSet<&str> {
    let launchers: FxHashSet<_> = tus.iter().flat_map(|t| &t.indirect.launchers).collect();
    tus.iter()
        .flat_map(|t| &t.indirect.constructors)
        .filter(|(_, _, methods)| methods.iter().any(|m| launchers.contains(m)))
        .flat_map(|(ctor, record, _)| [ctor.as_str(), record.as_str()])
        .collect()
}

/// A constructor's site whose constructor starts no thread: no spawn.
pub(super) fn rejected(s: &Site, thread_ctors: &FxHashSet<&str>) -> bool {
    s.constructor
        .as_deref()
        .is_some_and(|c| !thread_ctors.contains(c))
}
