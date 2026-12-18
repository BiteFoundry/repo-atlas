use super::*;

pub(super) type Held = BTreeSet<(usize, Option<String>)>;
pub(super) type Next = HashMap<String, indexmap::IndexSet<String>>;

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
pub(super) type Reach = (usize, Option<String>, bool);

/// Slots' flows: the functions put in each slot (with their table) and the slots each slot
/// flows into.
pub(super) fn flows(tus: &[crate::parse::Tu], ix: &Index) -> (HashMap<String, Held>, Next) {
    let mut held: HashMap<String, Held> = HashMap::new();
    let mut next = Next::new();
    // 17-2: a header's flows come again from every unit that reads it. What a slot or a return
    // value adds to `next` does not depend on the unit, so a flow seen before adds it no more; a
    // function still resolves in its own unit
    type FlowKey<'t> = (
        &'t str,
        &'t [Val],
        Option<&'t str>,
        Option<(&'t str, usize)>,
    );
    let mut seen_flows: HashSet<FlowKey> = HashSet::new();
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

fn add_flow(
    ix: &Index,
    unit: usize,
    f: &Flow,
    first: bool,
    held: &mut HashMap<String, Held>,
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
fn sources(ix: &Index, v: &Val) -> Vec<String> {
    match v {
        Val::Slot(k) | Val::Member { field: k, .. } => vec![k.clone()],
        Val::Ret { usr, dynamic } => {
            let mut ks = vec![format!("r:{usr}")];
            if *dynamic {
                ks.extend(ix.overrides(usr).iter().map(|o| format!("r:{o}")));
            }
            ks
        }
        Val::Leaf => vec![LEAF.to_string()],
        Val::Fn { .. } | Val::Null => Vec::new(),
    }
}

/// Slots flow into slots, from the slots in `work`, to a fixed point.
pub(super) fn fixpoint(held: &mut HashMap<String, Held>, next: &Next, mut work: Vec<String>) {
    // One source may have acquired many new parameter destinations this round.
    dedup(&mut work);
    // a slot waiting already takes what it gained since when its turn comes
    let mut queued: HashSet<String> = work.iter().cloned().collect();
    while let Some(k) = work.pop() {
        queued.remove(&k);
        // a slot that flows nowhere has nothing to copy
        let Some(targets) = next.get(&k).filter(|t| !t.is_empty()) else {
            continue;
        };
        let Some(src) = held.get(&k).cloned() else {
            continue;
        };
        for t in targets {
            let dst = match held.get_mut(t) {
                Some(dst) => dst,
                None => held.entry(t.clone()).or_default(),
            };
            let before = dst.len();
            dst.extend(src.iter().cloned());
            if dst.len() > before && queued.insert(t.clone()) {
                work.push(t.clone());
            }
        }
    }
}

/// The functions value `v` holds, in function `from` of unit `unit`.
pub(super) fn held_of(
    ix: &Index,
    held: &HashMap<String, Held>,
    v: &Val,
    from: usize,
    unit: usize,
) -> Vec<Reach> {
    match v {
        Val::Fn { usr, def, dynamic } => ix
            .function(usr, def, *dynamic, Some(from), unit)
            .into_iter()
            .map(|i| (i, None, true))
            .collect(),
        _ => sources(ix, v)
            .iter()
            .flat_map(|k| held.get(k).into_iter().flatten())
            .map(|(i, t)| (*i, t.clone(), false))
            .collect(),
    }
}

// The direct targets and source slots depend only on the unit and caller.
// Slot contents, in contrast, can grow in every round.
#[derive(Default)]
struct Inputs {
    direct: Vec<usize>,
    slots: Vec<String>,
}

impl Inputs {
    fn resolve(ix: &Index, from: usize, unit: usize, values: &[Val]) -> Self {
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

    fn targets(&self, held: &HashMap<String, Held>) -> BTreeSet<usize> {
        let mut targets = BTreeSet::from_iter(self.direct.iter().copied());
        for slot in &self.slots {
            if let Some(values) = held.get(slot) {
                targets.extend(values.iter().map(|(id, _)| *id));
            }
        }
        targets
    }

    fn bind(
        &self,
        to: &str,
        held: &mut HashMap<String, Held>,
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
                work.push(source.clone());
            }
        }
    }
}

struct ArgumentSite<'a> {
    from: usize,
    unit: usize,
    callee: Inputs,
    args: &'a [(usize, Vec<Val>)],
    prepared: Option<Vec<(usize, Inputs)>>,
    linked: HashSet<usize>,
    /// how many functions the callee's slots held when the site was last bound: they only grow
    bound_at: Option<usize>,
}

impl ArgumentSite<'_> {
    fn bind(
        &mut self,
        ix: &Index,
        held: &mut HashMap<String, Held>,
        next: &mut Next,
        work: &mut Vec<String>,
    ) {
        let size = (self.callee.slots.iter())
            .map(|s| held.get(s).map_or(0, BTreeSet::len))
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
pub(super) fn bind_args(
    tus: &[crate::parse::Tu],
    ix: &Index,
    held: &mut HashMap<String, Held>,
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
                linked: HashSet::new(),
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
pub(super) fn thread_ctors(tus: &[crate::parse::Tu]) -> HashSet<&str> {
    let launchers: HashSet<_> = tus.iter().flat_map(|t| &t.indirect.launchers).collect();
    tus.iter()
        .flat_map(|t| &t.indirect.constructors)
        .filter(|(_, _, methods)| methods.iter().any(|m| launchers.contains(m)))
        .flat_map(|(ctor, record, _)| [ctor.as_str(), record.as_str()])
        .collect()
}

/// A constructor's site whose constructor starts no thread: no spawn.
pub(super) fn rejected(s: &Site, thread_ctors: &HashSet<&str>) -> bool {
    s.constructor
        .as_deref()
        .is_some_and(|c| !thread_ctors.contains(c))
}
