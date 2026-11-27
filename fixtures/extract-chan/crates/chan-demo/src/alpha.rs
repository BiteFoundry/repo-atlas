//! First module with a private `Ping` message type.
use tokio::sync::mpsc;

struct Ping;

/// Sends `alpha::Ping` over an mpsc channel.
fn send_ping(tx: &mpsc::UnboundedSender<Ping>) {
    let _ = tx.send(Ping);
}

/// Receives `alpha::Ping` from an mpsc channel.
async fn recv_ping(mut rx: mpsc::UnboundedReceiver<Ping>) -> bool {
    rx.recv().await.is_some()
}

/// Wires and runs the alpha ping channel.
pub async fn run() -> bool {
    let (tx, rx) = mpsc::unbounded_channel();
    send_ping(&tx);
    recv_ping(rx).await
}
