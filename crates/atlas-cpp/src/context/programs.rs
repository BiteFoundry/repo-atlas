use super::*;

type Job = (usize, Vec<usize>, bool);
type Cuts = (usize, Nodes, Nodes);
type Solution = (usize, Nodes, Nodes, Nodes);

pub(super) struct Programs<'a> {
    pub programs: IndexSet<Cuts>,
    pub mains: HashMap<usize, usize>,
    pub lib_roots: HashSet<usize>,
    pub open_pid: Option<usize>,
    pub test_pids: HashMap<&'a str, usize>,
}

impl<'a> Programs<'a> {
    pub(super) fn solve(
        graph: &Graph<'a>,
        owners: &Owners<'a>,
        commands: &[Command],
        tests: &[Test],
    ) -> Self {
        let p = graph.p;
        let by_id: HashMap<_, _> = p
            .targets
            .list
            .iter()
            .enumerate()
            .map(|(i, t)| (&t.id, i))
            .collect();
        let (jobs, mut lib_roots) = command_jobs(p, &graph.ids, &owners.owners, commands);
        let program = |job: &Job| solve_program(job, graph, owners, &by_id, &lib_roots);
        // the programs at once, a run of them per core, taken in the commands' order
        let solved: Vec<_> = if jobs.len() < 2 {
            jobs.iter().map(&program).collect()
        } else {
            let per = jobs
                .len()
                .div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get()));
            std::thread::scope(|s| {
                let runs: Vec<_> = jobs
                    .chunks(per)
                    .map(|run| s.spawn(|| run.iter().map(&program).collect::<Vec<_>>()))
                    .collect();
                runs.into_iter()
                    .flat_map(|run| run.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                    .collect()
            })
        };
        let mut closures = IndexSet::new();
        let mut programs = IndexSet::new();
        let mut mains = HashMap::new();
        for (root, linked, denied, live) in solved {
            let (lid, _) = closures.insert_full(linked);
            // a library root that reaches no executable's code needs no state
            if !denied.is_empty() && (!lib_roots.contains(&root) || live.contains(&root)) {
                let (pid, _) = programs.insert_full((lid, denied, live));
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
        let test_pids = test_programs(graph, &owners.all_owners, &by_id, tests, &mut programs);
        Self {
            programs,
            mains,
            lib_roots,
            open_pid,
            test_pids,
        }
    }
}

fn command_jobs(
    p: &Placed,
    ids: &Ids,
    owners: &[Nodes],
    commands: &[Command],
) -> (Vec<Job>, HashSet<usize>) {
    let executable = |t: &usize| p.targets.list[*t].executable;
    // each executable's mains: the roots of its `bin:` commands
    let mut mains_of: HashMap<usize, Vec<usize>> = HashMap::new();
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
    let open: HashSet<_> = commands
        .iter()
        .filter(|c| !c.id.starts_with("bin:") && !after_main(c))
        .map(|c| ids[&c.root])
        .collect();
    let mut entered = HashSet::new();
    let mut lib_roots = HashSet::new();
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
    &(root, ref seeds, makes): &Job,
    graph: &Graph,
    ownership: &Owners,
    by_id: &Ids,
    lib_roots: &HashSet<usize>,
) -> Solution {
    let p = graph.p;
    let owners = &ownership.owners;
    let executable = |t: &usize| p.targets.list[*t].executable;
    let mut executables = owners[root].iter().copied().filter(executable).peekable();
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
    let lib = lib_roots.contains(&root);
    let foreign = |v: usize| {
        let of = &owners[v];
        !of.is_empty()
            && if lib {
                of.iter().all(executable)
            } else {
                of.is_disjoint(&linked)
            }
    };
    // Without a main for each executable, what its handler makes is unknown.
    let mut made = BTreeSet::new();
    if makes {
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
        let unmade = makes && classes[i].is_some_and(|c| !made.contains(c));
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
    (root, linked, denied, live)
}

fn initializers<'a>(
    seeds: &[usize],
    graph: &Graph,
    ownership: &Owners<'a>,
    linked: &Nodes,
    foreign: &impl Fn(usize) -> bool,
    made: &mut BTreeSet<&'a String>,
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
            expand(made, tu.poly.made_in(""), |u, q| ownership.children(u, q));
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
    made: &mut BTreeSet<&'a String>,
    mut queue: Vec<Entry<'a>>,
) {
    let Graph {
        outgoing,
        pairs,
        classes,
        ..
    } = graph;
    let makers = &ownership.makers;
    let mut waiting: HashMap<_, Vec<Entry>> = HashMap::new();
    let mut seen = HashSet::new();
    while let Some(entry @ (u, recv, tpl)) = queue.pop() {
        if !seen.insert(entry) {
            continue;
        }
        expand(made, makers[u].iter().copied(), |c, stack| {
            ownership.children(c, stack);
            if let Some(ready) = waiting.remove(c) {
                queue.extend(ready);
            }
        });
        for &i in &outgoing[u] {
            if foreign(pairs[i].1) {
                continue;
            }
            let dest = graph.entries(i, recv, tpl);
            if let Some(c) = classes[i].filter(|c| !made.contains(c)) {
                waiting.entry(c).or_default().extend(dest);
            } else {
                queue.extend(dest);
            }
        }
    }
}

// A CMake test target's program cuts, by its links alone, what it does not link; targets
// that cut the same edges share one.
fn test_programs<'a>(
    graph: &Graph<'a>,
    all_owners: &[Nodes],
    by_id: &Ids,
    tests: &[Test],
    programs: &mut IndexSet<Cuts>,
) -> HashMap<&'a str, usize> {
    let Graph {
        p, pairs, incoming, ..
    } = graph;
    let mut test_pids = HashMap::new();
    if p.targets.from_cmake {
        for (ti, target) in p.targets.list.iter().enumerate() {
            let name = Some(target.name.as_str());
            if !tests.iter().any(|t| t.krate.as_deref() == name) {
                continue;
            }
            let mut linked = Nodes::new();
            expand(&mut linked, [ti], |u, q| {
                q.extend(p.targets.list[u].links.iter().map(|id| by_id[id]))
            });
            let foreign =
                |v: usize| !all_owners[v].is_empty() && all_owners[v].is_disjoint(&linked);
            let cuts = |&(_, &(u, v)): &(usize, &(usize, usize))| !foreign(u) && foreign(v);
            let denied: Nodes = pairs.iter().enumerate().filter(cuts).map(|c| c.0).collect();
            if denied.is_empty() {
                continue;
            }
            let mut live = Nodes::new();
            expand(&mut live, denied.iter().map(|&i| pairs[i].0), |v, q| {
                q.extend(incoming[v].iter().copied().filter(|&u| !foreign(u)))
            });
            let (pid, _) = programs.insert_full((usize::MAX - 1, denied, live));
            test_pids.insert(target.name.as_str(), pid);
        }
    }
    test_pids
}
