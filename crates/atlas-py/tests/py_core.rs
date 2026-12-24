use atlas_model::{
    hash::body_hash,
    schema::{BaseCommit, Confidence, Repo},
};
use atlas_py::{Built, Options, build};
use pretty_assertions::assert_eq;
use std::{collections::BTreeSet, path::PathBuf, process::Command};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/py-core")
}

fn extract(exclude: Vec<String>) -> Built {
    extract_at(fixture(), exclude)
}

fn extract_at(dir: PathBuf, exclude: Vec<String>) -> Built {
    build(&Options {
        dir,
        repo: Repo {
            name: "py-core".into(),
            lang: None,
            badge: None,
            example: Some(true),
            version: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "fixture".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        exclude,
    })
    .unwrap()
}

#[test]
fn fixture_matches_model_and_bridge_exports() {
    let built = extract(vec!["src/sample/wave".into()]);
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{report:#?}");
    assert_eq!(built.files, 8);
    assert_eq!(built.atlas.repo.lang.as_deref(), Some("python"));
    assert_eq!(
        built
            .atlas
            .crates
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["run", "sample"]
    );

    let base = &built.atlas.base;
    fn short(id: &str) -> &str {
        id.strip_prefix("sample.core::").unwrap_or(id)
    }
    let expected = [
        "Helper",
        "Helper.work",
        "Root",
        "Root.invoke",
        "Root.work",
        "Left",
        "Right",
        "Right.work",
        "Worker",
        "Worker.__init__",
        "Worker.classify",
        "Worker.construct",
        "Worker.ready",
        "Worker.run",
        "Worker.via_super",
        "<module>",
        "helper",
        "alternate",
        "typed",
        "factory",
        "launch",
        "callbacks",
        "task",
        "spawn",
        "test_launch",
        "run::<module>",
        "sample.registrations::<module>",
        "sample.registrations::cli",
        "sample.registrations::refresh",
        "sample.registrations::route",
        "sample.registrations::register",
        "sample.registrations::native",
        "sample.registrations::native_package",
        "sample.registrations::unresolved",
    ];
    assert_eq!(
        base.functions
            .iter()
            .map(|f| short(&f.id))
            .collect::<BTreeSet<_>>(),
        expected.into_iter().collect()
    );
    let helper = base
        .functions
        .iter()
        .find(|f| f.id == "sample.core::helper")
        .unwrap();
    assert_eq!(helper.file, "src/sample/core.py");
    assert_eq!(helper.line, 5);
    assert_eq!(
        helper.summary.as_deref(),
        Some("Return the supplied value.")
    );
    assert_eq!(
        helper.doc.as_deref(),
        Some("Return the supplied value.\nThe input is returned unchanged.")
    );
    assert!(helper.code.starts_with("def helper("));
    assert_eq!(helper.hash, body_hash(&helper.code));

    let expected = [
        ("run::<module>", "callbacks", "call", ""),
        ("run::<module>", "launch", "call", ""),
        ("run::<module>", "test_launch", "call", ""),
        ("<module>", "Helper", "call", ""),
        ("<module>", "Left", "call", ""),
        ("<module>", "Right", "call", ""),
        ("<module>", "Root", "call", ""),
        ("<module>", "Worker", "call", ""),
        ("Helper.work", "helper", "call", ""),
        ("Right.work", "helper", "call", ""),
        ("Root.invoke", "Root.work", "call", ""),
        ("Root.invoke", "Right.work", "dyn", "py dyn"),
        ("Root.work", "alternate", "call", ""),
        ("Worker.classify", "Worker.construct", "call", ""),
        ("Worker.construct", "Worker.__init__", "call", ""),
        ("Worker.ready", "Helper.work", "call", ""),
        ("Worker.run", "Helper.work", "call", ""),
        ("Worker.run", "Worker.via_super", "call", ""),
        ("Worker.via_super", "Root.invoke", "call", ""),
        ("callbacks", "helper", "call", "py callback"),
        ("callbacks", "helper", "spawn", "py spawn"),
        ("launch", "Worker.__init__", "call", ""),
        ("launch", "Worker.run", "call", ""),
        ("launch", "alternate", "dyn", "py dict"),
        ("launch", "factory", "call", ""),
        ("launch", "helper", "dyn", "py var"),
        ("launch", "typed", "call", ""),
        ("spawn", "task", "spawn", "py spawn"),
        ("task", "helper", "call", ""),
        ("test_launch", "launch", "call", ""),
        ("typed", "Helper.work", "call", ""),
        ("sample.registrations::cli", "helper", "call", ""),
        ("sample.registrations::refresh", "helper", "call", ""),
        ("sample.registrations::route", "helper", "call", ""),
    ];
    assert_eq!(
        base.edges
            .iter()
            .map(|edge| {
                let via = edge.via.as_deref().unwrap_or_default();
                assert_eq!(edge.conf, (!via.is_empty()).then_some(Confidence::Inferred));
                (short(&edge.from), short(&edge.to), edge.kind.as_str(), via)
            })
            .collect::<BTreeSet<_>>(),
        expected.into_iter().collect()
    );

    let commands = [
        ("CLI", "MAIN", "run", "run::<module>", "run.py:9"),
        (
            "CLI",
            "CLI",
            "cli",
            "sample.registrations::cli",
            "src/sample/registrations.py:14",
        ),
        (
            "CLI",
            "CLI",
            "refresh",
            "sample.registrations::refresh",
            "src/sample/registrations.py:18",
        ),
        (
            "HTTP API",
            "POST",
            "/refresh",
            "sample.registrations::route",
            "src/sample/registrations.py:22",
        ),
        (
            "Py UI",
            "UI",
            "Run",
            "sample.core::helper",
            "src/sample/registrations.py:28",
        ),
        (
            "Py UI",
            "UI",
            "<Return>",
            "sample.core::helper",
            "src/sample/registrations.py:28",
        ),
        (
            "Py UI",
            "SIGNAL",
            "button.clicked",
            "sample.core::helper",
            "src/sample/registrations.py:31",
        ),
    ];
    assert_eq!(
        base.commands
            .iter()
            .map(|cmd| (
                cmd.group.as_str(),
                cmd.verb.as_str(),
                cmd.label.as_str(),
                cmd.root.as_str(),
                cmd.reg.as_deref().unwrap(),
            ))
            .collect::<BTreeSet<_>>(),
        commands.into_iter().collect()
    );
    let [test] = built.atlas.tests.as_deref().unwrap() else {
        panic!("one pytest test expected")
    };
    assert_eq!(test.framework.as_deref(), Some("pytest"));
    assert_eq!(test.entry.as_deref().unwrap(), ["sample.core::test_launch"]);

    let export = &built.export;
    assert_eq!(
        export.functions["sample.core::Worker.run"],
        "sample.core::Worker.run"
    );
    assert_eq!(
        export.functions["sample.core.Worker.run"],
        "sample.core::Worker.run"
    );
    let [ui] = export.unresolved_ui_commands.as_slice() else {
        panic!("{:?}", export.unresolved_ui_commands)
    };
    assert_eq!(
        (
            &*ui.group,
            &*ui.verb,
            &*ui.label,
            &*ui.module,
            &*ui.attr,
            &*ui.reg
        ),
        (
            "Py UI",
            "UI",
            "Native",
            "extension",
            "callback",
            "src/sample/registrations.py:29"
        )
    );
    let [ctypes] = export.ctypes_calls.as_slice() else {
        panic!("{:?}", export.ctypes_calls)
    };
    assert_eq!(
        (
            &*ctypes.from_id,
            &*ctypes.symbol,
            &*ctypes.file,
            ctypes.line
        ),
        (
            "sample.registrations::native",
            "c_step",
            "src/sample/registrations.py",
            35
        )
    );
    let external = export
        .external_calls
        .iter()
        .filter(|call| call.module.starts_with("extension") || call.module == "sample._native")
        .map(|call| {
            (
                &*call.from_id,
                &*call.module,
                &*call.attr,
                call.class_name.as_deref(),
                &*call.file,
                call.line,
            )
        })
        .collect::<Vec<_>>();
    let native = "sample.registrations::native";
    let file = "src/sample/registrations.py";
    assert_eq!(
        external,
        [
            (native, "extension", "reset", None, file, 36),
            (native, "extension.api", "Counter", None, file, 37),
            (native, "extension.api", "bump", Some("Counter"), file, 38),
            (native, "extension.api", "reset", None, file, 39),
            (
                "sample.registrations::native_package",
                "sample._native",
                "step",
                None,
                file,
                49
            ),
        ]
    );
}

#[test]
#[ignore = "requires python on PATH"]
fn runtime_trace_has_full_workspace_pair_recall() {
    let built = extract(Vec::new());
    let output = Command::new("python")
        .args([
            "scripts/py-trace.py",
            "fixtures/py-core",
            "fixtures/py-core/run.py",
        ])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let trace: Vec<[String; 2]> = serde_json::from_slice(&output.stdout).unwrap();
    let pairs: BTreeSet<_> = trace
        .iter()
        .filter(|[from, to]| from != "<top>" && !to.starts_with("c:"))
        .map(|[from, to]| (from.clone(), to.clone()))
        .collect();

    let functions = built
        .atlas
        .base
        .functions
        .into_iter()
        .map(|f| (f.id, format!("{}::{}", f.file, f.name)))
        .collect::<std::collections::HashMap<_, _>>();
    let extracted = built
        .atlas
        .base
        .edges
        .into_iter()
        .map(|edge| (functions[&edge.from].clone(), functions[&edge.to].clone()))
        .collect::<BTreeSet<_>>();
    assert_eq!(pairs.len(), 83);
    let missing: Vec<_> = pairs.difference(&extracted).collect();
    assert!(
        missing.is_empty(),
        "missing executed workspace pairs: {missing:?}"
    );
    println!(
        "{}/{} executed workspace pairs recalled",
        pairs.len() - missing.len(),
        pairs.len()
    );
}

#[test]
fn exact_construction_does_not_dispatch_to_overrides() {
    let built = extract(Vec::new());
    let has_edge = |from: &str, to: &str, kind: &str, via: Option<&str>| {
        built.atlas.base.edges.iter().any(|edge| {
            edge.from == format!("sample.wave::{from}")
                && edge.to == format!("sample.wave::{to}")
                && edge.kind.as_str() == kind
                && edge.via.as_deref() == via
        })
    };
    for method in ["run", "__call__"] {
        assert!(has_edge(
            "exact_dispatch",
            &format!("Sub.{method}"),
            "call",
            None
        ));
        assert!(!has_edge(
            "exact_dispatch",
            &format!("Child.{method}"),
            "dyn",
            Some("py dyn")
        ));
    }
    assert!(!has_edge(
        "exact_dispatch",
        "Sibling.run",
        "dyn",
        Some("py dyn")
    ));
    assert!(has_edge(
        "callable_action",
        "Child.__call__",
        "dyn",
        Some("py dyn")
    ));
    assert!(has_edge("narrow", "Sibling.run", "dyn", Some("py dyn")));
    assert!(has_edge("narrow", "Child.__call__", "dyn", Some("py dyn")));
    assert!(!built.atlas.base.edges.iter().any(|edge| {
        edge.from == "sample.wave::static_attribute" && edge.via.as_deref() == Some("py getattr")
    }));
    assert!(built.atlas.base.edges.iter().any(|edge| {
        edge.from == "sample.wave_imports::<module>"
            && edge.to == "sample.wave_lazy::__getattr__"
            && edge.via.as_deref() == Some("py getattr")
    }));
}

#[test]
fn builds_readable_functions_from_mixed_input() {
    let dir = std::env::temp_dir().join(format!("atlas-py-mixed-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("valid.py"), b"def valid(): pass\n").unwrap();
    std::fs::write(dir.join("legacy.py"), b"# \x80\xff\ndef legacy(): pass\n").unwrap();
    std::fs::write(dir.join("broken.py"), b"def broken(:\n").unwrap();
    #[cfg(windows)]
    let locked = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(dir.join("locked.py"))
            .unwrap()
    };
    let built = extract_at(dir.clone(), vec![]);
    #[cfg(windows)]
    drop(locked);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(built.files, 2);
    assert!(
        built
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.id == "valid::valid")
    );
    assert!(
        built
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.id == "legacy::legacy")
    );
}

#[test]
fn route_commands_follow_declared_http_methods() {
    let dir = std::env::temp_dir().join(format!("atlas-py-routes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut source = String::new();
    for (path, args) in [
        ("refresh", ", methods=['POST']"),
        ("multi", ", methods=['GET', 'POST']"),
        ("tuple", ", methods=('PATCH',)"),
        ("set", ", methods={'PUT'}"),
        ("default", ""),
        ("dynamic", ", methods=verbs"),
        ("mixed", ", methods=['GET', verb]"),
    ] {
        source.push_str(&format!(
            "@app.route('/{path}'{args})\ndef {path}(): pass\n"
        ));
    }
    std::fs::write(dir.join("app.py"), source).unwrap();
    let built = extract_at(dir.clone(), vec![]);
    let routes: BTreeSet<_> = built
        .atlas
        .base
        .commands
        .iter()
        .map(|c| (c.label.as_str(), c.verb.as_str()))
        .collect();
    assert_eq!(
        routes,
        BTreeSet::from([
            ("/refresh", "POST"),
            ("/multi", "GET"),
            ("/multi", "POST"),
            ("/tuple", "PATCH"),
            ("/set", "PUT"),
            ("/default", "GET"),
            ("/dynamic", "ANY"),
            ("/mixed", "ANY"),
        ])
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn files_sharing_a_module_name_keep_their_own_symbols() {
    let dir = std::env::temp_dir().join(format!("atlas-py-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, source) in [
        (
            "foo.py",
            "from os import path as dep\ndef one(): pass\nhook = one\ndef f(): hook(); dep(); print()\ndef test_f(): f()\n",
        ),
        (
            "foo/__init__.py",
            "def two(): pass\nhook = two\ndef f(): hook()\n",
        ),
        ("a.b.py", "def g(): pass\ndef dotted(): g()\n"),
        ("a/b.py", "def g(): pass\n"),
        (
            "run.py",
            "import foo\nfrom a.b import g\ndef run(): foo.f(); g()\nif __name__ == '__main__': run()\n",
        ),
    ] {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }
    let built = extract_at(dir.clone(), vec![]);
    std::fs::remove_dir_all(dir).unwrap();
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{report:#?}");

    let base = &built.atlas.base;
    let files: BTreeSet<_> = base
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f.file.as_str()))
        .collect();
    assert_eq!(
        files,
        [
            ("./a.b.py::dotted", "a.b.py"),
            ("./a.b.py::g", "a.b.py"),
            ("./foo.py::f", "foo.py"),
            ("./foo.py::one", "foo.py"),
            ("./foo.py::test_f", "foo.py"),
            ("a.b::g", "a/b.py"),
            ("foo::f", "foo/__init__.py"),
            ("foo::two", "foo/__init__.py"),
            ("run::<module>", "run.py"),
            ("run::run", "run.py"),
        ]
        .into()
    );
    let edges: BTreeSet<_> = base
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        edges,
        [
            ("./a.b.py::dotted", "./a.b.py::g"),
            ("./foo.py::f", "./foo.py::one"),
            ("./foo.py::test_f", "./foo.py::f"),
            ("foo::f", "foo::two"),
            ("run::<module>", "run::run"),
            ("run::run", "a.b::g"),
            ("run::run", "foo::f"),
        ]
        .into()
    );
    let external: Vec<_> = built
        .export
        .external_calls
        .iter()
        .map(|c| (c.from_id.as_str(), c.module.as_str(), c.attr.as_str()))
        .collect();
    assert_eq!(external, [("./foo.py::f", "os", "path")]);
    assert_eq!(built.export.functions["foo.f"], "foo::f");
    assert_eq!(built.atlas.tests.unwrap()[0].krate.as_deref(), Some("foo"));
}
