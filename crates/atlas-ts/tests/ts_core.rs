use atlas_model::{
    hash::body_hash,
    schema::{BaseCommit, Repo},
};
use atlas_ts::{Built, Options, build};
use std::{collections::BTreeSet, path::PathBuf, process::Command};

fn fixture() -> Built {
    build(&Options {
        dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-core"),
        repo: Repo {
            name: "ts-core".into(),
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
fn finds_calls_entries_and_bridge_exports() {
    let built = fixture();
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{report:#?}");
    assert_eq!(built.atlas.repo.lang.as_deref(), Some("typescript"));
    assert_eq!(built.atlas.crates[0].name, "ts-core");
    let has = |from: &str, to: &str, kind, via| {
        built.atlas.base.edges.iter().any(|e| {
            e.from == from
                && e.to == to
                && e.kind.as_str() == kind
                && e.via.as_deref().unwrap_or("") == via
        })
    };
    for (from, to, kind, via) in [
        ("run::run", "src/leaf::default", "call", ""),
        ("run::run", "src/legacy::legacy", "call", ""),
        ("run::run", "run::closure.<locals>.local", "dyn", "ts var"),
        ("run::run", "run::Sub.m", "call", ""),
        ("run::Sub.m", "run::Base.m", "call", ""),
        ("run::dispatch", "run::Sub.m", "dyn", "ts dyn"),
        ("run::dispatch", "run::More.m", "dyn", "ts dyn"),
        ("run::narrow", "run::Sub.m", "call", ""),
        ("run::closure.<locals>.local", "src/leaf::leaf", "call", ""),
        ("run::run", "src/leaf::leaf", "call", "ts callback"),
        ("src/ui::route", "src/leaf::leaf", "call", ""),
        ("src/ui::route", "src/leaf::default", "call", ""),
        ("src/ui::<module>", "src/ui::Component", "call", ""),
        ("src/ui::<module>", "src/ui::route", "call", "ts callback"),
        ("src/ui::<module>", "src/ui::route", "spawn", "ts spawn"),
    ] {
        assert!(
            has(from, to, kind, via),
            "missing {from} -> {to} ({kind}, {via})"
        );
    }
    let symbol = &built.export.functions["src/leaf::leaf"];
    let leaf = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| &f.id == symbol)
        .unwrap();
    assert_eq!(leaf.symbol.as_ref(), Some(symbol));
    assert_eq!(leaf.summary.as_deref(), Some("Return the input length."));
    assert_eq!(leaf.hash, body_hash(&leaf.code));
    assert!(
        built
            .atlas
            .base
            .commands
            .iter()
            .any(|c| c.group == "HTTP API"
                && c.verb == "GET"
                && c.label == "/api/users"
                && c.root == "src/ui::route")
    );
    let test = &built.atlas.tests.unwrap()[0];
    assert_eq!(test.framework.as_deref(), Some("js-test"));
    assert_eq!(test.entry.as_deref().unwrap(), ["src/ui::route"]);
    let http: Vec<_> = built
        .export
        .http_calls
        .iter()
        .map(|h| (h.method.as_str(), h.path.as_str()))
        .collect();
    assert_eq!(http, [("GET", "/api/users/*"), ("POST", "/api/users")]);
    assert_eq!(built.export.tauri_invokes[0].command, "greet");
}

#[test]
fn new_sub_does_not_fan_out() {
    let edges = fixture().atlas.base.edges;
    let exact: Vec<_> = edges
        .iter()
        .filter(|e| e.from == "run::exact")
        .map(|e| (e.to.as_str(), e.kind.as_str(), e.via.as_deref()))
        .collect();
    assert_eq!(exact, [("run::Sub.m", "call", None)]);
}

#[test]
fn tuple_hook_does_not_leak_caller_arguments() {
    let dir = std::env::temp_dir().join(format!("atlas-ts-tuple-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("app.tsx"),
        r#"
function useState<T>(initial: T | (() => T)): [T, (v: T) => void] {
  const resolve = () => (typeof initial === "function" ? (initial as () => T)() : initial);
  const setState = (_v: T) => {};
  return [resolve(), setState];
}
function initA() { return 1; }
function Box(_p: { value: unknown }) { return null; }
export function appA() {
  const [v] = useState(initA);
  return <Box value={v} />;
}
export function appB() {
  const [v, setV] = useState(0);
  setV(2);
  return <Box value={v} />;
}
window.addEventListener("load", appB);
"#,
    )
    .unwrap();
    let built = build(&Options {
        dir: dir.clone(),
        repo: Repo {
            name: "tuple".into(),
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
    let app_b_targets: Vec<_> = built
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == "app::appB")
        .map(|e| e.to.as_str())
        .collect();
    assert!(
        app_b_targets.contains(&"app::useState.<locals>.setState"),
        "expected setter edge, got {app_b_targets:?}"
    );
    assert!(
        !app_b_targets.contains(&"app::initA"),
        "caller A argument leaked into appB: {app_b_targets:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires Node 24"]
fn runtime_trace_has_full_workspace_pair_recall() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("node")
        .current_dir(root)
        .args([
            "scripts/ts-trace.mjs",
            "fixtures/ts-core",
            "fixtures/ts-core/run.ts",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let traced: BTreeSet<(String, String)> = serde_json::from_slice(&output.stdout).unwrap();
    let found: BTreeSet<_> = fixture()
        .atlas
        .base
        .edges
        .into_iter()
        .map(|e| (e.from, e.to))
        .collect();
    assert!(!traced.is_empty());
    let missing: Vec<_> = traced.difference(&found).collect();
    assert!(missing.is_empty(), "missing runtime pairs: {missing:?}");
    println!(
        "runtime pair recall: {}/{} (100%)",
        traced.len(),
        traced.len()
    );
}
