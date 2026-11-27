//! Helper binary invoked only by integration tests.

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    println!("fixture:{mode}");
}
