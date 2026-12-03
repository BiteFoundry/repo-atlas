//! Program and incoming-receiver restrictions composed with the template call contexts.
use super::*;
use std::collections::VecDeque;

type Nodes = BTreeSet<usize>;
type Entry<'a> = (usize, Option<usize>, Option<&'a str>); // node, receiver's caller, template key

fn expand<T: Copy + Ord>(
    set: &mut BTreeSet<T>,
    seeds: impl IntoIterator<Item = T>,
    mut visit: impl FnMut(T, &mut Vec<T>),
) {
    let mut queue: Vec<_> = seeds.into_iter().collect();
    while let Some(v) = queue.pop() {
        if set.insert(v) {
            visit(v, &mut queue);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    p: &Placed,
    units: &[(String, Unit)],
    tus: &[Tu],
    bases: &HashMap<String, Vec<String>>,
    commands: &[Command],
    edges: &mut Vec<Edge>,
    sites: &[Vec<Site>],
    report: &mut BuildReport,
) {
    let ids: HashMap<_, _> = p.ids.iter().enumerate().map(|(i, id)| (id, i)).collect();
    let pairs: Vec<_> = edges.iter().map(|e| (ids[&e.from], ids[&e.to])).collect();
    let mut outgoing = vec![Vec::new(); ids.len()];
    let mut incoming = outgoing.clone();
    for (i, &(u, v)) in pairs.iter().enumerate() {
        outgoing[u].push(i);
        incoming[v].push(u);
    }
    let owners_of = |unit: usize| {
        p.targets
            .by_file
            .get(&units[unit].0)
            .into_iter()
            .flatten()
            .copied()
    };
    let mut owners = Vec::new();
    let mut makers = Vec::new();
    for def in p.merged {
        owners.push(
            def.units
                .iter()
                .copied()
                .flat_map(owners_of)
                .collect::<Nodes>(),
        );
        let mut made = BTreeSet::new();
        for &unit in &def.units {
            made.extend(tus[unit].poly.made_in(&def.def.usr));
        }
        makers.push(made);
    }
    let mut contents: HashMap<_, BTreeSet<_>> = HashMap::new();
    let mut methods = HashMap::new();
    let mut universe = BTreeSet::new();
    let mut witnessed = Vec::new();
    for tu in tus {
        for (u, xs) in &tu.poly.contains {
            contents.entry(u).or_default().extend(xs);
        }
        methods.extend(&tu.poly.methods);
        witnessed.extend(tu.poly.makers.values().flatten());
    }
    let children =
        |u, stack: &mut Vec<_>| stack.extend(contents.get(u).into_iter().flatten().copied());
    expand(&mut universe, witnessed, children);

    let mut direct = HashSet::new();
    let mut callbacks = HashSet::new();
    for (u, list) in sites.iter().enumerate() {
        for s in list {
            if s.kind == EdgeKind::Call && !s.inferred {
                direct.insert((u, s.to));
            } else if s.kind == EdgeKind::Dyn && s.via.is_some() {
                callbacks.insert((u, s.to));
            }
        }
    }
    let receivers = poly::receiver_blocks(tus, p.merged, bases);
    // A concrete subclass no unit constructs is outside the universe, yet still never made.
    let concrete = poly::concrete(tus);
    let mut classes = Vec::new();
    let mut ordinary = Vec::new();
    for (e, &(u, v)) in edges.iter().zip(&pairs) {
        let dispatch = e.kind == EdgeKind::Dyn && !direct.contains(&(u, v));
        // Incoming receivers bind the callee's own virtual calls, not a callback to the same target.
        let virtual_edge = dispatch && e.via.is_none() && !callbacks.contains(&(u, v));
        ordinary.push(virtual_edge);
        let class = methods.get(&p.merged[v].def.usr).map(|m| &m.class);
        // A callback may bind a root's method on an outside object (`std::bind(&C::f, get())`);
        // a concrete subclass's method still runs only on an object the program makes.
        classes.push(class.filter(|c| {
            (virtual_edge && universe.contains(c)) || (dispatch && concrete.contains(c.as_str()))
        }));
    }
    // Both the maker fixed point and the final traversal must follow the same receiver paths.
    let entries = |i: usize, caller: Option<usize>, template: Option<&str>| {
        let (u, v) = pairs[i];
        let blocked = ordinary[i]
            && caller
                .and_then(|c| receivers.get(&(c, u)))
                .is_some_and(|set| set.contains(&p.merged[v].def.usr));
        let next = receivers.contains_key(&(u, v)).then_some(u);
        edges[i]
            .step_ctx(template)
            .into_iter()
            .filter(move |_| !blocked)
            .map(move |tpl| (v, next, tpl))
    };
    let by_id: HashMap<_, _> = p
        .targets
        .list
        .iter()
        .enumerate()
        .map(|(i, t)| (&t.id, i))
        .collect();
    let mut closures = IndexSet::new();
    let mut programs = IndexSet::new();
    let mut mains = HashMap::new();
    for cmd in commands.iter().filter(|c| c.id.starts_with("bin:")) {
        let root = ids[&cmd.root];
        let mut executables = owners[root]
            .iter()
            .copied()
            .filter(|&t| p.targets.list[t].executable)
            .peekable();
        let mut linked = Nodes::new();
        if executables.peek().is_some() {
            expand(&mut linked, executables, |u, q| {
                for id in &p.targets.list[u].links {
                    q.push(by_id[id]);
                }
            });
        } else {
            linked.extend(0..p.targets.list.len());
        }
        let (lid, _) = closures.insert_full(linked);
        let linked = &closures[lid];
        let foreign = |v: usize| !owners[v].is_empty() && owners[v].is_disjoint(linked);
        let mut made = BTreeSet::new();
        for (i, tu) in tus.iter().enumerate() {
            if owners_of(i).next().is_none() || owners_of(i).any(|t| linked.contains(&t)) {
                expand(&mut made, tu.poly.made_in(""), children);
            }
        }
        let mut waiting: HashMap<_, Vec<Entry>> = HashMap::new();
        let mut queue = vec![(root, None, None)];
        let mut seen = HashSet::new();
        while let Some(entry @ (u, caller, tpl)) = queue.pop() {
            if !seen.insert(entry) {
                continue;
            }
            expand(&mut made, makers[u].iter().copied(), |c, stack| {
                children(c, stack);
                if let Some(ready) = waiting.remove(c) {
                    queue.extend(ready);
                }
            });
            for &i in &outgoing[u] {
                if foreign(pairs[i].1) {
                    continue;
                }
                let dest = entries(i, caller, tpl);
                if let Some(c) = classes[i].filter(|c| !made.contains(c)) {
                    waiting.entry(c).or_default().extend(dest);
                } else {
                    queue.extend(dest);
                }
            }
        }
        let mut denied = Nodes::new();
        let mut sensitive = Vec::new();
        for (i, &(u, v)) in pairs.iter().enumerate() {
            if !foreign(u) && (foreign(v) || classes[i].is_some_and(|c| !made.contains(c))) {
                denied.insert(i);
                sensitive.push(u);
            }
        }
        if denied.is_empty() {
            continue;
        }
        let mut live = Nodes::new();
        expand(&mut live, sensitive, |v, q| {
            q.extend(incoming[v].iter().copied().filter(|&u| !foreign(u)))
        });
        let (pid, _) = programs.insert_full((lid, denied, live));
        mains.insert(root, pid);
    }
    if programs.is_empty() && receivers.is_empty() {
        return;
    }

    // Start from every library base state. Carry a program only to live predecessors of a
    // distinction. A receiver applies at the next callee, and template keys follow step_ctx.
    let mut queue: VecDeque<_> = (0..ids.len())
        .map(|u| ((u, None, None), None, None::<String>))
        .collect();
    let mut states = IndexSet::new();
    let mut rules = vec![Vec::new(); edges.len()];
    let mut guarded = vec![false; edges.len()];
    let mut remove = Nodes::new();
    while let Some(((u, caller, tpl), program, from)) = queue.pop_front() {
        let pid = program.or_else(|| mains.get(&u).copied());
        for &i in &outgoing[u] {
            if pid.is_some_and(|p| programs[p].1.contains(&i)) {
                guarded[i] = true;
                // Base always traverses a present edge. A binary main is its own program entry.
                if from.is_none() {
                    remove.insert(i);
                }
                continue;
            }
            let mut dest = entries(i, caller, tpl).peekable();
            guarded[i] |= dest.peek().is_none();
            for entry @ (v, recv, tpl) in dest {
                let program = pid.filter(|&p| programs[p].2.contains(&v));
                let to = (program.is_some() || recv.is_some() || tpl.is_some()).then(|| {
                    let (id, new) = states.insert_full((entry, program));
                    let label = format!("cpp:{id}");
                    if new {
                        queue.push_back((entry, program, Some(label.clone())));
                    }
                    label
                });
                rules[i].push(EdgeContext {
                    from: from.clone(),
                    to,
                });
            }
        }
    }
    for (i, (edge, mut rules)) in edges.iter_mut().zip(rules).enumerate() {
        if guarded[i] && rules.iter().all(|r| r.from.is_none()) {
            // Base-only rules are wildcards for specialized callers. An unentered source
            // preserves the base path while requiring an exact match for specialized callers.
            rules.push(EdgeContext {
                from: Some("cpp:open".into()),
                to: None,
            });
        }
        edge.ctx = (guarded[i] || rules.iter().any(|r| r.to.is_some())).then_some(rules);
    }
    let mut index = 0;
    edges.retain(|e| {
        let keep = !remove.contains(&index);
        index += 1;
        if !keep {
            *report.edges.get_mut(e.kind.as_str()).expect("counted edge") -= 1;
            report.inferred_edges -= usize::from(e.conf == Some(Confidence::Inferred));
        }
        keep
    });
}
