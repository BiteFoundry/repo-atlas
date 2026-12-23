use super::*;

/// Per function: its queue uses, merged over units.
fn queue_uses(tus: &[crate::parse::Tu], ix: &Index) -> FxHashMap<usize, Queues> {
    let mut q: FxHashMap<usize, Queues> = FxHashMap::default();
    for (unit, tu) in ix.units(tus) {
        for (o, u) in &tu.indirect.queues {
            let Some(i) = ix.owner(o, unit) else { continue };
            let e = q.entry(i).or_default();
            e.push.extend(u.push.iter().cloned());
            e.pop.extend(u.pop.iter().cloned());
            e.notify.extend(u.notify.iter().cloned());
            e.wait.extend(u.wait.iter().cloned());
            e.returns |= u.returns;
        }
    }
    for u in q.values_mut() {
        dedup(&mut u.push);
        dedup(&mut u.pop);
        dedup(&mut u.notify);
        dedup(&mut u.wait);
    }
    q
}

/// The callers of a function and their call facts.
type Callers<'t> = FxHashMap<usize, Vec<(usize, &'t CallFact)>>;

/// Callers: (caller, call fact) per callee, each sorted by caller and object type.
fn callers<'t>(tus: &'t [crate::parse::Tu], ix: &Index) -> Callers<'t> {
    let mut callers: Callers = FxHashMap::default();
    // 17-2: (callee, caller, fwd, obj_t) already there; looking each up in the callee's list was
    // quadratic for a function called from many places
    let mut kept: FxHashSet<(usize, usize, bool, Option<&str>)> = FxHashSet::default();
    // a call fact seen before in a unit of the same target reaches the same functions, all kept
    type FactKey<'t> = (
        &'t Owner,
        &'t str,
        [bool; 2],
        [Option<&'t str>; 2],
        Option<usize>,
    );
    let mut seen: FxHashSet<FactKey> = FxHashSet::default();
    for (unit, tu) in ix.units(tus) {
        let target = ix.g.unit_targets.get(unit).copied().flatten();
        for c in &tu.indirect.calls {
            let owner = tu.indirect.owner(c.owner);
            if !seen.insert((
                owner,
                c.usr.as_str(),
                [c.dynamic, c.fwd],
                [c.obj.as_deref(), c.obj_t.as_deref()],
                target,
            )) {
                continue;
            }
            let Some(from) = ix.owner(owner, unit) else {
                continue;
            };
            for t in ix.targets(&c.usr, c.dynamic, Some(from), unit) {
                if kept.insert((t, from, c.fwd, c.obj_t.as_deref())) {
                    callers.entry(t).or_default().push((from, c));
                }
            }
        }
    }
    for v in callers.values_mut() {
        v.sort_by(|a, b| (a.0, &a.1.obj_t).cmp(&(b.0, &b.1.obj_t)));
    }
    callers
}

/// The functions a queue use in `start` is lifted to: up through callers that pass the element
/// on (`more`), at most `levels` calls up, each with the element type known there.
fn lift(
    callers: &Callers,
    start: usize,
    t: Option<String>,
    more: bool,
    levels: usize,
) -> Vec<(usize, Option<String>)> {
    let mut out = Vec::new();
    let mut frontier = vec![(start, t, more)];
    // a function that forwards to itself through an override (`EnvWrapper::Schedule`) is
    // lifted once
    let mut seen: FxHashSet<usize> = FxHashSet::from_iter([start]);
    for _ in 0..levels {
        let mut nextf = Vec::new();
        for (f, t, more) in frontier {
            let up: Vec<&(usize, &CallFact)> = callers
                .get(&f)
                .filter(|_| more)
                .into_iter()
                .flatten()
                .filter(|(c, _)| *c != f)
                .collect();
            if up.is_empty() {
                out.push((f, t));
                continue;
            }
            for (c, fact) in up {
                if !seen.insert(*c) && fact.fwd {
                    continue;
                }
                let t2 = t.clone().or_else(|| fact.obj_t.clone());
                nextf.push((*c, t2, fact.fwd));
            }
        }
        frontier = nextf;
        if frontier.is_empty() {
            break;
        }
    }
    out.extend(frontier.into_iter().map(|(f, t, _)| (f, t)));
    out.sort();
    out.dedup();
    out
}

/// The condition variables each function wakes and waits on, its own and through methods that
/// only wake or wait on their object's own one.
fn wakes_and_waits(
    q: &FxHashMap<usize, Queues>,
    callers: &Callers,
) -> [FxHashMap<usize, BTreeSet<String>>; 2] {
    // condition variable wrappers: methods that only wake or wait on their own one
    let wrapper = |i: usize, wait: bool| -> bool {
        q.get(&i).is_some_and(|u| {
            let ops = if wait { &u.wait } else { &u.notify };
            !ops.is_empty() && ops.iter().all(|c| c.own) && u.push.is_empty() && u.pop.is_empty()
        })
    };
    let mut wakes: FxHashMap<usize, BTreeSet<String>> = FxHashMap::default();
    let mut waits: FxHashMap<usize, BTreeSet<String>> = FxHashMap::default();
    for (i, u) in q {
        wakes
            .entry(*i)
            .or_default()
            .extend(u.notify.iter().map(|c| c.key.clone()));
        waits
            .entry(*i)
            .or_default()
            .extend(u.wait.iter().map(|c| c.key.clone()));
    }
    for (callee, list) in callers {
        let (n, w) = (wrapper(*callee, false), wrapper(*callee, true));
        if !n && !w {
            continue;
        }
        for (from, c) in list {
            let Some(obj) = &c.obj else { continue };
            if n {
                wakes.entry(*from).or_default().insert(obj.clone());
            }
            if w {
                waits.entry(*from).or_default().insert(obj.clone());
            }
        }
    }
    [wakes, waits]
}

/// Sender → receiver edges of queues a condition variable guards, and how many queues have both.
pub(super) fn channels(tus: &[crate::parse::Tu], ix: &Index) -> (Vec<Found>, usize) {
    let mut q = queue_uses(tus, ix);
    if q.is_empty() {
        return (Vec::new(), 0);
    }
    let callers = callers(tus, ix);
    propagate_takes(&mut q, &callers);
    let [wakes, waits] = wakes_and_waits(&q, &callers);
    // senders and receivers by (queue, condition variable)
    let mut send = Endpoints::default();
    let mut recv = Endpoints::default();
    let mut keys: Vec<usize> = q.keys().copied().collect();
    keys.sort_unstable();
    for i in keys {
        let u = &q[&i];
        // what a use is lifted to is the same for each condition variable
        if let Some(cs) = wakes.get(&i).filter(|cs| !cs.is_empty()) {
            for p in &u.push {
                let senders = lift(&callers, i, p.t.clone(), p.params, 3);
                for c in cs {
                    let to = send.entry((p.q.clone(), c.clone())).or_default();
                    to.extend(senders.iter().cloned());
                }
            }
        }
        if let Some(cs) = waits.get(&i).filter(|cs| !cs.is_empty()) {
            for p in &u.pop {
                let receivers = lift(&callers, i, p.t.clone(), u.returns, 1);
                for c in cs {
                    let to = recv.entry((p.q.clone(), c.clone())).or_default();
                    to.extend(receivers.iter().cloned());
                }
            }
        }
    }
    channel_edges(send, &recv)
}

fn propagate_takes(q: &mut FxHashMap<usize, Queues>, callers: &Callers) {
    // pop wrappers: functions that take an element and return it, without waiting
    let mut takes: FxHashMap<usize, Vec<QueueUse>> = FxHashMap::default();
    for (callee, list) in callers {
        let Some(u) = q.get(callee) else { continue };
        if u.pop.is_empty() || !u.returns || !u.wait.is_empty() {
            continue;
        }
        for (from, _) in list {
            takes
                .entry(*from)
                .or_default()
                .extend(u.pop.iter().cloned());
        }
    }
    for (i, pops) in takes {
        let e = q.entry(i).or_default();
        e.pop.extend(pops);
        dedup(&mut e.pop);
    }
}
type Endpoints = FxHashMap<(String, String), Vec<(usize, Option<String>)>>;
fn channel_edges(send: Endpoints, recv: &Endpoints) -> (Vec<Found>, usize) {
    let mut out = Vec::new();
    let mut found: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut pairs: BTreeSet<(usize, usize, String)> = BTreeSet::new();
    for (k, ss) in &send {
        let Some(rs) = recv.get(k) else { continue };
        for (s, st) in ss {
            for (r, rt) in rs {
                if s == r {
                    continue;
                }
                let t = match (st, rt) {
                    (Some(a), Some(b)) if a != b => continue,
                    (Some(a), _) | (None, Some(a)) => a.clone(),
                    (None, None) => continue,
                };
                found.insert((k.0.clone(), k.1.clone(), t.clone()));
                pairs.insert((*s, *r, t));
            }
        }
    }
    for (s, r, t) in pairs {
        out.push(Found {
            from: s,
            to: r,
            kind: EdgeKind::Chan,
            via: Some(format!("{t} 채널 ⇢")),
            inferred: true,
            at: None,
        });
    }
    (out, found.len())
}
