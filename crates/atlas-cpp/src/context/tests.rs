use super::*;
use crate::parse::{Def, FnKind};
use crate::{Merged, Targets, compdb, parse};
use std::collections::HashSet;

fn add_program_methods(tus: &mut [Tu], merged: &[Merged]) {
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
}

fn program_targets() -> Targets {
    let target = |name: &str, executable, links: &[&str]| compdb::Target {
        name: name.into(),
        executable,
        id: name.into(),
        links: links.iter().map(|l| l.to_string()).collect(),
        ..Default::default()
    };
    Targets {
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
    }
}

fn program_edges(ids: &[String]) -> Vec<Edge> {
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
    [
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
    .collect()
}

fn definition(name: &str, usr: String, file: &str, units: &[usize]) -> Merged {
    let at = parse::At { line: 1, col: 1 };
    Merged {
        def: Def {
            usr,
            kind: FnKind::Function,
            template: false,
            scope: Vec::new(),
            namespaces: 0,
            name: name.into(),
            params: "()".into(),
            file: file.into(),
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
            external_at: Vec::new(),
            cond_at: Vec::new(),
            refs: Vec::new(),
            sem_hash: None,
            sem_lines: None,
        }
        .into(),
        units: units.to_vec(),
        calls: Vec::new(),
        implicit_dtors: Vec::new(),
        template_bindings: Vec::new(),
        refs: Vec::new(),
        clean_sem_hashes: Default::default(),
        all_sem_hashes: Default::default(),
        external_at: Default::default(),
        has_clean: true,
    }
}

/// Four programs, in the commands' order: `app` cuts edges (one of them its own), `loose`
/// (no target compiles its file) links every target and cuts none, and `tool_a` and `tool_b`
/// share one executable, so one linked closure and one program. `both.cpp` is compiled by
/// two targets, the second of them the one `app` links.
#[test]
fn programs_follow_the_commands_order_past_an_uncut_one_and_a_shared_closure() {
    let targets = program_targets();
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
    let merged: Vec<_> = functions
        .iter()
        .enumerate()
        .map(|(i, &(name, units))| {
            definition(name, format!("c:@{name}#{i}"), files[units[0]], units)
        })
        .collect();
    let mut tus = vec![Tu::default(); files.len()];
    add_program_methods(&mut tus, &merged);
    let ids: Vec<String> = (0..functions.len()).map(|i| format!("n{i}")).collect();
    let mut edges = program_edges(&ids);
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
        receivers(&tus, &[], &merged),
        &commands,
        &mut [],
        &mut edges,
        &sites,
        &mut report,
        2,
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
    let merged: Vec<_> = functions
        .iter()
        .map(|&(name, units)| definition(name, usr(name), files[units[0]].0, units))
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
    let (tus, edges_mut) = (tus, &mut edges);
    apply(
        &p,
        tus,
        test_units,
        receivers(tus, test_units, &merged),
        &commands,
        tests,
        edges_mut,
        &sites,
        &mut report,
        2,
    );
    edges
}

/// The receivers' plan of a repository without overrides.
fn receivers(tus: &[Tu], test_units: &[bool], merged: &[Merged]) -> poly::ReceiverPlan {
    fn none<'o>(_: &str) -> &'o [&'o str] {
        &[]
    }
    poly::ReceiverPlan::new(tus, test_units, merged, &none, None)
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

/// Two FFI roots of one library share one solve, yet only the one that reaches an executable's
/// code a function below keeps a program: a caller enters the open state at that one, not at the
/// other.
#[test]
fn library_roots_sharing_a_solve_keep_their_own_programs() {
    use EdgeKind::Call;
    let solved = solve(
        &[("app", true, &["core"]), ("core", false, &[])],
        &[("app.cpp", &[0]), ("core.cpp", &[1])],
        &[
            ("main_app", 0),
            ("exe_fn", 0),
            ("api_a", 1),
            ("inner_a", 1),
            ("api_b", 1),
            ("core_fn", 1),
        ],
        &[Tu::default(), Tu::default()],
        &[],
        &[
            ("main_app", "api_a", Call),
            ("main_app", "api_b", Call),
            ("api_a", "inner_a", Call),
            ("inner_a", "exe_fn", Call),
            ("api_b", "core_fn", Call),
        ],
        &[
            ("bin:app", "실행 파일", "main_app"),
            ("FFI api_a", "FFI", "api_a"),
            ("FFI api_b", "FFI", "api_b"),
        ],
    );
    let entered = |to: &str| {
        (solved.iter())
            .find(|e| e.from == "main_app" && e.to == to)
            .is_some_and(|e| e.ctx.iter().flatten().any(|r| r.to.is_some()))
    };
    assert!(entered("api_a"));
    assert!(!entered("api_b"));
    assert_eq!(reach(&solved, "api_a", &["exe_fn"]), [""; 0]);
    assert_eq!(reach(&solved, "api_b", &["core_fn"]), ["core_fn"]);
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
    let files: &[(&str, &[usize])] = &[("app.cpp", &[0]), ("core.cpp", &[1]), ("tool.cpp", &[2])];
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
    let files: &[(&str, &[usize])] = &[("app.cpp", &[0]), ("core.cpp", &[1]), ("fixture.cpp", &[])];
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

#[test]
fn visit_step_ctx_takes_the_contexts_step_ctx_lists_in_order() {
    use atlas_model::schema::{Edge, EdgeContext, EdgeKind};
    let rule = |from: Option<&str>, to: Option<&str>| EdgeContext {
        from: from.map(Into::into),
        to: to.map(Into::into),
    };
    let lists = [
        None,
        Some(vec![]),
        Some(vec![
            rule(None, Some("a")),
            rule(None, Some("a")),
            rule(None, None),
        ]),
        Some(vec![
            rule(Some("x"), Some("a")),
            rule(None, Some("b")),
            rule(Some("x"), Some("a")),
            rule(Some("y"), None),
            rule(None, Some("a")),
        ]),
        Some(vec![
            rule(Some("x"), None),
            rule(Some("x"), Some("b")),
            rule(Some("x"), None),
        ]),
    ];
    for ctx in lists {
        let edge = Edge {
            from: "f".into(),
            to: "g".into(),
            kind: EdgeKind::Call,
            cond: None,
            via: None,
            conf: None,
            ctx,
            sites: None,
            candidates: None,
        };
        for cur in [None, Some("x"), Some("y"), Some("z")] {
            let mut got = Vec::new();
            edge.visit_step_ctx(cur, |c| got.push(c));
            assert_eq!(got, edge.step_ctx(cur), "{:?} from {cur:?}", edge.ctx);
        }
    }
}
