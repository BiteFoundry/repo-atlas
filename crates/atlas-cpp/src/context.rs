//! Program and incoming-receiver restrictions composed with the template call contexts.
use super::*;
use atlas_model::schema::{Test, TestEntryCtx};
use std::collections::VecDeque;

type Nodes = BTreeSet<usize>;
type Entry<'a> = (usize, Option<poly::RecvStateId>, Option<&'a str>); // node, receiver state, template key

/// An edge a polymorphic handle's scope-exit destructor makes, not a callback.
fn implicit_dtor(via: Option<&str>) -> bool {
    via == Some("implicit dtor")
}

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
    tus: &[Tu],
    test_units: &[bool],
    bases: &HashMap<String, Vec<String>>,
    commands: &[Command],
    tests: &mut [Test],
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
    let prod = |unit: usize| !test_units.get(unit).copied().unwrap_or(false);
    let unit_owners: Vec<&[usize]> = p.unit_owners.iter().map(Vec::as_slice).collect();
    let mut owners = Vec::new();
    let mut all_owners = Vec::new();
    let mut makers = Vec::new();
    let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, def) in p.merged.iter().enumerate() {
        by_usr.entry(&def.def.usr).or_default().push(i);
        // A test function keeps its test targets, which no program links.
        let tested = def.units.iter().all(|&unit| !prod(unit));
        let kept = def.units.iter().filter(|&&unit| tested || prod(unit));
        owners.push(
            kept.flat_map(|&unit| unit_owners[unit])
                .copied()
                .collect::<Nodes>(),
        );
        // A test target also links what its own units compile: a helper it shares with a program.
        let all = def.units.iter().flat_map(|&unit| unit_owners[unit]);
        all_owners.push(all.copied().collect::<Nodes>());
        let mut made = BTreeSet::new();
        for &unit in def.units.iter().filter(|&&unit| prod(unit)) {
            made.extend(tus[unit].poly.made_in(&def.def.usr));
        }
        makers.push(made);
    }
    let mut contents: HashMap<_, BTreeSet<_>> = HashMap::new();
    let mut methods = HashMap::new();
    let mut universe = BTreeSet::new();
    let mut witnessed = Vec::new();
    for (_, tu) in tus.iter().enumerate().filter(|&(i, _)| prod(i)) {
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
            } else if s.kind == EdgeKind::Dyn && s.via.is_some() && !implicit_dtor(s.via.as_deref())
            {
                callbacks.insert((u, s.to));
            }
        }
    }
    let receivers = poly::ReceiverPlan::new(tus, test_units, p.merged, bases);
    // A concrete subclass no unit constructs is outside the universe, yet still never made.
    let concrete = poly::concrete(tus, test_units);
    let mut classes = Vec::new();
    let mut ordinary = Vec::new();
    for (e, &(u, v)) in edges.iter().zip(&pairs) {
        let dispatch = e.kind == EdgeKind::Dyn && !direct.contains(&(u, v));
        // Incoming receivers bind the callee's own virtual calls, not a callback to the same target.
        // A polymorphic handle's destructor dispatches on its receiver like a virtual call.
        let virtual_edge = dispatch
            && (e.via.is_none() || implicit_dtor(e.via.as_deref()))
            && !callbacks.contains(&(u, v));
        ordinary.push(virtual_edge);
        let class = methods.get(&p.merged[v].def.usr).map(|m| &m.class);
        // A callback may bind a root's method on an outside object (`std::bind(&C::f, get())`);
        // a concrete subclass's method still runs only on an object the program makes.
        classes.push(class.filter(|c| {
            (virtual_edge && universe.contains(c)) || (dispatch && concrete.contains(c.as_str()))
        }));
    }
    // Both the maker fixed point and the final traversal must follow the same receiver paths.
    let entries = |i: usize, recv: Option<poly::RecvStateId>, template: Option<&str>| {
        let (u, v) = pairs[i];
        let blocked = ordinary[i] && receivers.blocks(recv, &p.merged[v].def.usr);
        let next = receivers.enter(recv, u, v);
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
        } else if open.contains(&root) && !exes.is_empty() && exes.iter().all(|t| !executable(t)) {
            jobs.push((root, vec![root], false));
            lib_roots.insert(root);
        }
    }
    // A program's linked targets, the edges it cuts and the live callers of those, each read
    // from the shared graph alone.
    let program = |&(root, ref seeds, makes): &(usize, Vec<usize>, bool)| {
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
        let mut made = BTreeSet::new();
        let mut queue: Vec<Entry> = Vec::new();
        // Without a main for each executable, what its handler's objects are is unknown.
        if makes {
            queue.extend(seeds.iter().map(|&s| (s, None, None)));
            for (i, tu) in tus.iter().enumerate() {
                let owners = unit_owners[i];
                if prod(i) && (owners.is_empty() || owners.iter().any(|t| linked.contains(t))) {
                    expand(&mut made, tu.poly.made_in(""), children);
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
        }
        let mut waiting: HashMap<_, Vec<Entry>> = HashMap::new();
        let mut seen = HashSet::new();
        while let Some(entry @ (u, recv, tpl)) = queue.pop() {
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
                let dest = entries(i, recv, tpl);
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
    };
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
    // A CMake test target's program cuts, by its links alone, what it does not link; targets
    // that cut the same edges share one.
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
    if programs.is_empty() && receivers.is_empty() {
        return;
    }

    // Start from every library base state. Carry a program only to live predecessors of a
    // distinction and to other entries, which then keep it. A receiver applies at the next
    // callee, and template keys follow step_ctx.
    let mut queue: VecDeque<_> = (0..ids.len())
        .map(|u| ((u, None, None), None, None::<String>))
        .collect();
    let mut states = IndexSet::new();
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
                let label = format!("cpp:{state}");
                if new {
                    queue.push_back(((node, None, None), pid, Some(label.clone())));
                }
                entry_ctx.push(TestEntryCtx {
                    entry: id.clone(),
                    ctx: vec![label],
                });
            }
        }
        t.entry_ctx = (!entry_ctx.is_empty()).then_some(entry_ctx);
    }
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
            let mut dest = entries(i, recv, tpl).peekable();
            guarded[i] |= dest.peek().is_none();
            for entry @ (v, recv, tpl) in dest {
                let program = pid
                    .filter(|&p| programs[p].2.contains(&v) || mains.contains_key(&v))
                    .or_else(|| open_pid.filter(|_| lib_roots.contains(&v)));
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
    let remove: Nodes = cut.into_iter().filter(|&i| rules[i].is_empty()).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Four programs, in the commands' order: `app` cuts edges (one of them its own), `loose`
    /// (no target compiles its file) links every target and cuts none, and `tool_a` and `tool_b`
    /// share one executable, so one linked closure and one program. `both.cpp` is compiled by
    /// two targets, the second of them the one `app` links.
    #[test]
    fn programs_follow_the_commands_order_past_an_uncut_one_and_a_shared_closure() {
        let target = |name: &str, executable, links: &[&str]| compdb::Target {
            name: name.into(),
            executable,
            id: name.into(),
            links: links.iter().map(|l| l.to_string()).collect(),
            ..Default::default()
        };
        let targets = Targets {
            list: vec![
                target("app", true, &["core"]),
                target("tools", true, &["core", "other"]),
                target("core", false, &[]),
                target("other", false, &[]),
            ],
            from_cmake: true,
            from: "cmake",
            by_file: [
                ("app.cpp", vec![0]),
                ("tool_a.cpp", vec![1]),
                ("tool_b.cpp", vec![1]),
                ("lib.cpp", vec![2]),
                ("other.cpp", vec![3]),
                ("both.cpp", vec![3, 2]),
            ]
            .into_iter()
            .map(|(f, t)| (f.to_string(), t))
            .collect(),
        };
        let files = [
            "app.cpp",
            "loose.cpp",
            "tool_a.cpp",
            "tool_b.cpp",
            "lib.cpp",
            "other.cpp",
            "both.cpp",
        ];
        let unit_owners: Vec<Vec<usize>> = files
            .iter()
            .map(|f| targets.by_file.get(*f).cloned().unwrap_or_default())
            .collect();
        let functions: [(&str, &[usize]); 11] = [
            ("main", &[0]),
            ("main", &[1]),
            ("main", &[2]),
            ("main", &[3]),
            ("shared", &[0, 1, 2, 3, 4]),
            ("core_fn", &[4]),
            ("app_hook", &[0]),
            ("other_fn", &[5]),
            ("both_fn", &[6]),
            ("Impl::run", &[4]),
            ("Extra::run", &[4]),
        ];
        let at = parse::At { line: 1, col: 1 };
        let merged: Vec<_> = functions
            .iter()
            .enumerate()
            .map(|(i, &(name, units))| Merged {
                def: Def {
                    usr: format!("c:@{name}#{i}"),
                    kind: FnKind::Function,
                    template: false,
                    scope: Vec::new(),
                    namespaces: 0,
                    name: name.into(),
                    params: "()".into(),
                    file: files[units[0]].into(),
                    start: at,
                    end: at,
                    body_line: None,
                    internal: false,
                    comment: None,
                    overrides: Vec::new(),
                    calls: Vec::new(),
                    implicit_dtors: Vec::new(),
                    dead_dtors: Vec::new(),
                    template_bindings: Vec::new(),
                    qualifiers: Vec::new(),
                    access: None,
                    decl_site: None,
                    override_refs: Vec::new(),
                    unresolved_at: Vec::new(),
                    refs: Vec::new(),
                    sem_hash: None,
                    sem_lines: None,
                },
                units: units.to_vec(),
                calls: Vec::new(),
                implicit_dtors: Vec::new(),
                template_bindings: Vec::new(),
                refs: BTreeMap::new(),
                clean_sem_hashes: BTreeSet::new(),
                all_sem_hashes: BTreeSet::new(),
            })
            .collect();
        let mut tus = vec![Tu::default(); files.len()];
        // both.cpp makes an Impl and other.cpp an Extra at namespace scope; lib.cpp defines
        // their virtual methods
        tus[6]
            .poly
            .makers
            .insert(String::new(), ["Impl".into()].into());
        tus[5]
            .poly
            .makers
            .insert(String::new(), ["Extra".into()].into());
        for (i, class) in [(9, "Impl"), (10, "Extra")] {
            let method = serde_json::from_value(serde_json::json!({"class": class, "pure": false}));
            tus[4]
                .poly
                .methods
                .insert(merged[i].def.usr.clone(), method.unwrap());
        }
        let ids: Vec<String> = (0..functions.len()).map(|i| format!("n{i}")).collect();
        let edge = |(from, to, kind): (usize, usize, EdgeKind)| Edge {
            from: ids[from].clone(),
            to: ids[to].clone(),
            kind,
            cond: None,
            via: None,
            conf: None,
            ctx: None,
            sites: None,
            candidates: None,
        };
        let mut edges: Vec<Edge> = [
            (0, 4, EdgeKind::Call),
            (1, 4, EdgeKind::Call),
            (2, 4, EdgeKind::Call),
            (3, 4, EdgeKind::Call),
            (4, 5, EdgeKind::Call),
            (4, 7, EdgeKind::Call),
            (5, 6, EdgeKind::Call),
            (4, 8, EdgeKind::Call),
            (8, 7, EdgeKind::Call),
            (4, 9, EdgeKind::Dyn),
            (4, 10, EdgeKind::Dyn),
            (0, 7, EdgeKind::Call),
        ]
        .into_iter()
        .map(edge)
        .collect();
        let mut report = BuildReport::default();
        report.edges.insert("call".into(), 10);
        report.edges.insert("dyn".into(), 2);
        let commands: Vec<Command> = [("app", 0), ("loose", 1), ("tool_a", 2), ("tool_b", 3)]
            .into_iter()
            .map(|(name, root)| Command {
                id: format!("bin:{name}"),
                group: "실행 파일".into(),
                verb: "BIN".into(),
                label: name.into(),
                root: ids[root].clone(),
                desc: None,
                reg: None,
            })
            .collect();
        let p = Placed {
            merged: &merged,
            target_of: &[],
            unit_targets: &[],
            unit_owners: &unit_owners,
            ids: &ids,
            targets: &targets,
        };
        let sites: Vec<Vec<Site>> = (0..functions.len()).map(|_| Vec::new()).collect();
        apply(
            &p,
            &tus,
            &[],
            &HashMap::new(),
            &commands,
            &mut [],
            &mut edges,
            &sites,
            &mut report,
        );
        let got: Vec<String> = edges
            .iter()
            .map(|e| {
                let rules = e.ctx.as_ref().map(|rules| {
                    rules
                        .iter()
                        .map(|r| format!("{:?}>{:?}", r.from, r.to))
                        .collect::<Vec<_>>()
                        .join(" ")
                });
                format!("{}>{} {}", e.from, e.to, rules.unwrap_or_default())
            })
            .collect();
        // as the commands' serial loop made them (8dae45c): `tool_a` and `tool_b` enter one
        // state, `loose` none, and `app`'s own cut edge to `other_fn` is gone
        assert_eq!(
            got,
            [
                r#"n0>n4 None>Some("cpp:0")"#,
                "n1>n4 ",
                r#"n2>n4 None>Some("cpp:1")"#,
                r#"n3>n4 None>Some("cpp:1")"#,
                r#"n4>n5 None>None Some("cpp:0")>None Some("cpp:1")>Some("cpp:3")"#,
                r#"n4>n7 None>None Some("cpp:1")>None"#,
                r#"n5>n6 None>None Some("cpp:open")>None"#,
                r#"n4>n8 None>None Some("cpp:0")>Some("cpp:2") Some("cpp:1")>None"#,
                r#"n8>n7 None>None Some("cpp:open")>None"#,
                "n4>n9 ",
                r#"n4>n10 None>None Some("cpp:1")>None"#,
            ]
        );
        assert_eq!((report.edges["call"], report.edges["dyn"]), (9, 2));
    }

    fn usr(name: &str) -> String {
        format!("c:@{name}")
    }

    fn make(tu: &mut Tu, owner: &str, class: &str) {
        tu.poly
            .makers
            .entry(owner.into())
            .or_default()
            .insert(class.into());
    }

    fn method(tu: &mut Tu, name: &str, class: &str) {
        let m = serde_json::from_value(serde_json::json!({"class": class, "pure": false}));
        tu.poly.methods.insert(usr(name), m.unwrap());
    }

    /// Runs `apply` on functions named by their ids: targets are (name, executable, links), files
    /// (name, owning targets), functions (name, file) and commands (id, group, root).
    #[allow(clippy::type_complexity)]
    fn solve(
        targets: &[(&str, bool, &[&str])],
        files: &[(&str, &[usize])],
        functions: &[(&str, usize)],
        tus: &[Tu],
        test_units: &[bool],
        edges: &[(&str, &str, EdgeKind)],
        commands: &[(&str, &str, &str)],
    ) -> Vec<Edge> {
        let units: Vec<_> = functions.iter().map(|f| [f.1]).collect();
        let functions: Vec<_> = functions
            .iter()
            .zip(&units)
            .map(|(f, u)| (f.0, &u[..]))
            .collect();
        let on = (targets, files, &functions[..], tus, test_units);
        solve_tests(on, edges, commands, &mut [])
    }

    /// `solve` with the tests whose entries `apply` gives their contexts, and functions that
    /// several units define.
    #[allow(clippy::type_complexity)]
    fn solve_tests(
        (targets, files, functions, tus, test_units): (
            &[(&str, bool, &[&str])],
            &[(&str, &[usize])],
            &[(&str, &[usize])],
            &[Tu],
            &[bool],
        ),
        edges: &[(&str, &str, EdgeKind)],
        commands: &[(&str, &str, &str)],
        tests: &mut [Test],
    ) -> Vec<Edge> {
        let list = targets
            .iter()
            .map(|&(name, executable, links)| compdb::Target {
                name: name.into(),
                executable,
                id: name.into(),
                links: links.iter().map(|l| l.to_string()).collect(),
                ..Default::default()
            });
        let targets = Targets {
            list: list.collect(),
            from_cmake: true,
            from: "cmake",
            by_file: files
                .iter()
                .map(|&(f, t)| (f.to_string(), t.to_vec()))
                .collect(),
        };
        let unit_owners: Vec<Vec<usize>> = files.iter().map(|&(_, t)| t.to_vec()).collect();
        let at = parse::At { line: 1, col: 1 };
        let merged: Vec<_> = functions
            .iter()
            .map(|&(name, units)| Merged {
                def: Def {
                    usr: usr(name),
                    kind: FnKind::Function,
                    template: false,
                    scope: Vec::new(),
                    namespaces: 0,
                    name: name.into(),
                    params: "()".into(),
                    file: files[units[0]].0.into(),
                    start: at,
                    end: at,
                    body_line: None,
                    internal: false,
                    comment: None,
                    overrides: Vec::new(),
                    calls: Vec::new(),
                    implicit_dtors: Vec::new(),
                    dead_dtors: Vec::new(),
                    template_bindings: Vec::new(),
                    qualifiers: Vec::new(),
                    access: None,
                    decl_site: None,
                    override_refs: Vec::new(),
                    unresolved_at: Vec::new(),
                    refs: Vec::new(),
                    sem_hash: None,
                    sem_lines: None,
                },
                units: units.to_vec(),
                calls: Vec::new(),
                implicit_dtors: Vec::new(),
                template_bindings: Vec::new(),
                refs: BTreeMap::new(),
                clean_sem_hashes: BTreeSet::new(),
                all_sem_hashes: BTreeSet::new(),
            })
            .collect();
        let ids: Vec<String> = functions.iter().map(|f| f.0.into()).collect();
        let mut edges: Vec<Edge> = edges
            .iter()
            .map(|&(from, to, kind)| Edge {
                from: from.into(),
                to: to.into(),
                kind,
                cond: None,
                via: None,
                conf: None,
                ctx: None,
                sites: None,
                candidates: None,
            })
            .collect();
        let mut report = BuildReport::default();
        for e in &edges {
            *report.edges.entry(e.kind.as_str().into()).or_default() += 1;
        }
        let commands: Vec<_> = commands
            .iter()
            .map(|&(id, group, root)| Command {
                id: id.into(),
                group: group.into(),
                verb: id.split(' ').next().unwrap().into(),
                label: id.into(),
                root: root.into(),
                desc: None,
                reg: None,
            })
            .collect();
        let p = Placed {
            merged: &merged,
            target_of: &[],
            unit_targets: &[],
            unit_owners: &unit_owners,
            ids: &ids,
            targets: &targets,
        };
        let sites: Vec<Vec<Site>> = functions.iter().map(|_| Vec::new()).collect();
        let bases = HashMap::new();
        let (tus, edges_mut) = (tus, &mut edges);
        apply(
            &p,
            tus,
            test_units,
            &bases,
            &commands,
            tests,
            edges_mut,
            &sites,
            &mut report,
        );
        edges
    }

    /// The functions `root` reaches from its base state, through each edge's contexts.
    fn reach<'e>(edges: &'e [Edge], root: &'e str, among: &[&'e str]) -> Vec<&'e str> {
        reach_in(edges, root, None, among)
    }

    /// The functions `root` reaches from the state `ctx`.
    fn reach_in<'e>(
        edges: &'e [Edge],
        root: &'e str,
        ctx: Option<&'e str>,
        among: &[&'e str],
    ) -> Vec<&'e str> {
        let mut seen = HashSet::new();
        let mut queue = vec![(root, ctx)];
        while let Some((u, ctx)) = queue.pop() {
            if seen.insert((u, ctx)) {
                for e in edges.iter().filter(|e| e.from == u) {
                    queue.extend(e.step_ctx(ctx).into_iter().map(|to| (e.to.as_str(), to)));
                }
            }
        }
        let names: HashSet<_> = seen.into_iter().map(|(u, _)| u).collect();
        among
            .iter()
            .copied()
            .filter(|f| names.contains(f))
            .collect()
    }

    /// `RegisterBuiltins()` at namespace scope and a `__attribute__((constructor))` function run
    /// before `main` in the program that links them: their objects keep its virtual edges, while a
    /// program that does not link them stays without.
    #[test]
    fn linked_initializers_make_objects_for_their_program_only() {
        use EdgeKind::{Call, Dyn};
        let files: &[(&str, &[usize])] = &[
            ("app.cpp", &[0]),
            ("other.cpp", &[1]),
            ("reg.cpp", &[2]),
            ("ctor.cpp", &[2]),
            ("core.cpp", &[3]),
        ];
        let mut tus = vec![Tu::default(); files.len()];
        tus[2].poly.init_calls.insert(usr("RegisterBuiltins"));
        tus[3].poly.init_calls.insert(usr("on_load"));
        make(&mut tus[2], &usr("RegisterBuiltins"), "Builtin");
        make(&mut tus[3], &usr("on_load"), "Loaded");
        make(&mut tus[4], &usr("unused"), "Never");
        for class in ["Builtin", "Loaded", "Never"] {
            method(&mut tus[4], &format!("{class}::run"), class);
        }
        let runs = ["Builtin::run", "Loaded::run", "Never::run"];
        let edges = solve(
            &[
                ("app", true, &["plugins", "core"]),
                ("other", true, &["core"]),
                ("plugins", false, &[]),
                ("core", false, &[]),
            ],
            files,
            &[
                ("main_app", 0),
                ("main_other", 1),
                ("RegisterBuiltins", 2),
                ("on_load", 3),
                ("dispatch", 4),
                ("unused", 4),
                (runs[0], 4),
                (runs[1], 4),
                (runs[2], 4),
            ],
            &tus,
            &[],
            &[
                ("main_app", "dispatch", Call),
                ("main_other", "dispatch", Call),
                ("dispatch", runs[0], Dyn),
                ("dispatch", runs[1], Dyn),
                ("dispatch", runs[2], Dyn),
            ],
            &[
                ("bin:app", "실행 파일", "main_app"),
                ("bin:other", "실행 파일", "main_other"),
            ],
        );
        assert_eq!(reach(&edges, "main_app", &runs), runs[..2]);
        assert_eq!(reach(&edges, "main_other", &runs), [""; 0]);
        assert_eq!(reach(&edges, "dispatch", &runs), runs);
    }

    /// Handlers only executables compile run after their `main`: they keep what it makes and what
    /// they make, and lose unlinked and unmade classes. A handler `main` also calls keeps main's
    /// program; a root an FFI export or a shared library shares, and one in an executable without
    /// a main, narrows by links alone or not at all, and no consumer's edge is deleted.
    #[test]
    fn handlers_start_after_their_mains_without_cutting_other_consumers() {
        use EdgeKind::{Call, Dyn};
        let files: &[(&str, &[usize])] = &[
            ("app.cpp", &[0]),
            ("tool.cpp", &[1]),
            ("bare.cpp", &[2]),
            ("core.cpp", &[3]),
            ("far.cpp", &[4]),
            ("multi.cpp", &[0, 1]),
            ("shared.cpp", &[5]),
        ];
        let mut tus = vec![Tu::default(); files.len()];
        make(&mut tus[0], &usr("main_app"), "Made");
        make(&mut tus[0], &usr("on_get"), "Got");
        make(&mut tus[1], &usr("main_tool"), "Other");
        make(&mut tus[4], "", "Far");
        let runs = ["Made::run", "Got::run", "Other::run", "Far::run"];
        for (run, class) in runs.iter().zip(["Made", "Got", "Other"]) {
            method(&mut tus[3], run, class);
        }
        method(&mut tus[4], runs[3], "Far");
        let handlers = ["on_cli", "on_get", "on_timer", "on_signal", "on_rpc"];
        let others = ["multi", "on_bare", "shared_entry", "exported"];
        let mut functions = vec![("main_app", 0), ("main_tool", 1), ("dispatch", 3)];
        functions.extend(runs.iter().zip([3, 3, 3, 4]).map(|(&r, f)| (r, f)));
        functions.extend(handlers.map(|h| (h, 0)));
        functions.extend(others.iter().zip([5, 2, 6, 0]).map(|(&r, f)| (r, f)));
        let mut edges = vec![
            ("main_app", "on_cli", Call),
            ("main_tool", "dispatch", Call),
        ];
        edges.extend(runs.map(|r| ("dispatch", r, Dyn)));
        edges.extend(
            handlers
                .iter()
                .chain(&others)
                .map(|&h| (h, "dispatch", Call)),
        );
        let solved = solve(
            &[
                ("app", true, &["core"]),
                ("tool", true, &["core"]),
                ("bare", true, &["core"]),
                ("core", false, &[]),
                ("far", false, &[]),
                ("shlib", false, &["core"]),
            ],
            files,
            &functions,
            &tus,
            &[],
            &edges,
            &[
                ("bin:app", "실행 파일", "main_app"),
                ("bin:tool", "실행 파일", "main_tool"),
                ("parse", "CLI", "on_cli"),
                ("GET /x", "HTTP API", "on_get"),
                ("TIMER on_timer", "내부 트리거", "on_timer"),
                ("SIGNAL on_signal", "내부 트리거", "on_signal"),
                ("svc.Call", "gRPC", "on_rpc"),
                ("multi", "CLI", "multi"),
                ("bare", "CLI", "on_bare"),
                ("shared", "CLI", "shared_entry"),
                ("exported", "CLI", "exported"),
                ("FFI exported", "FFI", "exported"),
            ],
        );
        assert_eq!(solved.len(), edges.len());
        for root in ["main_app", "on_cli", "on_timer", "on_signal", "on_rpc"] {
            assert_eq!(reach(&solved, root, &runs), ["Made::run"], "{root}");
        }
        assert_eq!(reach(&solved, "main_app", &["on_cli"]), ["on_cli"]);
        assert_eq!(reach(&solved, "on_get", &runs), runs[..2]);
        assert_eq!(reach(&solved, "main_tool", &runs), ["Other::run"]);
        assert_eq!(reach(&solved, "multi", &runs), ["Made::run", "Other::run"]);
        assert_eq!(reach(&solved, "on_bare", &runs), runs[..3]);
        for root in ["shared_entry", "exported", "dispatch"] {
            assert_eq!(reach(&solved, root, &runs), runs, "{root}");
        }
    }

    /// A library's FFI root loses an executable's override only for a search that starts at the
    /// root, two hops or more above it: the executable's own main (calling the root directly,
    /// through the library, or through a helper that drops its program) and a library handler
    /// still reach it, and no edge is deleted.
    #[test]
    fn a_library_ffi_root_narrows_only_the_search_that_starts_there() {
        use EdgeKind::{Call, Dyn};
        let run = ["AppHandler::run"];
        let app = ("bin:app", "실행 파일", "main_app");
        let ffi = ("C++ dispatch", "FFI", "dispatch");
        let targets: &[(&str, bool, &[&str])] = &[
            ("app", true, &["core"]),
            ("core", false, &[]),
            ("tool", true, &["core"]),
        ];
        let files: &[(&str, &[usize])] =
            &[("app.cpp", &[0]), ("core.cpp", &[1]), ("tool.cpp", &[2])];
        let tus = vec![Tu::default(); files.len()];
        let one = |functions: &[(&str, usize)],
                   edges: &[(&str, &str, EdgeKind)],
                   commands: &[(&str, &str, &str)]| {
            let solved = solve(
                &targets[..2],
                &files[..2],
                functions,
                &tus[..2],
                &[],
                edges,
                commands,
            );
            assert_eq!(solved.len(), edges.len());
            assert_eq!(reach(&solved, "main_app", &run), run);
            solved
        };
        // T1: the root calls the override itself, an edge base always takes
        one(
            &[("main_app", 0), ("dispatch", 1), (run[0], 0)],
            &[("main_app", "dispatch", Call), ("dispatch", run[0], Dyn)],
            &[app, ffi],
        );
        // T2: the root reaches it one function below
        let t2 = one(
            &[("main_app", 0), ("dispatch", 1), ("inner", 1), (run[0], 0)],
            &[
                ("main_app", "dispatch", Call),
                ("dispatch", "inner", Call),
                ("inner", run[0], Dyn),
            ],
            &[app, ffi],
        );
        assert_eq!(reach(&t2, "dispatch", &run), [""; 0]);
        // T4: a handler the library defines runs inside the executable that links it
        let t4 = one(
            &[("main_app", 0), ("on_get", 1), ("inner", 1), (run[0], 0)],
            &[
                ("main_app", "on_get", Call),
                ("on_get", "inner", Call),
                ("inner", run[0], Dyn),
            ],
            &[app, ("GET /x", "HTTP API", "on_get")],
        );
        assert_eq!(reach(&t4, "on_get", &run), run);
        // T3: a second executable gives `bin:app` a program, which its helper drops
        let edges = [
            ("main_app", "helper", Call),
            ("helper", "dispatch", Call),
            ("dispatch", "inner", Call),
            ("inner", run[0], Dyn),
            ("main_tool", "other", Call),
            ("other", "Tool::run", Dyn),
        ];
        let t3 = solve(
            targets,
            files,
            &[
                ("main_app", 0),
                ("helper", 0),
                ("dispatch", 1),
                ("inner", 1),
                (run[0], 0),
                ("main_tool", 2),
                ("other", 1),
                ("Tool::run", 2),
            ],
            &tus,
            &[],
            &edges,
            &[app, ("bin:tool", "실행 파일", "main_tool"), ffi],
        );
        assert_eq!(t3.len(), edges.len());
        assert_eq!(reach(&t3, "main_app", &run), run);
        assert_eq!(reach(&t3, "main_tool", &run), [""; 0]);
        assert_eq!(reach(&t3, "dispatch", &run), [""; 0]);
    }

    /// A test target's tests enter its program: they keep the library's own override, a helper
    /// file the target compiles as well as `bench` does and their own fixture, and lose what only
    /// `bench` defines. An entry at a library FFI root the test program has no cut below enters
    /// the open program, so it keeps the shared helper the root's own search loses; a root that
    /// reaches no executable's code has no state to enter. A ctest whose entry is `bin:bench`'s
    /// main keeps that main's program.
    #[test]
    fn a_test_target_enters_its_own_program_and_keeps_shared_helpers() {
        use EdgeKind::{Call, Dyn};
        let runs = [
            "LibImpl::run",
            "Helper::run",
            "TestImpl::run",
            "BenchSub::run",
        ];
        let files: &[(&str, &[usize])] = &[
            ("lib.cpp", &[0]),
            ("bench.cpp", &[1]),
            ("shared_helper.cpp", &[1]),
            ("fixture.cpp", &[2]),
            ("shared_helper.cpp", &[2]),
        ];
        let tus = vec![Tu::default(); files.len()];
        let test = |name: &str, krate: &str, entry: &[&str]| Test {
            id: None,
            name: name.into(),
            krate: Some(krate.into()),
            kind: None,
            framework: None,
            entry: Some(entry.iter().map(|e| e.to_string()).collect()),
            deps: None,
            entry_ctx: None,
            unresolved: None,
            input_files: None,
            since: None,
        };
        let mut tests = [
            test("Unit.Runs", "unit_tests", &["core_fn", "api2", "leaf"]),
            test("bench_smoke", "bench", &["main_bench"]),
        ];
        let edges = [
            ("main_bench", "api", Call),
            ("api", "inner", Call),
            ("core_fn", "inner", Call),
            ("inner", runs[0], Dyn),
            ("inner", runs[1], Dyn),
            ("inner", runs[2], Dyn),
            ("inner", runs[3], Dyn),
            ("api2", "mid", Call),
            ("mid", runs[1], Dyn),
        ];
        let solved = solve_tests(
            (
                &[
                    ("lib", false, &[]),
                    ("bench", true, &["lib"]),
                    ("unit_tests", true, &["lib"]),
                ],
                files,
                &[
                    ("main_bench", &[1]),
                    ("api", &[0]),
                    ("api2", &[0]),
                    ("mid", &[0]),
                    ("inner", &[0]),
                    ("core_fn", &[0]),
                    ("leaf", &[0]),
                    (runs[0], &[0]),
                    (runs[1], &[2, 4]),
                    (runs[2], &[3]),
                    (runs[3], &[1]),
                ],
                &tus,
                &[false, false, false, true, true],
            ),
            &edges,
            &[
                ("bin:bench", "실행 파일", "main_bench"),
                ("C api", "FFI", "api"),
                ("C api2", "FFI", "api2"),
                ("C leaf", "FFI", "leaf"),
            ],
            &mut tests,
        );
        assert_eq!(solved.len(), edges.len());
        assert_eq!(
            reach(&solved, "main_bench", &runs),
            [runs[0], runs[1], runs[3]]
        );
        let [unit, smoke] = &tests;
        let ctxs = unit.entry_ctx.as_deref().unwrap();
        let entered: Vec<_> = ctxs.iter().map(|c| c.entry.as_str()).collect();
        assert_eq!(entered, ["core_fn", "api2"]);
        let ctx = |i: usize| Some(ctxs[i].ctx[0].as_str());
        assert_eq!(reach_in(&solved, "core_fn", ctx(0), &runs), runs[..3]);
        assert_eq!(reach_in(&solved, "api2", ctx(1), &runs), [runs[1]]);
        assert_eq!(reach(&solved, "api2", &runs), [""; 0]);
        assert_eq!(smoke.entry_ctx, None);
    }

    /// A test unit's objects and initializers make nothing for a program, even one that compiles
    /// the unit's file with no target.
    #[test]
    fn test_units_neither_make_objects_nor_run_initializers() {
        use EdgeKind::{Call, Dyn};
        let files: &[(&str, &[usize])] =
            &[("app.cpp", &[0]), ("core.cpp", &[1]), ("fixture.cpp", &[])];
        let mut tus = vec![Tu::default(); files.len()];
        make(&mut tus[2], "", "Impl");
        tus[2].poly.init_calls.insert(usr("register_setup"));
        make(&mut tus[1], &usr("register_setup"), "Setup");
        make(&mut tus[1], &usr("unused"), "Impl");
        make(&mut tus[1], &usr("unused"), "Setup");
        let runs = ["Impl::run", "Setup::run"];
        method(&mut tus[1], runs[0], "Impl");
        method(&mut tus[1], runs[1], "Setup");
        for (test_units, kept) in [(&[][..], &runs[..]), (&[false, false, true], &[])] {
            let edges = solve(
                &[("app", true, &["core"]), ("core", false, &[])],
                files,
                &[
                    ("main_app", 0),
                    ("dispatch", 1),
                    ("register_setup", 1),
                    ("unused", 1),
                    (runs[0], 1),
                    (runs[1], 1),
                ],
                &tus,
                test_units,
                &[
                    ("main_app", "dispatch", Call),
                    ("dispatch", runs[0], Dyn),
                    ("dispatch", runs[1], Dyn),
                ],
                &[("bin:app", "실행 파일", "main_app")],
            );
            assert_eq!(reach(&edges, "main_app", &runs), kept, "{test_units:?}");
        }
    }
}
