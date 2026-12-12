//! End-to-end regression tests for:
//! 1. Serde field rename & nested serde types (with negative controls in the same file)
//! 2. Product `const`/`static`, chained constants, getter-read constants, and local shadowing
//! 3. Dev-only crate helpers & integration-test helpers (with product-graph isolation)
//! 4. Commit-scoped test history, same-name identity across crates and test targets,
//!    before/after `history::extend` (`--append`), and legacy atlas migration.
//! 5. Rust `include_str!` direct literal input-file tracking, same-basename different-directory
//!    disambiguation, per-commit/`--append` parity, JSON `inputFile` reason, and legacy compat.
#[path = "test_deps/dependencies.rs"]
mod dependencies;
#[path = "test_deps/fixture.rs"]
mod fixture;
#[path = "test_deps/history.rs"]
mod history;
#[path = "test_deps/ids.rs"]
mod ids;
#[path = "test_deps/legacy.rs"]
mod legacy;
