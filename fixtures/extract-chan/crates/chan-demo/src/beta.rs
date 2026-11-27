//! Second module with its own distinct private `Ping` message type.
use tokio::sync::mpsc;

struct Ping;

/// Sends `beta::Ping` over an mpsc channel.
fn send_ping(tx: &mpsc::UnboundedSender<Ping>) {
    let _ = tx.send(Ping);
}

/// Receives `beta::Ping` from an mpsc channel.
async fn recv_ping(mut rx: mpsc::UnboundedReceiver<Ping>) -> bool {
    rx.recv().await.is_some()
}

/// Wires and runs the beta ping channel.
pub async fn run() -> bool {
    let (tx, rx) = mpsc::unbounded_channel();
    send_ping(&tx);
    recv_ping(rx).await
}
