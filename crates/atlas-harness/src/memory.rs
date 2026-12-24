#![allow(dead_code)] // Wave 0 stub; Lane 6 implements cross-run RSI learning memory.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPolicy {
    pub enabled: bool,
    pub retry_memory: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryHint {
    pub lessons: Vec<String>,
    pub failed_rounds: usize,
    pub demote: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryView {
    pub policy: MemoryPolicy,
    pub by_candidate: BTreeMap<String, MemoryHint>,
}

impl MemoryView {
    pub fn hint_for(&self, candidate_id: &str) -> Option<&MemoryHint> {
        self.by_candidate.get(candidate_id)
    }

    pub fn is_demoted(&self, candidate_id: &str) -> bool {
        !self.policy.retry_memory
            && self
                .by_candidate
                .get(candidate_id)
                .is_some_and(|h| h.demote)
    }
}
