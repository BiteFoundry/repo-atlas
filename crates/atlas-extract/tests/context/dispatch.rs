use super::fixture;
use atlas_engine::{Engine, NowhereReach};
use atlas_model::schema::Atlas;
use atlas_model::{packed, validate};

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
    // a packed bundle keeps no call places
    let kept = reloaded
        .base
        .edges
        .iter()
        .cloned()
        .map(|e| atlas_model::schema::Edge { sites: None, ..e });
    assert_eq!(decoded.base.edges, kept.collect::<Vec<_>>());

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
