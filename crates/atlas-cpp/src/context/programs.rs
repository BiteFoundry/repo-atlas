use super::*;

type Job = (usize, Vec<usize>, bool);
type Cuts = (usize, Nodes, Nodes);
/// What a program's solution depends on: its root's executables, whether the root is a
/// library's, and the seeds of what it makes when it knows that (a [`Job`]'s `makes`).
type Key = (Vec<usize>, bool, Option<Vec<usize>>);
type Solution = (Nodes, Nodes, Nodes);

pub(super) struct Programs<'a> {
    pub programs: FxIndexSet<Cuts>,
    pub mains: FxHashMap<usize, usize>,
    pub lib_roots: FxHashSet<usize>,
    pub open_pid: Option<usize>,
    pub test_pids: FxHashMap<&'a str, usize>,
}

impl<'a> Programs<'a> {
    pub(super) fn solve(
        graph: &Graph<'a>,
        owners: &Owners<'a>,
        commands: &[Command],
        tests: &[Test],
        jobs: usize,
    ) -> Self {
        let p = graph.p;
        let by_id: Ids = p
            .targets
            .list
            .iter()
            .enumerate()
            .map(|(i, t)| (&t.id, i))
            .collect();
        let (found, mut lib_roots) = command_jobs(p, &graph.ids, &owners.owners, commands);
        // a job's solution depends on its root only through its key: one solve for each
        let mut keys = FxIndexSet::default();
        let roots: Vec<(usize, usize)> = (found.into_iter())
            .map(|(root, seeds, makes)| {
                let exes = (owners.owners[root].iter().copied())
                    .filter(|&t| p.targets.list[t].executable)
                    .collect();
                let key = (exes, lib_roots.contains(&root), makes.then_some(seeds));
                (root, keys.insert_full(key).0)
            })
            .collect();
        let solved = in_runs(keys.len(), jobs, |k| {
            solve_program(&keys[k], graph, owners, &by_id)
        });
        let mut closures = FxIndexSet::default();
        let mut programs = FxIndexSet::default();
        let mut mains = FxHashMap::default();
        let mut lids = vec![None; keys.len()];
        let mut pids = vec![None; keys.len()];
        for (root, k) in roots {
            let (linked, denied, live) = &solved[k];
            let lid = *lids[k].get_or_insert_with(|| closures.insert_full(linked.clone()).0);
            // a library root that reaches no executable's code needs no state
            if !denied.is_empty() && (!lib_roots.contains(&root) || live.contains(&root)) {
                let pid = *pids[k].get_or_insert_with(|| {
                    (programs.insert_full((lid, denied.clone(), live.clone()))).0
                });
                mains.insert(root, pid);
            }
        }
        // A caller that arrives at a library root without a program enters the open one, which cuts
        // nothing: only a search starting at the root itself is narrowed.
        lib_roots.retain(|r| mains.contains_key(r));
        let open_pid = (!lib_roots.is_empty()).then(|| {
            programs
                .insert_full((usize::MAX, Nodes::new(), Nodes::new()))
                .0
        });
        let test_pids = test_programs(graph, owners, &by_id, tests, (&mut programs, jobs));
        Self {
            programs,
            mains,
            lib_roots,
            open_pid,
            test_pids,
        }
    }
}

/// `f(k)` for each `k` in `0..n`, in order: a run of them on each of `jobs` threads.
fn in_runs<T: Send>(n: usize, jobs: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if n < 2 || jobs < 2 {
        return (0..n).map(f).collect();
    }
    let per = n.div_ceil(jobs);
    let f = &f;
    std::thread::scope(|s| {
        let runs: Vec<_> = (0..n)
            .step_by(per)
            .map(|start| s.spawn(move || (start..n.min(start + per)).map(f).collect::<Vec<_>>()))
            .collect();
        runs.into_iter()
            .flat_map(|run| run.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    })
}

fn command_jobs(
    p: &Placed,
    ids: &Ids,
    owners: &[Vec<usize>],
    commands: &[Command],
) -> (Vec<Job>, FxHashSet<usize>) {
    let executable = |t: &usize| p.targets.list[*t].executable;
    // each executable's mains: the roots of its `bin:` commands
    let mut mains_of: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
    for c in commands.iter().filter(|c| c.id.starts_with("bin:")) {
        let root = ids[&c.root];
        for &t in &owners[root] {
            if executable(&t) {
                mains_of.entry(t).or_default().push(root);
            }
        }
    }
    // A `bin:` main enters its program alone. A handler only executables compile runs after
    // their mains; without a main for each, only their links narrow it. A root another kind of
    // entry (an FFI export) also starts stays open to every consumer; one only libraries compile
    // loses what executables alone define, for a search that starts there.
    let after_main = |c: &Command| {
        matches!(
            c.group.as_str(),
            "CLI" | "HTTP API" | "gRPC" | "내부 트리거"
        )
    };
    let open: FxHashSet<_> = commands
        .iter()
        .filter(|c| !c.id.starts_with("bin:") && !after_main(c))
        .map(|c| ids[&c.root])
        .collect();
    let mut entered = FxHashSet::default();
    let mut lib_roots = FxHashSet::default();
    let mut jobs = Vec::new();
    for c in commands {
        let root = ids[&c.root];
        let exes = &owners[root];
        if !entered.insert(root) {
            continue;
        }
        if c.id.starts_with("bin:") {
            jobs.push((root, vec![root], true));
        } else if !open.contains(&root) && !exes.is_empty() && exes.iter().all(executable) {
            let mut seeds: Vec<_> = exes
                .iter()
                .flat_map(|t| mains_of.get(t))
                .flatten()
                .copied()
                .collect();
            seeds.push(root);
            jobs.push((root, seeds, exes.iter().all(|t| mains_of.contains_key(t))));
        } else if open.contains(&root) && exes.iter().any(|t| !executable(t)) {
            jobs.push((root, vec![root], false));
            lib_roots.insert(root);
        }
    }
    (jobs, lib_roots)
}

// A program's linked targets, the edges it cuts and the live callers of those, each read
// from the shared graph alone.
fn solve_program(
    (executables, lib, seeds): &Key,
    graph: &Graph,
    ownership: &Owners,
    by_id: &Ids,
) -> Solution {
    let p = graph.p;
    let owners = &ownership.owners;
    let executable = |t: &usize| p.targets.list[*t].executable;
    let mut linked = Nodes::new();
    if executables.is_empty() {
        linked.extend(0..p.targets.list.len());
    } else {
        expand(&mut linked, executables.iter().copied(), |u, q| {
            for id in &p.targets.list[u].links {
                q.push(by_id[id]);
            }
        });
    }
    let outside = if *lib {
        (owners.iter())
            .map(|of| !of.is_empty() && of.iter().all(executable))
            .collect()
    } else {
        ownership.outside(&linked, false)
    };
    let foreign = |v: usize| outside[v];
    // Without a main for each executable, what its handler makes is unknown.
    let mut made = Nodes::new();
    if let Some(seeds) = seeds {
        let queue = initializers(seeds, graph, ownership, &linked, &foreign, &mut made);
        propagate(graph, ownership, &foreign, &mut made, queue);
    }
    let Graph {
        pairs,
        classes,
        incoming,
        ..
    } = graph;
    let mut denied = Nodes::new();
    let mut sensitive = Vec::new();
    for (i, &(u, v)) in pairs.iter().enumerate() {
        let unmade = seeds.is_some() && classes[i].is_some_and(|c| !made.contains(&c));
        if !foreign(u) && (foreign(v) || unmade) {
            denied.insert(i);
            sensitive.push(u);
        }
    }
    let mut live = Nodes::new();
    if !denied.is_empty() {
        expand(&mut live, sensitive, |v, q| {
            q.extend(incoming[v].iter().copied().filter(|&u| !foreign(u)))
        });
    }
    (linked, denied, live)
}

fn initializers<'a>(
    seeds: &[usize],
    graph: &Graph,
    ownership: &Owners<'a>,
    linked: &Nodes,
    foreign: &impl Fn(usize) -> bool,
    made: &mut Nodes,
) -> Vec<Entry<'a>> {
    let Owners {
        tus,
        test_units,
        by_usr,
        ..
    } = ownership;
    let prod = |unit: usize| !test_units.get(unit).copied().unwrap_or(false);
    let mut queue = Vec::new();
    queue.extend(seeds.iter().map(|&s| (s, None, None)));
    for (i, tu) in tus.iter().enumerate() {
        let owners = &graph.p.unit_owners[i];
        if prod(i) && (owners.is_empty() || owners.iter().any(|t| linked.contains(t))) {
            let first = ownership.made_first[i].iter().copied();
            expand(made, first, |u, q| ownership.children(u, q));
            // what namespace-scope initializers and constructor attributes run first
            let init = tu
                .poly
                .init_calls
                .iter()
                .flat_map(|u| by_usr.get(u.as_str()));
            queue.extend(
                init.flatten()
                    .copied()
                    .filter(|&n| !foreign(n))
                    .map(|n| (n, None, None)),
            );
        }
    }
    queue
}

fn propagate<'a>(
    graph: &Graph<'a>,
    ownership: &Owners<'a>,
    foreign: &impl Fn(usize) -> bool,
    made: &mut Nodes,
    mut queue: Vec<Entry<'a>>,
) {
    let Graph {
        outgoing,
        pairs,
        classes,
        ..
    } = graph;
    let makers = &ownership.makers;
    let mut waiting: FxHashMap<_, Vec<Entry>> = FxHashMap::default();
    let mut seen = FxHashSet::default();
    while let Some(entry @ (u, recv, tpl)) = queue.pop() {
        if !seen.insert(entry) {
            continue;
        }
        expand(made, makers[u].iter().copied(), |c, stack| {
            ownership.children(c, stack);
            if let Some(ready) = waiting.remove(&c) {
                queue.extend(ready);
            }
        });
        for &i in &outgoing[u] {
            if foreign(pairs[i].1) {
                continue;
            }
            let dest = match classes[i].filter(|c| !made.contains(c)) {
                Some(c) => waiting.entry(c).or_default(),
                None => &mut queue,
            };
            graph.visit_entries(i, recv, tpl, |e| dest.push(e));
        }
    }
}

// A CMake test target's program cuts, by its links alone, what it does not link; targets
// that cut the same edges share one.
fn test_programs<'a>(
    graph: &Graph<'a>,
    owners: &Owners,
    by_id: &Ids,
    tests: &[Test],
    (programs, jobs): (&mut FxIndexSet<Cuts>, usize),
) -> FxHashMap<&'a str, usize> {
    let p = graph.p;
    let mut test_pids = FxHashMap::default();
    if !p.targets.from_cmake {
        return test_pids;
    }
    let tested: FxHashSet<&str> = tests.iter().filter_map(|t| t.krate.as_deref()).collect();
    // targets that link the same cut the same: one solve for each set, on `jobs` threads
    let mut linked_sets = FxIndexSet::default();
    let mut of_target = Vec::new();
    for (ti, target) in p.targets.list.iter().enumerate() {
        if !tested.contains(target.name.as_str()) {
            continue;
        }
        let mut linked = Nodes::new();
        expand(&mut linked, [ti], |u, q| {
            q.extend(p.targets.list[u].links.iter().map(|id| by_id[id]))
        });
        of_target.push((target.name.as_str(), linked_sets.insert_full(linked).0));
    }
    let cuts = in_runs(linked_sets.len(), jobs, |k| {
        test_cuts(graph, owners, &linked_sets[k])
    });
    let pids: Vec<Option<usize>> = (cuts.into_iter())
        .map(|c| c.map(|(denied, live)| programs.insert_full((usize::MAX - 1, denied, live)).0))
        .collect();
    for (name, k) in of_target {
        if let Some(pid) = pids[k] {
            test_pids.insert(name, pid);
        }
    }
    test_pids
}

/// What a test target that links `linked` cuts and the live callers of that, if it cuts anything.
fn test_cuts(graph: &Graph, owners: &Owners, linked: &Nodes) -> Option<(Nodes, Nodes)> {
    let Graph {
        pairs, incoming, ..
    } = graph;
    let outside = owners.outside(linked, true);
    let foreign = |v: usize| outside[v];
    let cuts = |&(_, &(u, v)): &(usize, &(usize, usize))| !foreign(u) && foreign(v);
    let denied: Nodes = pairs.iter().enumerate().filter(cuts).map(|c| c.0).collect();
    if denied.is_empty() {
        return None;
    }
    let mut live = Nodes::new();
    expand(&mut live, denied.iter().map(|i| pairs[i].0), |v, q| {
        q.extend(incoming[v].iter().copied().filter(|&u| !foreign(u)))
    });
    Some((denied, live))
}
