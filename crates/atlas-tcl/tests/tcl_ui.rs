use atlas_model::{
    hash::body_hash,
    schema::{BaseCommit, Confidence, EdgeKind, Repo},
};
use atlas_tcl::{Built, Options, build, extract_snippet_commands};
use pretty_assertions::assert_eq;
use std::{collections::BTreeSet, path::PathBuf, process::Command};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tcl-ui")
}

fn extract(exclude: &[&str]) -> Built {
    extract_at(fixture(), exclude)
}

fn extract_at(dir: PathBuf, exclude: &[&str]) -> Built {
    build(&Options {
        dir,
        repo: Repo {
            name: "tcl-ui".into(),
            badge: None,
            example: Some(true),
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "fixture".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        exclude: exclude.iter().map(|path| (*path).into()).collect(),
        test_globs: Vec::new(),
    })
    .unwrap()
}

#[test]
fn fixture_matches_model_and_bridge_exports() {
    let built = extract(&["wave.tcl"]);
    let base = &built.atlas.base;
    assert_eq!(built.files, 3);
    assert_eq!(built.atlas.repo.lang.as_deref(), Some("tcl"));
    assert_eq!(
        base.functions
            .iter()
            .map(|f| f.id.as_str())
            .collect::<BTreeSet<_>>(),
        [
            "tcl::main.tcl::<init>",
            "tcl::lib/handlers.tk::<init>",
            "tcl::lib/status.tcl::<init>",
            "tcl::ui::run",
            "tcl::ui::save",
            "tcl::ui::open",
            "tcl::ui::on_click",
            "tcl::ui::register",
            "tcl::status",
        ]
        .into_iter()
        .collect()
    );
    let function = base
        .functions
        .iter()
        .find(|f| f.id == "tcl::ui::run")
        .unwrap();
    assert_eq!(function.file, "lib/handlers.tk");
    assert_eq!(function.line, 3);
    assert_eq!(
        function.summary.as_deref(),
        Some("Runs the selected action.")
    );
    assert!(function.code.starts_with("proc run {} {"));
    assert_eq!(function.hash, body_hash(&function.code));
    let name = |s: &str| s.strip_prefix("tcl::").unwrap_or(s).to_owned();
    let edges = base
        .edges
        .iter()
        .map(|e| {
            if e.kind == EdgeKind::Dyn {
                assert_eq!(e.via.as_deref(), Some("tcl var"));
                assert_eq!(e.conf, Some(atlas_model::schema::Confidence::Inferred));
            }
            (name(&e.from), name(&e.to), e.kind.as_str())
        })
        .collect::<BTreeSet<_>>();
    let expected = [
        ("main.tcl::<init>", "lib/handlers.tk::<init>", "call"),
        ("main.tcl::<init>", "lib/status.tcl::<init>", "call"),
        ("main.tcl::<init>", "ui::register", "call"),
        ("ui::on_click", "ui::run", "call"),
        ("ui::register", "ui::open", "dyn"),
        ("ui::run", "ui::open", "dyn"),
        ("ui::run", "ui::save", "dyn"),
        ("ui::open", "status", "call"),
        ("ui::save", "status", "call"),
    ];
    assert_eq!(
        edges,
        expected
            .map(|(a, b, k)| (a.to_owned(), b.to_owned(), k))
            .into_iter()
            .collect()
    );
    assert_eq!(
        base.commands
            .iter()
            .map(|c| (
                c.group.as_str(),
                c.verb.as_str(),
                c.label.as_str(),
                c.root.as_str(),
                c.reg.as_deref().unwrap()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("Tk UI", "UI", ".var", "tcl::ui::open", "lib/handlers.tk:16"),
            ("Tk UI", "UI", "Run", "tcl::ui::run", "main.tcl:4"),
            ("Tk UI", "MENU", "Save", "tcl::ui::save", "main.tcl:6"),
            (
                "Tk UI",
                "BIND",
                ".w <Button-1>",
                "tcl::ui::on_click",
                "main.tcl:7"
            ),
        ]
    );
    let [call] = built.export.unresolved_calls.as_slice() else {
        panic!("{:?}", built.export.unresolved_calls)
    };
    assert_eq!(
        (
            &*call.from_id,
            &*call.cmd_name,
            call.first_arg.as_deref(),
            &*call.file,
            call.line
        ),
        ("tcl::ui::run", "native", Some("open"), "lib/handlers.tk", 9)
    );
    let [entry] = built.export.unresolved_ui_commands.as_slice() else {
        panic!("{:?}", built.export.unresolved_ui_commands)
    };
    assert_eq!(
        (
            &*entry.group,
            &*entry.verb,
            &*entry.label,
            &*entry.cmd_name,
            entry.first_arg.as_deref(),
            &*entry.reg
        ),
        (
            "Tk UI",
            "UI",
            ".external",
            "native",
            Some("open"),
            "main.tcl:8"
        )
    );
    assert_eq!(built.export.procs["ui::run"], "tcl::ui::run");
    assert_eq!(
        built.export.scripts["lib/handlers.tk"],
        "tcl::lib/handlers.tk::<init>"
    );
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.errors.is_empty(), "{report:?}");
}

#[test]
fn snippets_share_the_script_parser() {
    let commands = extract_snippet_commands(
        r#"
        # ignored
        ::native {open file}; puts "[helper start]"
        if {1} then { leaf [inner] } elseif {0} { second } else { third }
        for {start} {1} {next} {loop_body}
        while {1} { repeat }; foreach a {1} { each }
        switch -- value { value { arm } default { fallback } }
        catch { check }; try { attempt }; uplevel 1 { parent }; eval { evaluate }
    "#,
    );
    let names: Vec<_> = commands.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "native",
            "helper",
            "inner",
            "leaf",
            "second",
            "third",
            "start",
            "loop_body",
            "next",
            "repeat",
            "each",
            "arm",
            "fallback",
            "check",
            "attempt",
            "parent",
            "evaluate"
        ]
    );
    assert_eq!(commands[0].1.as_deref(), Some("open file"));
    assert_eq!(commands[1].1.as_deref(), Some("start"));
}

#[test]
fn wave_patterns_resolve() {
    let built = extract(&[]);
    let base = &built.atlas.base;
    let has_edge = |from: &str, to: &str, kind| {
        base.edges.iter().any(|edge| {
            edge.from == format!("tcl::{from}")
                && edge.to == format!("tcl::{to}")
                && edge.kind == kind
        })
    };
    for (to, kind) in [
        ("waveLib::ready", EdgeKind::Call),
        ("waveLib::ready", EdgeKind::Dyn),
        ("waveLib::mark", EdgeKind::Call),
        ("waveLib::mark", EdgeKind::Dyn),
        ("waveLib::mapped", EdgeKind::Call),
        ("wave::Gadget::run", EdgeKind::Dyn),
        ("wave::clicked", EdgeKind::Dyn),
        ("wave::quit", EdgeKind::Dyn),
        ("wave::quit", EdgeKind::Call),
        ("wave::quit", EdgeKind::Spawn),
        ("wave::tick", EdgeKind::Call),
    ] {
        assert!(has_edge("wave::exercise", to, kind), "{to} {kind:?}");
    }
    for from in ["constructor", "run", "destructor"] {
        assert!(has_edge(
            &format!("wave::Gadget::{from}"),
            "wave::Gadget::helper",
            EdgeKind::Call
        ));
    }
    let timer = base
        .edges
        .iter()
        .find(|edge| edge.to == "tcl::wave::tick" && edge.kind == EdgeKind::Spawn)
        .unwrap();
    assert_eq!(timer.via.as_deref(), Some("tk after"));
    assert_eq!(timer.conf, Some(Confidence::Inferred));
    for (verb, label, root) in [
        ("UI", "waveLib::ready", "waveLib::ready"),
        ("UI", ".wave", "wave::clicked"),
        ("MENU", ".m", "wave::clicked"),
        ("UI", ".scoped", "wave::clicked"),
        ("WM", ". WM_DELETE_WINDOW", "wave::quit"),
    ] {
        assert!(
            base.commands.iter().any(|c| c.group == "Tk UI"
                && c.verb == verb
                && c.label == label
                && c.root == format!("tcl::{root}")),
            "{verb} {label}"
        );
    }
    assert!(base.commands.iter().all(|c| !c.label.trim().is_empty()));
    assert!(
        built
            .export
            .unresolved_ui_commands
            .iter()
            .all(|c| !c.label.trim().is_empty())
    );
}

#[test]
fn expression_substitutions_respect_braces_quotes_and_escapes() {
    let commands = extract_snippet_commands(
        r#"
        if {[first [inner]]} { yes } elseif {"[second]" eq {[ignored]}} { no }
        while {![done]} {}
        for {} {[keep]} {} {}
        expr {\[escaped] eq {[skip]} || "[last {literal [skip]}]"}
        after cancel {not_scheduled}; after info token
    "#,
    );
    assert_eq!(
        commands.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
        [
            "inner", "first", "second", "yes", "no", "done", "keep", "last"
        ]
    );
}

#[test]
#[ignore = "requires tclsh on PATH"]
fn runtime_trace_has_full_proc_pair_recall() {
    let built = extract(&[]);
    let output = Command::new("tclsh")
        .args(["../../scripts/tcl-trace.tcl", "trace.test"])
        .current_dir(fixture())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let trace: Vec<[String; 2]> = serde_json::from_slice(&output.stdout).unwrap();
    let procs = &built.export.procs;
    // Execution traces report the invoked alias and the namespace-inscope frame.
    let pairs: BTreeSet<_> = trace
        .iter()
        .map(|[from, to]| match (from.as_str(), to.as_str()) {
            ("namespace", "clicked") => ("<top>", "wave::clicked"),
            (from, "wave::ready") => (from, "waveLib::ready"),
            (from, to) => (from, to),
        })
        .collect();
    let edges = &built.atlas.base.edges;
    assert!(!pairs.is_empty());
    for &(from, to) in &pairs {
        let to_id = &procs[to];
        let found = if from == "<top>" {
            built
                .atlas
                .base
                .commands
                .iter()
                .any(|command| &command.root == to_id)
                || edges.iter().any(|edge| {
                    &edge.to == to_id
                        && (edge.kind == EdgeKind::Spawn
                            || built.export.scripts.values().any(|init| edge.from == *init))
                })
        } else {
            edges
                .iter()
                .any(|edge| edge.from == procs[from] && &edge.to == to_id)
        };
        assert!(found, "missing Tcl runtime pair {from} -> {to}");
    }
    println!("{0}/{0} executed Tcl proc pairs recalled", pairs.len());
}

#[test]
fn builds_readable_functions_from_mixed_input() {
    let dir = std::env::temp_dir().join(format!("atlas-tcl-mixed-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("valid.tcl"), b"proc valid {} {}\n").unwrap();
    std::fs::write(dir.join("legacy.tk"), b"# \x80\xff\nproc legacy {} {}\n").unwrap();
    std::fs::write(dir.join("incomplete.tcl"), b"set unfinished {\n").unwrap();
    #[cfg(windows)]
    let locked = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(dir.join("locked.tcl"))
            .unwrap()
    };
    let built = extract_at(dir.clone(), &[]);
    #[cfg(windows)]
    drop(locked);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(built.files, 3);
    assert!(
        built
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.id == "tcl::valid")
    );
    assert!(
        built
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.id == "tcl::legacy")
    );
}

#[test]
fn file_join_resolves_components_from_the_sourcing_script() {
    let dir = std::env::temp_dir().join(format!("atlas-tcl-join-{}", std::process::id()));
    for name in ["a", "b"] {
        let subdir = dir.join("ui").join(name);
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(subdir.join("handlers.tk"), "set ready 1\n").unwrap();
    }
    std::fs::write(
        dir.join("ui/main.tcl"),
        "source [file join [file dirname [info script]] a handlers.tk]\n",
    )
    .unwrap();
    std::fs::write(dir.join("ui/dynamic.tcl"),
        "source [file join [file dirname [info script]] $dir handlers.tk]\nsource [file join $base a/handlers.tk]\n").unwrap();
    let built = extract_at(dir.clone(), &[]);
    let edges: Vec<_> = built
        .atlas
        .base
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        edges,
        [("tcl::ui/main.tcl::<init>", "tcl::ui/a/handlers.tk::<init>")]
    );
    std::fs::remove_dir_all(dir).unwrap();
}
