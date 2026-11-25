//! A shared event log. Called from many places.

/// Records that something happened.
pub fn event(name: &str) {
    eprintln!("event {name}");
}
