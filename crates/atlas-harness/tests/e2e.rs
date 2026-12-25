//! The whole loop on a small cargo repository, with scripts in place of the agent and of
//! `repo-atlas build`: the worktree, the retries with feedback, the rollback, the commit, the atlas
//! handed on to the next candidate, and the log.

#[path = "e2e/cpp.rs"]
mod cpp;
#[path = "e2e/cpp_rsi.rs"]
mod cpp_rsi;
#[path = "e2e/p4_rsi.rs"]
mod p4_rsi;
#[path = "e2e/perf.rs"]
mod perf;
#[path = "e2e/ratchet.rs"]
mod ratchet;
#[path = "e2e/rsi.rs"]
mod rsi;
#[path = "e2e/rsi_phase2.rs"]
mod rsi_phase2;
#[path = "e2e/rsi_phase4.rs"]
mod rsi_phase4;
#[path = "e2e/v010_harness_perf.rs"]
mod v010_harness_perf;
#[path = "e2e/v011_dogfood_ops.rs"]
mod v011_dogfood_ops;
#[path = "e2e/v012_harness_polish.rs"]
mod v012_harness_polish;
#[path = "e2e/v057_rsi.rs"]
mod v057_rsi;
#[path = "e2e/v080_phase2.rs"]
mod v080_phase2;
#[path = "e2e/v090_ops_rsi.rs"]
mod v090_ops_rsi;
#[path = "e2e/workspace.rs"]
mod workspace;
