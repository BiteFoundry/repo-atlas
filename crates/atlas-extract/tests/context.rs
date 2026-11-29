//! Context-specific channel and trait paths in a real rust-analyzer index.
use atlas_engine::{Engine, NowhereReach};
use atlas_extract::{Input, config::Config, index::Index, workspace::Workspace};
use atlas_model::{
    packed,
    schema::{Atlas, BaseCommit, EdgeKind, Repo},
    validate,
};
use std::path::Path;

fn fixture() -> Atlas {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/extract-context");
    let index = Index::from_bytes(&std::fs::read(dir.join("index.scip")).unwrap()).unwrap();
    let workspace: Workspace =
        serde_json::from_slice(&std::fs::read(dir.join("workspace.json")).unwrap()).unwrap();
    let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).ok();
    atlas_extract::extract(&Input {
        index: &index,
        workspace: &workspace,
        read: &read,
        config: &Config::default(),
        repo: Repo {
            name: "extract-context".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000001".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
    })
    .0
}

#[test]
fn channel_origins_separate_handles_and_shared_senders_while_keeping_unknown_conservative() {
    let reloaded = fixture();
    // 1. Struct-field handle `ClientHandle::submit` must emit chan ONLY to `run_service`,
    //    NEVER to `SyncDriver::drain`.
    let submit_chans: Vec<&str> = reloaded
        .base
        .edges
        .iter()
        .filter(|e| e.from == "chanctx::ClientHandle::submit" && e.kind == EdgeKind::Chan)
        .map(|e| e.to.as_str())
        .collect();
    assert_eq!(submit_chans, vec!["chanctx::run_service"]);

    // 2. Context-sensitive reachability through shared `forward_job`:
    let engine = Engine::new(&reloaded).expect("engine");
    let view = engine.view(0);

    // Product binary reaches `run_service` & `forward_job`, NOT `SyncDriver::drain`!
    assert!(
        view.path_to("bin:chanctx", "chanctx::run_service")
            .is_some()
    );
    assert!(
        view.path_to("bin:chanctx", "chanctx::forward_job")
            .is_some()
    );
    assert!(
        view.path_to("bin:chanctx", "chanctx::SyncDriver::drain")
            .is_none()
    );

    // Driver path reaches `forward_job` and `SyncDriver::drain`, NOT `run_service`!
    let step_node = view.graph.node("chanctx::SyncDriver::step").unwrap();
    let step_r = view.graph.bfs(step_node);
    assert!(step_r.has(view.graph.node("chanctx::forward_job").unwrap()));
    assert!(step_r.has(view.graph.node("chanctx::SyncDriver::drain").unwrap()));
    assert!(!step_r.has(view.graph.node("chanctx::run_service").unwrap()));

    // Unknown-origin `external_send` conservatively reaches BOTH receivers!
    let ext_node = view.graph.node("chanctx::external_send").unwrap();
    let ext_r = view.graph.bfs(ext_node);
    assert!(ext_r.has(view.graph.node("chanctx::run_service").unwrap()));
    assert!(ext_r.has(view.graph.node("chanctx::SyncDriver::drain").unwrap()));

    // `SyncDriver::drain` is unreached from commands and classified as testOnly!
    let test_roots: Vec<&str> = reloaded
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .flat_map(|t| t.entry.as_deref().unwrap_or_default())
        .map(String::as_str)
        .collect();
    match view.nowhere_reach(Some(&test_roots), Some(&[])) {
        NowhereReach::Complete { test_only, .. } => {
            assert!(
                test_only.contains(&"chanctx::SyncDriver::drain"),
                "test_only={test_only:?}"
            );
        }
        NowhereReach::Unknown => panic!("expected complete"),
    }
}

#[test]
fn dyn_and_generic_receiver_contexts_default_overrides_and_recursion() {
    let atlas = fixture();
    // JSON persistence, validation, and packed v4 round-trip parity
    let json = serde_json::to_string(&atlas).expect("serialize");
    let val: serde_json::Value = serde_json::from_str(&json).expect("value");
    let vrep = validate(&val);
    assert!(vrep.ok(), "validate failed: {:?}", vrep.errors);
    let reloaded = Atlas::from_json(&json).expect("reload");
    let (blob, code) = packed::encode(&reloaded);
    let decoded = packed::decode_with_code(&blob, &code).expect("decode");
    assert_eq!(decoded.base.edges, reloaded.base.edges);

    let engine = Engine::new(&decoded).expect("engine");
    let view = engine.view(0);

    // Product binary (`main`): reaches BgExecutor::run, BgExecutor::run_io, dispatch, dispatch_nested.
    // Must NOT reach InlineExecutor, ManualExecutor, or default Executor::run_io!
    for yes in [
        "dynctx::dispatch",
        "dynctx::dispatch_nested",
        "dynctx::<BgExecutor as Executor>::run",
        "dynctx::<BgExecutor as Executor>::run_io",
    ] {
        assert!(
            view.path_to("bin:dynctx", yes).is_some(),
            "product should reach {yes}"
        );
    }
    for no in [
        "dynctx::<InlineExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run_io",
        "dynctx::Executor::run_io",
    ] {
        assert!(
            view.path_to("bin:dynctx", no).is_none(),
            "product must NOT reach {no}"
        );
    }

    // Driver path (instantiated with InlineExecutor & ManualExecutor including Mutex::lock().unwrap()):
    // reaches InlineExecutor::run, ManualExecutor::{run, run_io}, AND inherited default Executor::run_io,
    // and does NOT falsely reach BgExecutor::{run, run_io}!
    let step_node = view.graph.node("dynctx::Driver<E>::step").unwrap();
    let step_r = view.graph.bfs(step_node);
    for yes in [
        "dynctx::<InlineExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run_io",
        "dynctx::Executor::run_io",
    ] {
        assert!(
            step_r.has(view.graph.node(yes).unwrap()),
            "Driver::step should reach {yes}"
        );
    }
    for no in [
        "dynctx::<BgExecutor as Executor>::run",
        "dynctx::<BgExecutor as Executor>::run_io",
    ] {
        assert!(
            !step_r.has(view.graph.node(no).unwrap()),
            "Driver::step must NOT reach {no}"
        );
    }

    // Unconstrained `open_caller(&dyn Executor)` conservatively reaches ALL impls + default!
    let open_node = view.graph.node("dynctx::open_caller").unwrap();
    let open_r = view.graph.bfs(open_node);
    for yes in [
        "dynctx::<BgExecutor as Executor>::run",
        "dynctx::<BgExecutor as Executor>::run_io",
        "dynctx::<InlineExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run_io",
        "dynctx::Executor::run_io",
    ] {
        assert!(
            open_r.has(view.graph.node(yes).unwrap()),
            "open_caller should conservatively reach {yes}"
        );
    }

    // All 4 test-only impls/default methods are classified under `testOnly` (not silently lost).
    let test_roots: Vec<&str> = decoded
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .flat_map(|t| t.entry.as_deref().unwrap_or_default())
        .map(String::as_str)
        .collect();
    match view.nowhere_reach(Some(&test_roots), Some(&[])) {
        NowhereReach::Complete { test_only, .. } => {
            for expected in [
                "dynctx::<InlineExecutor as Executor>::run",
                "dynctx::<ManualExecutor as Executor>::run",
                "dynctx::<ManualExecutor as Executor>::run_io",
                "dynctx::Executor::run_io",
            ] {
                assert!(
                    test_only.contains(&expected),
                    "expected {expected} in test_only, got {test_only:?}"
                );
            }
        }
        NowhereReach::Unknown => panic!("expected complete"),
    }
}
