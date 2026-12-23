use super::*;

/// The edges and timers of the sites, each once, in function and source order; the sites that
/// reach nothing are counted and listed. Without `count` (the slots a leaf lambda reaches and the
/// report) it is the tests' pass, of which only the edges are read.
pub(super) fn site_edges(
    tus: &[crate::parse::Tu],
    ix: &Index,
    held: &mut Slots,
    ctors: &FxHashSet<&str>,
    mut count: Option<(&FxHashSet<&str>, &mut Report)>,
) -> (Vec<Found>, Vec<Timer>, Vec<String>, HashMap<usize, u32>) {
    let attribute_spawns = count.is_none();
    let bindings = Bindings::new(tus, ix, held);
    let held: &Slots = held;
    let sites = ordered_sites(tus, ix, ctors);
    let timers_of = if attribute_spawns {
        FxHashMap::default()
    } else {
        timer_periods(tus, ix)
    };
    // each site's reach on the machine's threads; counted and emitted in site order
    let found = atlas_common::par::map(
        sites.len(),
        |k| sites[k].2.from.len() + sites[k].2.moved.len(),
        |k| site_pairs(tus, ix, held, &bindings, sites[k], attribute_spawns),
    );
    let mut edges = Vec::new();
    let mut timers: Vec<Timer> = Vec::new();
    let mut unresolved_at = Vec::new();
    let mut unresolved_by_owner: HashMap<usize, u32> = HashMap::new();
    for (&(from, unit, s), (reach, pairs)) in sites.iter().zip(found) {
        let file = tus[unit].indirect.owner(s.owner).file.as_str();
        if let Some((leafy, report)) = &mut count {
            count_site(report, s, file);
            if pairs.is_none() {
                unresolved(
                    s,
                    (from, file),
                    leafy,
                    report,
                    &mut unresolved_by_owner,
                    &mut unresolved_at,
                );
            } else if s.kind == SiteKind::Dyn {
                report.sites_with_targets += 1;
            }
        }
        let Some(pairs) = pairs else { continue };
        emit(
            s,
            (from, file),
            &reach,
            pairs,
            &timers_of,
            &mut edges,
            &mut timers,
        );
    }
    (edges, timers, unresolved_at, unresolved_by_owner)
}

/// A site's reach, and its edges' (source, target) pairs when it reaches other functions.
fn site_pairs<'h>(
    tus: &[crate::parse::Tu],
    ix: &Index,
    held: &'h Slots,
    bindings: &Bindings,
    (from, unit, s): (usize, usize, &Site),
    attribute_spawns: bool,
) -> (Vec<Reach<'h>>, Option<Vec<(usize, usize)>>) {
    let (reach, field_dispatch) = candidates(ix, held, bindings, (from, unit), s, tus[unit].c);
    let mut targets: Vec<usize> = reach.iter().map(|r| r.0).filter(|t| *t != from).collect();
    targets.sort_unstable();
    targets.dedup();
    if targets.is_empty() {
        return (reach, None);
    }
    let mut pairs = Vec::new();
    // the tests' pass also gives a thread start to whoever handed in the function: a test's
    // callback run by production's thread starter is reached from the test, not from production
    if (s.kind == SiteKind::Dyn || (attribute_spawns && s.kind == SiteKind::Spawn))
        && !s.in_lambda
        && !field_dispatch
    {
        for v in &s.from {
            pairs.extend(bindings.attributed(ix, held, from, unit, v));
        }
    }
    if pairs.is_empty() {
        pairs.extend(targets.into_iter().map(|t| (from, t)));
    }
    dedup(&mut pairs);
    (reach, Some(pairs))
}

fn count_site(report: &mut Report, s: &Site, file: &str) {
    match s.kind {
        SiteKind::Dyn => report.sites += 1,
        SiteKind::Spawn => report.spawns += 1,
        SiteKind::Call => report.library_calls += 1,
    }
    if s.inline_timer {
        report
            .inline_timers
            .push(format!("TIMER {file}:{}", s.at.line));
    }
}

fn timer_periods(tus: &[crate::parse::Tu], ix: &Index) -> FxHashMap<usize, Option<u64>> {
    let mut timers_of: FxHashMap<usize, Option<u64>> = FxHashMap::default();
    for (unit, tu) in ix.units(tus) {
        for (o, p) in &tu.indirect.timers {
            if let Some(i) = ix.owner(o, unit) {
                timers_of.insert(i, *p);
            }
        }
    }
    timers_of
}

fn ordered_sites<'t>(
    tus: &'t [crate::parse::Tu],
    ix: &Index,
    ctors: &FxHashSet<&str>,
) -> Vec<(usize, usize, &'t Site)> {
    let mut sites: Vec<(usize, usize, &Site)> = Vec::new();
    let mut seen = FxHashSet::default();
    for (unit, tu) in ix.units(tus) {
        for s in &tu.indirect.sites {
            if rejected(s, ctors) {
                continue;
            }
            let Some(from) = ix.owner(tu.indirect.owner(s.owner), unit) else {
                continue;
            };
            if seen.insert((from, s.at, s.kind)) {
                sites.push((from, unit, s));
            }
        }
    }
    sites.sort_by_key(|(from, _, s)| (*from, s.at, s.kind));
    sites
}

fn candidates<'h>(
    ix: &Index,
    held: &'h Slots,
    bindings: &Bindings,
    (from, unit): (usize, usize),
    s: &Site,
    c: bool,
) -> (Vec<Reach<'h>>, bool) {
    let mut reach: Vec<Reach> = Vec::new();
    let field = match s.from.as_slice() {
        [v] if c && s.kind == SiteKind::Dyn => bindings.field_dispatch(ix, held, from, unit, v),
        _ => None,
    };
    let field_dispatch = field.is_some();
    if let Some(targets) = field {
        reach = targets;
    } else {
        for v in &s.from {
            reach.extend(held_of(ix, held, v, from, unit));
        }
    }
    for c in &s.moved {
        for t in ix.targets(&c.usr, c.dynamic, Some(from), unit) {
            reach.push((t, None, !c.inferred));
        }
    }
    reach.sort();
    reach.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    (reach, field_dispatch)
}

fn unresolved(
    s: &Site,
    (from, file): (usize, &str),
    leafy: &FxHashSet<&str>,
    report: &mut Report,
    unresolved_by_owner: &mut HashMap<usize, u32>,
    unresolved_at: &mut Vec<String>,
) {
    let leaf = !s.from.is_empty()
        && s.from.iter().all(|v| match v {
            Val::Slot(k) | Val::Member { field: k, .. } => leafy.contains(k.as_str()),
            v => *v == Val::Leaf,
        });
    if s.kind != SiteKind::Call && !(s.lambda && s.moved.is_empty()) && !leaf {
        report.unresolved += 1;
        *unresolved_by_owner.entry(from).or_insert(0) += 1;
        unresolved_at.push(format!("{file}:{} {}", s.at.line, s.what));
    }
}

fn emit(
    s: &Site,
    (from, file): (usize, &str),
    reach: &[Reach],
    pairs: Vec<(usize, usize)>,
    timers_of: &FxHashMap<usize, Option<u64>>,
    edges: &mut Vec<Found>,
    timers: &mut Vec<Timer>,
) {
    let via = match s.kind {
        SiteKind::Dyn => via(s, reach),
        SiteKind::Call if s.callback => Some(format!(
            "callback:{}",
            s.name.as_deref().unwrap_or("external")
        )),
        _ => None,
    };
    for (source, t) in pairs.into_iter().filter(|(src, t)| src != t) {
        let (kind, inferred) = match s.kind {
            SiteKind::Dyn => (EdgeKind::Dyn, true),
            SiteKind::Spawn => {
                let direct = reach.iter().filter(|r| r.0 == t).all(|r| r.2);
                (EdgeKind::Spawn, !direct)
            }
            SiteKind::Call => (EdgeKind::Call, s.callback),
        };
        edges.push(Found {
            from: source,
            to: t,
            kind,
            via: via.clone(),
            inferred,
            // the site's place, for an edge that starts in the function the site is in
            at: (source == from).then_some(s.at),
        });
        if s.kind == SiteKind::Spawn
            && let Some(p) = timers_of.get(&t)
            && !timers.iter().any(|x| x.root == t)
        {
            timers.push(Timer {
                root: t,
                period: *p,
                reg: format!("{file}:{}", s.at.line),
            });
        }
    }
}

/// `via` of a call through a value: a table, a container's element, the slot.
fn via(s: &Site, reach: &[Reach]) -> Option<String> {
    if let Some((_, Some(t), _)) = reach.first()
        && reach.iter().all(|r| r.1 == Some(t))
    {
        return Some(format!("{t} 표"));
    }
    if let Some(x) = &s.elem {
        return Some(format!("{x} 콜백"));
    }
    let n = s.name.as_ref()?;
    Some(if s.callback {
        format!("{n} 콜백")
    } else {
        format!("{n} 함수 포인터")
    })
}
