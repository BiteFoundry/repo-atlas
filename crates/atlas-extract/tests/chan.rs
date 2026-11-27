//! fixtures/extract-chan: `select!` arms, SCIP channel message types (local variable send, field
//! receiver, enum struct variant), `()` signal channels, `watch::Receiver`, and
//! `std::thread::Builder::spawn` (BUILD-GUIDE 2.3).
use pretty_assertions::assert_eq;

mod chan_input;

fn built() -> (atlas_model::Atlas, atlas_extract::BuildReport) {
    let (index, ws) = chan_input::load();
    chan_input::build(&index, &ws)
}

#[test]
fn matches_the_committed_data() {
    let (atlas, _) = built();
    let want = std::fs::read_to_string(chan_input::dir().join("atlas-data.json"))
        .expect("atlas-data.json");
    assert_eq!(
        atlas_extract::to_text(&atlas),
        want,
        "cargo run -p atlas-extract --example chan-index 로 다시 만들 수 있음"
    );
}

#[test]
fn the_data_passes_validation() {
    let (atlas, _) = built();
    let report = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(report.ok(), "{:?}", report.errors);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}

#[test]
fn channels_select_watch_and_thread_builder() {
    let (a, r) = built();
    let e = |from: &str, to: &str| {
        let f = |s: &str| format!("chan_demo::{s}");
        a.base
            .edges
            .iter()
            .find(|e| e.from == f(from) && e.to == f(to))
            .map(|e| {
                (
                    e.kind.as_str(),
                    e.conf.is_some(),
                    e.cond.as_deref(),
                    e.via.as_deref(),
                )
            })
    };

    // select! arms carry condition labels for guarded, plain and else branches
    assert_eq!(
        e("run_loop", "on_tick"),
        Some((
            "call",
            false,
            Some("[select: tick.tick() if animating]"),
            None
        ))
    );
    assert_eq!(
        e("run_loop", "handle_core_event"),
        Some(("call", false, Some("[select: events_rx.recv()]"), None))
    );
    assert_eq!(
        e("run_loop", "EventReader::try_recv"),
        Some(("call", false, Some("[select: reader.recv()]"), None))
    );
    assert_eq!(
        e("run_loop", "handle_reader_event"),
        Some(("call", false, Some("[select: reader.recv()]"), None))
    );
    assert_eq!(
        e("run_loop", "on_idle"),
        Some(("call", false, Some("[select: else]"), None))
    );

    // CoreEvent sent as struct variant reaches select! receiver
    assert_eq!(
        e("emit_core_event", "run_loop"),
        Some(("chan", true, None, Some("CoreEvent 채널 ⇢")))
    );

    // std::thread::Builder::spawn creates a spawn edge and sends ReaderMsg to field receivers
    assert_eq!(
        e("EventReader::start", "read_one_event"),
        Some(("spawn", false, None, None))
    );
    assert_eq!(
        e("EventReader::start", "EventReader::recv"),
        Some(("chan", true, None, Some("ReaderMsg 채널 ⇢")))
    );
    assert_eq!(
        e("EventReader::start", "EventReader::try_recv"),
        Some(("chan", true, None, Some("ReaderMsg 채널 ⇢")))
    );

    // Local-variable send reaches watch::Receiver::changed/borrow_and_update/borrow
    assert_eq!(
        e("FocusController::set_focus", "watch_focus"),
        Some(("chan", true, None, Some("FocusTarget 채널 ⇢")))
    );
    assert_eq!(
        e("FocusController::set_focus", "peek_focus"),
        Some(("chan", true, None, Some("FocusTarget 채널 ⇢")))
    );

    // Unit `()` channel is counted as a signal channel without producing a chan edge or unknown
    assert_eq!(e("request_shutdown", "run_loop"), None);
    assert_eq!(r.adapters.unknown_messages, 0);
    assert_eq!(r.adapters.signal_channels, 1);

    // Distinct private `Ping` types in separate modules do not cross-connect
    assert_eq!(
        e("alpha::send_ping", "alpha::recv_ping"),
        Some(("chan", true, None, Some("Ping 채널 ⇢")))
    );
    assert_eq!(
        e("beta::send_ping", "beta::recv_ping"),
        Some(("chan", true, None, Some("Ping 채널 ⇢")))
    );
    assert_eq!(e("alpha::send_ping", "beta::recv_ping"), None);
    assert_eq!(e("beta::send_ping", "alpha::recv_ping"), None);
}
