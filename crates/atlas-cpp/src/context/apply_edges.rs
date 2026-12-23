use super::*;

type States<'a> = FxIndexSet<(Entry<'a>, Option<usize>)>;
type Queue<'a> = VecDeque<(Entry<'a>, Option<usize>, Option<u32>)>;

/// A rule of an edge as state ids: the `(from, to)` of its `EdgeContext`, `cpp:<id>` once kept.
type Rule = (Option<u32>, Option<u32>);

pub(super) struct Rules {
    /// by edge, each edge's in the order they were found
    rules: Lists<Rule>,
    /// how many states the ids are of
    states: usize,
    guarded: Vec<bool>,
    cut: Nodes,
}

pub(super) fn trace(graph: &Graph, plan: &Programs, tests: &mut [Test]) -> Rules {
    let Graph {
        ids,
        edges,
        outgoing,
        ..
    } = graph;
    let Programs {
        programs,
        mains,
        lib_roots,
        open_pid,
        ..
    } = plan;
    // Start from every library base state. Carry a program only to live predecessors of a
    // distinction and to other entries, which then keep it. A receiver applies at the next
    // callee, and template keys follow step_ctx.
    let mut queue: VecDeque<_> = (0..ids.len())
        .map(|u| ((u, None, None), None, None::<u32>))
        .collect();
    let mut states = States::default();
    enter_tests(tests, ids, plan, &mut states, &mut queue);
    let mut rules: Vec<(usize, Rule)> = Vec::with_capacity(edges.len());
    let mut guarded = vec![false; edges.len()];
    let mut cut = Nodes::new();
    while let Some(((u, recv, tpl), program, from)) = queue.pop_front() {
        let pid = program.or_else(|| mains.get(&u).copied());
        for &i in &outgoing[u] {
            if pid.is_some_and(|p| programs[p].1.contains(&i)) {
                guarded[i] = true;
                // Base always traverses a present edge: an entry's base cuts it, unless a
                // specialized state still takes it.
                if from.is_none() {
                    cut.insert(i);
                }
                continue;
            }
            let mut entered = false;
            graph.visit_entries(i, recv, tpl, |entry @ (v, recv, tpl)| {
                entered = true;
                let program = pid
                    .filter(|&p| programs[p].2.contains(&v) || mains.contains_key(&v))
                    .or_else(|| open_pid.filter(|_| lib_roots.contains(&v)));
                let to = (program.is_some() || recv.is_some() || tpl.is_some()).then(|| {
                    let (id, new) = states.insert_full((entry, program));
                    let id = u32::try_from(id).expect("fewer than 2^32 states");
                    if new {
                        queue.push_back((entry, program, Some(id)));
                    }
                    id
                });
                rules.push((i, (from, to)));
            });
            guarded[i] |= !entered;
        }
    }
    Rules {
        rules: Lists::new(edges.len(), rules.iter().copied()),
        states: states.len(),
        guarded,
        cut,
    }
}

fn enter_tests<'a>(
    tests: &mut [Test],
    ids: &Ids,
    plan: &Programs,
    states: &mut States<'a>,
    queue: &mut Queue<'a>,
) {
    let Programs {
        programs,
        mains,
        lib_roots,
        open_pid,
        test_pids,
    } = plan;
    // A test enters its target's program where that cuts something below the entry, and the open
    // one at a library root otherwise. An entry that is a `bin:` main keeps that main's program.
    for t in tests.iter_mut() {
        let test_pid = t.krate.as_deref().and_then(|k| test_pids.get(k)).copied();
        let mut entry_ctx = Vec::new();
        for id in t.entry.iter().flatten() {
            let node = ids[id];
            if mains.contains_key(&node) && !lib_roots.contains(&node) {
                continue;
            }
            let pid = test_pid
                .filter(|&p| programs[p].2.contains(&node))
                .or(open_pid.filter(|_| lib_roots.contains(&node)));
            if pid.is_some() {
                let (state, new) = states.insert_full(((node, None, None), pid));
                if new {
                    let id = u32::try_from(state).expect("fewer than 2^32 states");
                    queue.push_back(((node, None, None), pid, Some(id)));
                }
                entry_ctx.push(TestEntryCtx {
                    entry: id.clone(),
                    ctx: vec![format!("cpp:{state}")],
                });
            }
        }
        t.entry_ctx = (!entry_ctx.is_empty()).then_some(entry_ctx);
    }
}

impl Rules {
    pub(super) fn apply(self, edges: &mut Vec<Edge>, report: &mut BuildReport) {
        let Self {
            rules,
            states,
            guarded,
            cut,
        } = self;
        let labels: Vec<String> = (0..states).map(|s| format!("cpp:{s}")).collect();
        let label = |state: Option<u32>| state.map(|s| labels[s as usize].clone());
        let ctx_of = |i: usize| {
            let rules = &rules[i];
            if !guarded[i] && rules.iter().all(|r| r.1.is_none()) {
                return None;
            }
            let open = guarded[i] && rules.iter().all(|r| r.0.is_none());
            let mut ctx: Vec<EdgeContext> = Vec::with_capacity(rules.len() + usize::from(open));
            ctx.extend(rules.iter().map(|&(from, to)| EdgeContext {
                from: label(from),
                to: label(to),
            }));
            if open {
                // Base-only rules are wildcards for specialized callers. An unentered source
                // preserves the base path while requiring an exact match for specialized callers.
                ctx.push(EdgeContext {
                    from: Some("cpp:open".into()),
                    to: None,
                });
            }
            Some(ctx)
        };
        // each edge's on the machine's threads
        let ctxs = atlas_common::par::map(edges.len(), |i| rules[i].len(), ctx_of);
        for (edge, ctx) in edges.iter_mut().zip(ctxs) {
            edge.ctx = ctx;
        }
        let mut index = 0;
        edges.retain(|e| {
            let keep = !(rules[index].is_empty() && cut.contains(&index));
            index += 1;
            if !keep {
                *report.edges.get_mut(e.kind.as_str()).expect("counted edge") -= 1;
                report.inferred_edges -= usize::from(e.conf == Some(Confidence::Inferred));
            }
            keep
        });
    }
}
