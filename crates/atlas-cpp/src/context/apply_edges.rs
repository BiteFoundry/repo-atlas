use super::*;

type States<'a> = IndexSet<(Entry<'a>, Option<usize>)>;
type Queue<'a> = VecDeque<(Entry<'a>, Option<usize>, Option<usize>)>;

/// An edge's rule as state ids: `(from, to)` of its `EdgeContext`, `cpp:<id>` once kept.
type Rule = (Option<usize>, Option<usize>);

pub(super) struct Rules {
    rules: Vec<Vec<Rule>>,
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
        .map(|u| ((u, None, None), None, None::<usize>))
        .collect();
    let mut states = IndexSet::new();
    enter_tests(tests, ids, plan, &mut states, &mut queue);
    let mut rules = vec![Vec::new(); edges.len()];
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
                    if new {
                        queue.push_back((entry, program, Some(id)));
                    }
                    id
                });
                rules[i].push((from, to));
            });
            guarded[i] |= !entered;
        }
    }
    Rules {
        rules,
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
                    queue.push_back(((node, None, None), pid, Some(state)));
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
            guarded,
            cut,
        } = self;
        let remove: Nodes = cut.iter().filter(|&i| rules[i].is_empty()).collect();
        let label = |state: Option<usize>| state.map(|s| format!("cpp:{s}"));
        for (i, (edge, rules)) in edges.iter_mut().zip(rules).enumerate() {
            if !guarded[i] && rules.iter().all(|r| r.1.is_none()) {
                edge.ctx = None;
                continue;
            }
            let mut ctx: Vec<EdgeContext> = (rules.iter())
                .map(|&(from, to)| EdgeContext {
                    from: label(from),
                    to: label(to),
                })
                .collect();
            if guarded[i] && rules.iter().all(|r| r.0.is_none()) {
                // Base-only rules are wildcards for specialized callers. An unentered source
                // preserves the base path while requiring an exact match for specialized callers.
                ctx.push(EdgeContext {
                    from: Some("cpp:open".into()),
                    to: None,
                });
            }
            edge.ctx = Some(ctx);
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
}
