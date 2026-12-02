//! Run the integration inputs against the test build, where extraction also compares
//! intermediate summaries, process bodies, test rows and counters with their serial versions.
#[path = "../callable_refs.rs"]
mod callable_refs;
#[path = "../generic.rs"]
mod generic;
#[path = "../process_test.rs"]
mod process_test;
#[path = "../runtime_logger.rs"]
mod runtime_logger;
#[path = "../test_deps.rs"]
mod test_deps;
