use atlas_model::{
    hash::body_hash,
    schema::{BaseCommit, EdgeKind, Repo},
};
use atlas_tcl::{Built, Options, build, extract_snippet_commands};
use pretty_assertions::assert_eq;
use std::{collections::BTreeSet, path::PathBuf, process::Command};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tcl-ui")
}

fn extract() -> Built {
    build(&Options {
        dir: fixture(),
        repo: Repo {
            name: "tcl-ui".into(),
            badge: None,
            example: Some(true),
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "fixture".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        exclude: vec![],
    })
    .unwrap()
}

#[test]
fn fixture_matches_model_and_bridge_exports() {
    let built = extract();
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
#[ignore = "requires tclsh on PATH"]
fn runtime_trace_has_full_proc_pair_recall() {
    let built = extract();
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
    let pairs: BTreeSet<_> = trace
        .iter()
        .filter(|[from, _]| from != "<top>")
        .map(|[from, to]| (&procs[from], &procs[to]))
        .collect();
    assert_eq!(
        pairs.len(),
        5,
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let edges = &built.atlas.base.edges;
    let matched = pairs
        .iter()
        .filter(|(from, to)| {
            edges
                .iter()
                .any(|edge| &edge.from == *from && &edge.to == *to)
        })
        .count();
    assert_eq!(
        matched,
        pairs.len(),
        "missing executed Tcl proc pairs from {pairs:?}"
    );
    for [_, to] in trace.iter().filter(|[from, _]| from == "<top>") {
        assert!(
            built
                .atlas
                .base
                .commands
                .iter()
                .any(|command| command.root == procs[to])
                || edges
                    .iter()
                    .any(|edge| edge.from == built.export.scripts["main.tcl"]
                        && edge.to == procs[to]),
            "missing top-level or Tk entry to {to}"
        );
    }
    println!("{matched}/{} executed Tcl proc pairs recalled", pairs.len());
}
