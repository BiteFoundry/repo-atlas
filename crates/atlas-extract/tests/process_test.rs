//! Child-process test entries via `CARGO_BIN_EXE_<name>` (RCA 5): positive and negative cases,
//! including local variables, helpers, constants, non-executing negative cases, and same-named
//! binaries in different Cargo packages.
#[path = "process_test/commands.rs"]
mod commands;
#[path = "process_test/entries.rs"]
mod entries;
#[path = "process_test/fixture.rs"]
mod fixture;
