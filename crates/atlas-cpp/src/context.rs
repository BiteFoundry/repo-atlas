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
    // each unit's targets, every one that compiles its file
    let unit_owners: Vec<&[usize]> = units
        .iter()
        .map(|(file, _)| p.targets.by_file.get(file).map_or(&[][..], Vec::as_slice))
        .collect();
    let mut owners = Vec::new();
    let mut makers = Vec::new();
    for def in p.merged {
        owners.push(
            def.units
                .iter()
                .flat_map(|&unit| unit_owners[unit])
                .copied()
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
    // A program's linked targets, the edges it cuts and the live callers of those, each read
    // from the shared graph alone.
    let program = |cmd: &Command| {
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
        let foreign = |v: usize| !owners[v].is_empty() && owners[v].is_disjoint(&linked);
        let mut made = BTreeSet::new();
        for (i, tu) in tus.iter().enumerate() {
            let owners = unit_owners[i];
            if owners.is_empty() || owners.iter().any(|t| linked.contains(t)) {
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
        let mut live = Nodes::new();
        if !denied.is_empty() {
            expand(&mut live, sensitive, |v, q| {
                q.extend(incoming[v].iter().copied().filter(|&u| !foreign(u)))
            });
        }
        (root, linked, denied, live)
    };
    // the programs at once, a run of them per core, taken in the commands' order
    let bin_cmds: Vec<&Command> = commands
        .iter()
        .filter(|c| c.id.starts_with("bin:"))
        .collect();
    let solved: Vec<_> = if bin_cmds.len() < 2 {
        bin_cmds.iter().map(|c| program(c)).collect()
    } else {
        let per = bin_cmds
            .len()
            .div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get()));
        std::thread::scope(|s| {
            let runs: Vec<_> = bin_cmds
                .chunks(per)
                .map(|run| s.spawn(|| run.iter().map(|c| program(c)).collect::<Vec<_>>()))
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
        if !denied.is_empty() {
            let (pid, _) = programs.insert_full((lid, denied, live));
            mains.insert(root, pid);
        }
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
        let units: Vec<_> = files
            .iter()
            .map(|f| {
                let unit = Unit {
                    file: f.into(),
                    dir: PathBuf::new(),
                    args: Vec::new(),
                };
                (f.to_string(), unit)
            })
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
                    internal: false,
                    comment: None,
                    overrides: Vec::new(),
                    calls: Vec::new(),
                    implicit_dtors: Vec::new(),
                    dead_dtors: Vec::new(),
                    template_bindings: Vec::new(),
                },
                units: units.to_vec(),
                calls: Vec::new(),
                implicit_dtors: Vec::new(),
                template_bindings: Vec::new(),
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
            ids: &ids,
            targets: &targets,
        };
        let sites: Vec<Vec<Site>> = (0..functions.len()).map(|_| Vec::new()).collect();
        apply(
            &p,
            &units,
            &tus,
            &HashMap::new(),
            &commands,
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
}
