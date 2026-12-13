use atlas_go::{Built, Options, build};
use atlas_model::{
    hash::body_hash,
    schema::{BaseCommit, Repo},
};
use std::path::PathBuf;

fn fixture() -> Built {
    build(&Options {
        dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/go-core"),
        repo: Repo {
            name: "go-core".into(),
            lang: None,
            badge: None,
            example: None,
            version: None,
            library: None,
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
fn finds_go_calls_interfaces_goroutines_entries_and_tests() {
    let built = fixture();
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{report:#?}");
    assert_eq!(built.atlas.repo.lang.as_deref(), Some("go"));
    assert_eq!(built.files, 4);

    let has = |from: &str, to: &str, kind, via| {
        built.atlas.base.edges.iter().any(|e| {
            e.from == from
                && e.to == to
                && e.kind.as_str() == kind
                && e.via.as_deref().unwrap_or("") == via
        })
    };

    for (from, to, kind, via) in [
        // Direct package & cross-package calls, generics, init
        ("cmd/app::main.init", "cmd/app::boot", "call", ""),
        ("cmd/app::main", "pkg/store::Map", "call", ""),
        ("cmd/app::main", "cmd/app::runServe", "call", ""),
        ("cmd/app::runServe", "pkg/store::NewMemStore", "call", ""),
        ("cmd/app::runServe", "pkg/web::NewServer", "call", ""),
        (
            "cmd/app::runServe",
            "pkg/web::Server.CreateItem",
            "call",
            "",
        ),
        // Embedded struct method promotion (MemStore -> BaseStore -> Logger.Log)
        (
            "pkg/store::MemStore.Get",
            "pkg/store::Logger.Log",
            "call",
            "",
        ),
        (
            "pkg/store::BaseStore.Put",
            "pkg/store::Logger.Log",
            "call",
            "",
        ),
        // Structural interface dispatch (Store -> MemStore + SqlStore)
        (
            "pkg/web::Server.GetItem",
            "pkg/store::MemStore.Get",
            "dyn",
            "go iface",
        ),
        (
            "pkg/web::Server.GetItem",
            "pkg/store::SqlStore.Get",
            "dyn",
            "go iface",
        ),
        // Promoted method satisfies interface Put (BaseStore.Put via MemStore)
        (
            "pkg/web::Server.CreateItem",
            "pkg/store::BaseStore.Put",
            "dyn",
            "go iface",
        ),
        (
            "pkg/web::Server.CreateItem",
            "pkg/store::SqlStore.Put",
            "dyn",
            "go iface",
        ),
        // Stdlib http.Handler dispatch
        (
            "pkg/web::DispatchHandler",
            "pkg/web::Server.ServeHTTP",
            "dyn",
            "go iface",
        ),
        // Goroutine spawn & defer
        (
            "pkg/web::Server.GetItem",
            "pkg/web::Server.background",
            "spawn",
            "goroutine",
        ),
        (
            "pkg/web::Server.GetItem",
            "pkg/web::Server.cleanup",
            "call",
            "defer",
        ),
        // Field func value, map of funcs, slice range of funcs, higher-order param
        (
            "pkg/web::Server.GetItem",
            "pkg/web::finish",
            "dyn",
            "go var",
        ),
        (
            "pkg/web::Server.GetItem",
            "pkg/web::healthCheck",
            "dyn",
            "go map",
        ),
        (
            "pkg/web::Server.GetItem",
            "pkg/web::stepOne",
            "dyn",
            "go var",
        ),
        ("pkg/store::Map", "cmd/app::transform", "dyn", "go var"),
        // Type assertion & type switch narrowing
        (
            "pkg/web::Server.GetItem",
            "pkg/store::MemStore.Flush",
            "call",
            "",
        ),
        (
            "pkg/web::Server.GetItem",
            "pkg/store::SqlStore.Ping",
            "call",
            "",
        ),
    ] {
        assert!(
            has(from, to, kind, via),
            "missing edge {from} -> {to} ({kind}, {via})\nall edges from {from}: {:?}",
            built
                .atlas
                .base
                .edges
                .iter()
                .filter(|e| e.from == from)
                .map(|e| (&e.to, e.kind.as_str(), e.via.as_deref()))
                .collect::<Vec<_>>()
        );
    }

    // Doc comment summary & body hash
    let new_mem = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.id == "pkg/store::NewMemStore")
        .unwrap();
    assert_eq!(
        new_mem.summary.as_deref(),
        Some("NewMemStore creates an in-memory store.")
    );
    assert_eq!(new_mem.hash, body_hash(&new_mem.code));

    // Entry commands: main, net/http (Go 1.22 verb + Handle ServeHTTP), grouped POST, Cobra CLI
    for (group, verb, label, root) in [
        ("CLI", "MAIN", "cmd/app", "cmd/app::main"),
        ("CLI", "CMD", "serve", "cmd/app::runServe"),
        (
            "HTTP API",
            "GET",
            "/api/items/{id}",
            "pkg/web::Server.GetItem",
        ),
        ("HTTP API", "ANY", "/static/", "pkg/web::Server.ServeHTTP"),
        (
            "HTTP API",
            "POST",
            "/api/v1/items",
            "pkg/web::Server.CreateItem",
        ),
    ] {
        assert!(
            built.atlas.base.commands.iter().any(|c| {
                c.group == group && c.verb == verb && c.label == label && c.root == root
            }),
            "missing command ({group}, {verb}, {label}, {root}); got: {:#?}",
            built.atlas.base.commands
        );
    }

    // Go tests
    let tests = built.atlas.tests.as_ref().expect("go tests");
    assert!(tests.iter().any(|t| {
        t.name == "TestStore"
            && t.framework.as_deref() == Some("go-test")
            && t.entry.as_deref() == Some(&["pkg/store::TestStore".to_string()][..])
    }));
}

#[test]
fn concrete_struct_and_param_strip_do_not_fan_out() {
    let built = fixture();
    let exact: Vec<_> = built
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == "pkg/web::ExactMemOnly")
        .map(|e| (e.to.as_str(), e.kind.as_str(), e.via.as_deref()))
        .collect();
    assert!(exact.contains(&("pkg/store::MemStore.Get", "call", None)));
    assert!(
        !exact
            .iter()
            .any(|(to, _, _)| *to == "pkg/store::SqlStore.Get"),
        "concrete *MemStore fanned out to SqlStore: {exact:?}"
    );
    assert!(
        !built
            .atlas
            .base
            .edges
            .iter()
            .any(|e| e.from == "pkg/web::CallerB" && e.to == "pkg/web::secretInit"),
        "CallerA arg leaked into CallerB through generic wrap"
    );
}

#[test]
fn single_type_arg_generics_handlerfunc_method_and_iface_return_narrowing() {
    let dir = std::env::temp_dir().join(format!("atlas-go-phase2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("go.mod"), "module example.com/p2\n\ngo 1.22\n").unwrap();
    std::fs::write(
        dir.join("main.go"),
        r#"package main

type Render interface { Render() }
type HTML struct{}
func (HTML) Render() {}
type PDF struct{}
func (PDF) Render() {}

func makeHTML() Render { return HTML{} }

type Chain struct{}
func NewChain() Chain { return Chain{} }
func (c Chain) HandlerFunc(fn func()) {}

func getTyped[T any](v T) T { return v }
func leaf() {}

func main() {
	_ = getTyped[bool](true)
	NewChain().HandlerFunc(leaf)
	r := makeHTML()
	r.Render()
}
"#,
    )
    .unwrap();
    let built = build(&Options {
        dir: dir.clone(),
        repo: Repo {
            name: "p2".into(),
            lang: None,
            badge: None,
            example: None,
            version: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "test".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        exclude: vec![],
    })
    .unwrap();
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{report:#?}");
    let main_targets: Vec<_> = built
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == "main::main")
        .map(|e| e.to.as_str())
        .collect();
    assert!(main_targets.contains(&"main::getTyped"), "{main_targets:?}");
    assert!(main_targets.contains(&"main::NewChain"), "{main_targets:?}");
    assert!(
        main_targets.contains(&"main::Chain.HandlerFunc"),
        "{main_targets:?}"
    );
    assert!(
        main_targets.contains(&"main::HTML.Render"),
        "{main_targets:?}"
    );
    assert!(
        !main_targets.contains(&"main::PDF.Render"),
        "makeHTML() should narrow to HTML, not fan out to PDF: {main_targets:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn interface_dispatch_excludes_incompatible_signatures() {
    let built = fixture();
    for (caller, target) in [
        ("pkg/web::DispatchHandler", "pkg/web::Server.ServeHTTP"),
        ("pkg/web::DispatchPair", "pkg/web::Fits.Pair"),
    ] {
        let targets: Vec<_> = built
            .atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from == caller && e.via.as_deref() == Some("go iface"))
            .map(|e| e.to.as_str())
            .collect();
        assert_eq!(targets, [target]);
    }
}
