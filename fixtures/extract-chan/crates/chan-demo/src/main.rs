//! Channel and `select!` fixture for atlas-extract.
mod alpha;
mod beta;

use std::time::Duration;
use tokio::sync::{broadcast, mpsc, watch};

/// Background indexing event delivered to the UI loop.
#[derive(Debug, Clone)]
enum CoreEvent {
    Updated { count: usize },
}

/// Active note focus shared through a watch channel.
#[derive(Debug, Clone, Default)]
struct FocusTarget {
    note: String,
}

/// Terminal event sent from a dedicated OS reader thread.
#[derive(Debug, Clone)]
enum ReaderMsg {
    Event(u8),
    Eof,
}

/// Holds a watch sender for focus updates.
struct FocusController {
    focus_tx: watch::Sender<FocusTarget>,
}

impl FocusController {
    /// Sends a local variable through a watch channel and reads the sender's current value.
    fn set_focus(&self, target: FocusTarget) {
        let _ = self.focus_tx.send(target);
        let _cur = self.focus_tx.borrow();
    }
}

/// Reads events from a dedicated OS thread over an unbounded channel stored in struct fields.
struct EventReader {
    rx: mpsc::UnboundedReceiver<ReaderMsg>,
    tx: mpsc::UnboundedSender<ReaderMsg>,
}

impl EventReader {
    /// Spawns a named OS thread that forwards reader messages.
    fn start() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let thread_tx = tx.clone();
        let _ = std::thread::Builder::new()
            .name("chan-demo-reader".to_string())
            .spawn(move || {
                let code = read_one_event();
                if thread_tx.send(ReaderMsg::Event(code)).is_err() {
                    let _ = thread_tx.send(ReaderMsg::Eof);
                }
            });
        Self { rx, tx }
    }

    /// Awaits the next message from the receiver field.
    async fn recv(&mut self) -> Option<u8> {
        match self.rx.recv().await {
            Some(ReaderMsg::Event(code)) => Some(code),
            Some(ReaderMsg::Eof) | None => None,
        }
    }

    /// Polls the receiver field without blocking.
    fn try_recv(&mut self) -> Option<u8> {
        let _keep = &self.tx;
        match self.rx.try_recv() {
            Ok(ReaderMsg::Event(code)) => Some(code),
            _ => None,
        }
    }
}

/// Produces one input byte on the reader thread.
fn read_one_event() -> u8 {
    1
}

/// Emits a struct-variant CoreEvent over an mpsc channel.
fn emit_core_event(events_tx: &mpsc::UnboundedSender<CoreEvent>, count: usize) {
    let _ = events_tx.send(CoreEvent::Updated { count });
}

/// Broadcasts a unit shutdown signal.
fn request_shutdown(shutdown_tx: &broadcast::Sender<()>) {
    let _ = shutdown_tx.send(());
}

/// Watches focus changes via `changed` and `borrow_and_update`.
async fn watch_focus(mut rx: watch::Receiver<FocusTarget>) -> String {
    let _ = rx.changed().await;
    rx.borrow_and_update().note.clone()
}

/// Reads the current focus target via `watch::Receiver::borrow`.
fn peek_focus(rx: &watch::Receiver<FocusTarget>) -> String {
    rx.borrow().note.clone()
}

/// Handles one animation tick.
fn on_tick(step: usize) -> usize {
    step + 1
}

/// Applies a CoreEvent received in the select loop.
fn handle_core_event(ev: CoreEvent) -> usize {
    match ev {
        CoreEvent::Updated { count } => count,
    }
}

/// Processes a reader event byte.
fn handle_reader_event(code: u8) -> usize {
    usize::from(code)
}

/// Runs when all guarded select branches are disabled.
fn on_idle() -> usize {
    0
}

/// Main event loop using `tokio::select!` with `biased;`, guards, and `else =>`.
async fn run_loop(
    mut events_rx: mpsc::UnboundedReceiver<CoreEvent>,
    mut shutdown_rx: broadcast::Receiver<()>,
    reader: &mut EventReader,
    animating: bool,
) -> usize {
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let mut total = 0;
    loop {
        let delta = tokio::select! {
            biased;
            _ = shutdown_rx.recv() => break,
            _ = tick.tick(), if animating => {
                on_tick(total)
            }
            Some(ev) = events_rx.recv() => {
                handle_core_event(ev)
            }
            Some(code) = reader.recv() => {
                let extra = reader.try_recv().map(usize::from).unwrap_or(0);
                handle_reader_event(code) + extra
            }
            else => on_idle(),
        };
        total += delta;
        break;
    }
    total
}

/// Starts the channel demo.
#[tokio::main]
async fn main() {
    let (events_tx, events_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let (shutdown_tx, shutdown_rx) = broadcast::channel::<()>(4);
    let (focus_tx, focus_rx) = watch::channel(FocusTarget::default());
    let ctrl = FocusController { focus_tx };
    let mut reader = EventReader::start();

    emit_core_event(&events_tx, 3);
    ctrl.set_focus(FocusTarget {
        note: "inbox".into(),
    });
    let _ = peek_focus(&focus_rx);
    tokio::spawn(watch_focus(focus_rx));
    request_shutdown(&shutdown_tx);
    let _ = alpha::run().await;
    let _ = beta::run().await;
    let _ = run_loop(events_rx, shutdown_rx, &mut reader, true).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_increments() {
        assert_eq!(on_tick(1), 2);
    }
}
