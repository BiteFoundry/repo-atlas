use super::fixture;
use atlas_engine::{Engine, NowhereReach};
use atlas_model::schema::EdgeKind;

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
