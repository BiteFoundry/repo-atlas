//! In-memory cumulative 2-stage retry carry-over for v2 Stage 2b misses (Lane 4).

use crate::measure::WorkloadBench;
use std::path::PathBuf;

/// Preserved previous attempt state for a clean non-holdout Stage 2b benchmark miss.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct CarryOver {
    pub parent_id: String,
    pub round: u32,
    pub candidate_id: String,
    pub arm_index: usize,
    pub attempt: u32,
    pub slot_name: String,
    pub frozen_src: PathBuf,
    pub diff_stat: String,
    pub workloads: Vec<WorkloadBench>,
    pub reason: String,
}
