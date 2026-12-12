//! Regression tests for runtime logger registration and emission edges (RCA 4 / section 1C).
//! Verifies:
//! - crate-root `log::Log` trait + `log::set_boxed_logger(Box::new(sink))` identification,
//! - product log emissions connect with inferred `dyn` edges to `<Impl as Log>::log` (reaching the
//!   underlying writer) only in the matching binary program,
//! - registration alone creates no write/log path,
//! - normal emission never connects to `Log::flush`,
//! - separate test loggers (integration tests and uncalled test helpers) and same-named
//!   macros/functions from other crates are excluded,
//! - general crate-root library trait callbacks with `Box::new(x)` also work.
#[path = "runtime_logger/execution.rs"]
mod execution;
#[path = "runtime_logger/fixture.rs"]
mod fixture;
#[path = "runtime_logger/registration.rs"]
mod registration;
