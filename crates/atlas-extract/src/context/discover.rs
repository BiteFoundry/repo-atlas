use super::*;

impl DiscoverResult {
    /// Index of `target` among `v`'s discovered contexts (a collapsed group's single context).
    pub(super) fn lookup_ctx_idx(&self, v: usize, target: Option<FnContext>) -> Option<usize> {
        let Self {
            fn_contexts,
            collapsed,
            ..
        } = self;
        let mut fc = target?;
        if collapsed.contains(&(v, fc.closure)) {
            fc = FnContext {
                closure: Some(fc.closure?),
                ..Default::default()
            };
        }
        fn_contexts
            .get(&v)
            .and_then(|l| l.iter().position(|x| *x == fc))
    }
}

#[derive(Default)]
struct Worklist {
    groups: BTreeMap<Group, Vec<FnContext>>,
    collapsed: HashSet<Group>,
    queue: VecDeque<(Group, usize)>,
}

impl Worklist {
    fn register(&mut self, v: usize, mut fc: FnContext) {
        let Self {
            groups,
            collapsed,
            queue,
        } = self;
        let group = (v, fc.closure);
        if collapsed.contains(&group) {
            return;
        }
        let list = groups.entry(group).or_default();
        if list.contains(&fc) {
            return;
        }
        if list.len() >= CTX_MAX {
            list.clear();
            collapsed.insert(group);
            fc = FnContext {
                closure: fc.closure,
                ..Default::default()
            };
            if fc.is_empty() {
                return;
            }
        }
        let idx = list.len();
        list.push(fc);
        queue.push_back((group, idx));
    }

    fn propagate(&mut self, eval: &ContextEval<'_>, edges: &[Edge]) {
        let out_edges = &eval.ix.out_edges;
        while let Some((group @ (u, _), cidx)) = self.queue.pop_front() {
            let Some(fc) = self.groups.get(&group).and_then(|l| l.get(cidx)).cloned() else {
                continue;
            };
            let Some(outs) = out_edges.get(&u) else {
                continue;
            };
            for &(ei, v) in outs {
                for next_fc in eval
                    .eval_call_targets(edges, u, v, ei, Some(&fc))
                    .into_iter()
                    .flatten()
                {
                    self.register(v, next_fc);
                }
            }
        }
    }
}

/// Phase 2: discovers reachable `(fn_def, FnContext)` pairs via bounded worklist fixed-point.
pub(super) fn discover_contexts(eval: &ContextEval<'_>, edges: &[Edge]) -> DiscoverResult {
    let graph = eval.input.graph;
    let out_edges = &eval.ix.out_edges;
    let mut work = Worklist::default();
    // 2a. Seed from unconstrained `(u, None)` across all graph functions.
    for &u in graph {
        let Some(outs) = out_edges.get(&u) else {
            continue;
        };
        for &(ei, v) in outs {
            for fc in eval
                .eval_call_targets(edges, u, v, ei, None)
                .into_iter()
                .flatten()
            {
                work.register(v, fc);
            }
        }
    }

    let helper_collapsed = seed_test_helpers(eval, &mut work);
    work.propagate(eval, edges);
    let Worklist {
        groups, collapsed, ..
    } = work;
    let mut fn_contexts: HashMap<usize, Vec<FnContext>> = HashMap::new();
    for ((u, _), contexts) in groups {
        fn_contexts.entry(u).or_default().extend(contexts);
    }
    DiscoverResult {
        fn_contexts,
        collapsed,
        helper_collapsed,
    }
}

fn seed_test_helpers(eval: &ContextEval<'_>, work: &mut Worklist) -> HashSet<usize> {
    let defs = eval.input.ctx.defs;
    let test_calls = &eval.ix.test_calls;
    // 2b. Seed generic/dyn/channel contexts from Role::Test and Role::TestOnly callers,
    //     propagating through Role::TestOnly helpers so generic test helpers preserve concrete types.
    let mut helpers = Helpers::default();

    let test_out_targets = helpers.seed(eval);
    while let Some((f, hc_idx)) = helpers.queue.pop_front() {
        let fc_opt = hc_idx.and_then(|i| helpers.contexts.get(&f)?.get(i).cloned());
        if hc_idx.is_some() && fc_opt.is_none() {
            continue;
        }
        let Some(targets) = test_out_targets.get(&f) else {
            continue;
        };
        for &to in targets {
            let Some(calls) = test_calls.get(&(f, to)) else {
                continue;
            };
            let nexts = eval.eval_direct_calls(f, to, calls, fc_opt.as_ref());
            match defs[to].role {
                Role::Graph => {
                    for fc in nexts.into_iter().flatten() {
                        work.register(to, fc);
                    }
                }
                Role::TestOnly => {
                    helpers.register(to, nexts);
                }
                Role::Test => {}
            }
        }
    }

    helpers.collapsed
}

#[derive(Default)]
struct Helpers {
    contexts: HashMap<usize, Vec<FnContext>>,
    collapsed: HashSet<usize>,
    queue: VecDeque<(usize, Option<usize>)>,
}

impl Helpers {
    fn seed(&mut self, eval: &ContextEval<'_>) -> HashMap<usize, Vec<usize>> {
        let defs = eval.input.ctx.defs;
        let test_calls = &eval.ix.test_calls;
        let mut test_out_targets: HashMap<usize, Vec<usize>> = HashMap::new();
        for &(from, to) in test_calls.keys() {
            test_out_targets.entry(from).or_default().push(to);
        }
        for targets in test_out_targets.values_mut() {
            targets.sort_unstable();
            targets.dedup();
        }

        for (f, d) in defs.iter().enumerate() {
            if d.role != Role::Graph && test_out_targets.contains_key(&f) {
                self.queue.push_back((f, None));
            }
        }

        test_out_targets
    }

    fn register(&mut self, to: usize, nexts: Vec<Option<FnContext>>) {
        if self.collapsed.contains(&to) {
            return;
        }
        for fc in nexts.into_iter().flatten() {
            let list = self.contexts.entry(to).or_default();
            if list.contains(&fc) {
                continue;
            }
            if list.len() >= CTX_MAX {
                list.clear();
                self.collapsed.insert(to);
                break;
            }
            let idx = list.len();
            list.push(fc);
            self.queue.push_back((to, Some(idx)));
        }
    }
}
