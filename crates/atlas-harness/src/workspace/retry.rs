//! In-memory cumulative 2-stage retry carry-over for v2 Stage 2b misses (Lane 4).

use crate::{ledger, measure::WorkloadBench};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Why a rejected attempt's edits were carried over to the next attempt.
#[derive(Debug, Clone)]
pub(crate) enum CarryOverKind {
    Bench(Vec<WorkloadBench>),
    Error { stage: &'static str, detail: String },
}

impl CarryOverKind {
    /// The error of a failed `stage` for the next attempt to fix, none when an agent may not read
    /// it: `detail` names a holdout by the workloads' `roles`, and that attempt starts clean.
    pub fn error(
        stage: &'static str,
        detail: String,
        roles: &BTreeMap<String, String>,
    ) -> Option<Self> {
        let seen = ledger::learning_reason(&Value::Null, &detail, roles);
        let holdout = [ledger::HOLDOUT_FAILED, ledger::HOLDOUT_REGRESSION].contains(&seen.as_str());
        (!holdout).then_some(Self::Error { stage, detail })
    }
}

/// Preserved previous attempt state for a clean non-holdout retry carry-over.
#[derive(Debug, Clone)]
pub(crate) struct CarryOver {
    pub parent_id: String,
    pub round: u32,
    pub candidate_id: String,
    pub arm_index: usize,
    pub attempt: u32,
    pub frozen_src: PathBuf,
    pub diff_stat: String,
    pub kind: CarryOverKind,
}

/// The carry-overs of a run by (parent id, round, candidate id, arm index).
#[derive(Debug, Default)]
pub(crate) struct CarryOverMap(HashMap<(String, u32, String, usize), CarryOver>);

impl CarryOverMap {
    /// Keeps only the newest attempt of an arm and returns the one it replaces.
    pub fn insert(&mut self, carry: CarryOver) -> Option<CarryOver> {
        let key = (
            carry.parent_id.clone(),
            carry.round,
            carry.candidate_id.clone(),
            carry.arm_index,
        );
        self.0.insert(key, carry)
    }

    /// The carry-over of the same arm, only for the attempt right after the one that left it.
    pub fn take_for_attempt(
        &mut self,
        parent_id: &str,
        round: u32,
        candidate_id: &str,
        arm_index: usize,
        next_attempt: u32,
    ) -> Option<CarryOver> {
        let key = (parent_id.into(), round, candidate_id.into(), arm_index);
        if self.0.get(&key)?.attempt.checked_add(1) != Some(next_attempt) {
            return None;
        }
        self.0.remove(&key)
    }

    pub fn clear_for_parent(&mut self, parent_id: &str) {
        self.0.retain(|(parent, ..), _| parent != parent_id);
    }

    /// The slot folders whose frozen source an attempt may still start from.
    pub(super) fn kept_works(&self) -> HashSet<&Path> {
        (self.0.values())
            .filter_map(|c| c.frozen_src.parent())
            .collect()
    }
}

pub(crate) fn format_patch_stats(stats: &crate::patch::PatchStats) -> String {
    let s = if stats.files == 1 { "" } else { "s" };
    format!(
        "{} file{s} +{} -{}",
        stats.files, stats.added, stats.deleted
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carry(parent: &str, arm_index: usize, attempt: u32) -> CarryOver {
        CarryOver {
            parent_id: parent.into(),
            round: 1,
            candidate_id: "c".into(),
            arm_index,
            attempt,
            frozen_src: PathBuf::new(),
            diff_stat: String::new(),
            kind: CarryOverKind::Bench(vec![]),
        }
    }

    #[test]
    fn a_carry_over_is_taken_once_by_the_next_attempt_of_the_same_arm() {
        let mut map = CarryOverMap::default();
        for arm in [0, 1] {
            assert!(map.insert(carry("p", arm, 1)).is_none());
        }
        for (parent, round, candidate, arm, next) in [
            ("q", 1, "c", 0, 2),
            ("p", 2, "c", 0, 2),
            ("p", 1, "d", 0, 2),
            ("p", 1, "c", 2, 2),
            ("p", 1, "c", 0, 1),
            ("p", 1, "c", 0, 3),
        ] {
            let taken = map.take_for_attempt(parent, round, candidate, arm, next);
            assert!(taken.is_none(), "{parent} {round} {candidate} {arm} {next}");
        }
        for arm in [1, 0] {
            let taken = map.take_for_attempt("p", 1, "c", arm, 2).unwrap();
            assert_eq!(taken.arm_index, arm);
            assert!(map.take_for_attempt("p", 1, "c", arm, 2).is_none());
        }
    }

    #[test]
    fn newer_attempts_replace_older_ones_and_clearing_is_per_parent() {
        let mut map = CarryOverMap::default();
        map.insert(carry("p", 0, 1));
        assert_eq!(map.insert(carry("p", 0, 2)).unwrap().attempt, 1);
        assert!(map.take_for_attempt("p", 1, "c", 0, 2).is_none());
        map.insert(carry("q", 0, 1));
        map.clear_for_parent("p");
        assert!(map.take_for_attempt("p", 1, "c", 0, 3).is_none());
        assert!(map.take_for_attempt("q", 1, "c", 0, 2).is_some());
    }

    #[test]
    fn an_error_is_carried_like_a_measurement_unless_it_names_a_holdout() {
        let role = |(n, r): (&str, &str)| (n.to_string(), r.to_string());
        let roles = [("demo", "train"), ("hidden", "holdout")].map(role).into();
        let error = |detail: &str| CarryOverKind::error("build", detail.into(), &roles);
        for leaky in [
            "Build failed (hidden.cc:3: error)",
            "holdout check failed: timeout",
            ledger::HOLDOUT_FAILED,
        ] {
            assert!(error(leaky).is_none(), "{leaky}");
        }
        let kind = error("Build failed (demo.cc:3: error in unhidden)").unwrap();
        let CarryOverKind::Error { stage, detail } = &kind else {
            panic!("{kind:?}");
        };
        assert_eq!(
            (*stage, detail.as_str()),
            ("build", "Build failed (demo.cc:3: error in unhidden)")
        );
        // The same key and life as a carry-over of measurements.
        let mut map = CarryOverMap::default();
        map.insert(CarryOver {
            kind,
            ..carry("p", 0, 1)
        });
        assert!(map.take_for_attempt("p", 1, "c", 0, 3).is_none());
        let taken = map.take_for_attempt("p", 1, "c", 0, 2).unwrap();
        assert!(matches!(taken.kind, CarryOverKind::Error { .. }));
        assert!(map.take_for_attempt("p", 1, "c", 0, 2).is_none());
    }

    #[test]
    fn patch_stats_are_one_short_line() {
        let stats = |files, added, deleted| crate::patch::PatchStats {
            added,
            deleted,
            files,
        };
        assert_eq!(format_patch_stats(&stats(1, 3, 0)), "1 file +3 -0");
        assert_eq!(format_patch_stats(&stats(2, 10, 4)), "2 files +10 -4");
    }
}
