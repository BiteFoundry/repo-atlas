//! Upper bounds on what a run costs, for `plan`.
#![allow(dead_code)] // Wave 2 calls these from the plan command.
use crate::config::ConfigV2;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, fs, path::Path, process::Command};

/// What the caller looked up before the estimate.
#[derive(Debug, Default)]
pub(crate) struct CostInputs {
    /// From `baseline::snapshot_with_bytes`.
    pub workspace_bytes: Option<u64>,
    /// From `available_bytes` of the state root.
    pub available_bytes: Option<u64>,
    pub atlas: Option<AtlasSummary>,
    pub index: Option<IndexCost>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AtlasSummary {
    pub file_bytes: u64,
    pub functions: Option<usize>,
}

/// The parse times in a `repo-atlas build --cost-profile` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IndexCost {
    pub units: usize,
    pub measured_units: usize,
    /// The sum over the measured units.
    pub measured_parse_ms: u64,
    /// Every unit, one after another and none from the cache. None without a measured time.
    pub estimated_total_index_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateCost {
    pub max_rounds: u64,
    pub max_arms_per_round: u64,
    pub max_attempts: u64,
    pub max_agent_calls: u64,
    /// Passes applied again on top of a group's winner. They call no agent.
    pub max_reapply: u64,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MeasureCost {
    pub train_workloads: u64,
    pub holdout_workloads: u64,
    pub ab_pairs: u64,
    pub trials_per_ab: u64,
    pub oracle_runs_per_ab: u64,
    /// One for each candidate and each reapplied pass.
    pub max_ab_runs: u64,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FinalVerifyCost {
    pub builds: u64,
    pub trials: u64,
    pub oracle_runs: u64,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiskCost {
    pub workspace_bytes: Option<u64>,
    /// The copies of the source that a run keeps. Build outputs and caches come on top.
    pub source_copies: u64,
    pub includes_build_outputs: bool,
    pub estimated_peak_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<DiskWarning>,
}
/// Apart from the baseline's `warnings`, which are about unopened changes. `plan --redact` keeps
/// both fields as they are.
#[derive(Debug, Serialize)]
pub(crate) struct DiskWarning {
    pub code: &'static str,
    pub reason: String,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CostEstimate {
    pub candidates: CandidateCost,
    pub measure: MeasureCost,
    pub final_verify: Option<FinalVerifyCost>,
    pub max_wall_seconds: u64,
    pub disk: DiskCost,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atlas: Option<AtlasSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<IndexCost>,
}

/// The most slots a round fills for one attempt. A group of one candidate fills the whole beam.
fn max_arms_per_round(candidates_per_round: usize, beam_width: usize) -> usize {
    (0..=candidates_per_round)
        .map(|n| {
            n + if beam_width > 1 && n % beam_width == 1 {
                beam_width - 1
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0)
}

pub(crate) fn estimate(cfg: &ConfigV2, inputs: CostInputs) -> CostEstimate {
    let (r, beam) = (&cfg.rsi, cfg.rsi.beam_width.max(1));
    let arms = max_arms_per_round(r.candidates_per_round, beam) as u64;
    let (rounds, attempts) = (u64::from(r.max_rounds), u64::from(r.max_attempts));
    let agent_calls = rounds.saturating_mul(arms).saturating_mul(attempts);
    // Each group has one winner. The others that passed run again on top of it.
    let groups = r.candidates_per_round.div_ceil(beam);
    let reapply = rounds.saturating_mul((r.candidates_per_round - groups) as u64);
    let slots = agent_calls.saturating_add(reapply);

    let holdout = cfg.workloads.iter().filter(|w| w.holdout).count() as u64;
    let train = cfg.workloads.len() as u64 - holdout;
    let ab_pairs = cfg.gate.ab_pairs as u64;
    let oracle_runs = train + holdout;
    let trials_per_ab = oracle_runs.saturating_mul(ab_pairs.saturating_mul(2).saturating_add(2));
    let final_verify = cfg.gate.final_verify.then_some(FinalVerifyCost {
        builds: 2,
        trials: trials_per_ab,
        oracle_runs,
    });

    // S0, the edited and the frozen source of every slot, and what the final check builds.
    let source_copies =
        (slots.saturating_mul(2)).saturating_add(1 + final_verify.as_ref().map_or(0, |f| f.builds));
    let peak = (inputs.workspace_bytes).map(|b| b.saturating_mul(source_copies));
    let warning = match (peak, inputs.available_bytes) {
        (Some(peak), Some(free)) if free < peak => Some(DiskWarning {
            code: "low_disk_space",
            reason: format!(
                "the state root has {} free, the source copies alone may take {}",
                size(free),
                size(peak)
            ),
        }),
        _ => None,
    };
    CostEstimate {
        candidates: CandidateCost {
            max_rounds: rounds,
            max_arms_per_round: arms,
            max_attempts: attempts,
            max_agent_calls: agent_calls,
            max_reapply: reapply,
        },
        measure: MeasureCost {
            train_workloads: train,
            holdout_workloads: holdout,
            ab_pairs,
            trials_per_ab,
            oracle_runs_per_ab: oracle_runs,
            max_ab_runs: slots,
        },
        final_verify,
        max_wall_seconds: r.max_wall_seconds,
        disk: DiskCost {
            workspace_bytes: inputs.workspace_bytes,
            source_copies,
            includes_build_outputs: false,
            estimated_peak_bytes: peak,
            available_bytes: inputs.available_bytes,
            warning,
        },
        atlas: inputs.atlas,
        index: inputs.index,
    }
}

fn size(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

impl fmt::Display for CostEstimate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (c, m, d) = (&self.candidates, &self.measure, &self.disk);
        let bytes = |b: Option<u64>| b.map_or_else(|| "unknown".into(), size);
        writeln!(
            f,
            "agent calls: at most {} ({} rounds x {} arms x {} attempts), reapplied passes: at most {}",
            c.max_agent_calls, c.max_rounds, c.max_arms_per_round, c.max_attempts, c.max_reapply
        )?;
        writeln!(
            f,
            "each A/B: {} trials and {} oracle runs ({} train, {} holdout workloads, {} pairs), at most {} A/Bs",
            m.trials_per_ab,
            m.oracle_runs_per_ab,
            m.train_workloads,
            m.holdout_workloads,
            m.ab_pairs,
            m.max_ab_runs
        )?;
        if let Some(v) = &self.final_verify {
            writeln!(
                f,
                "final verify: {} builds, {} trials, {} oracle runs",
                v.builds, v.trials, v.oracle_runs
            )?;
        }
        writeln!(f, "wall time limit: {} s", self.max_wall_seconds)?;
        writeln!(
            f,
            "disk: workspace {}, peak {} for {} source copies without build outputs, free {}",
            bytes(d.workspace_bytes),
            bytes(d.estimated_peak_bytes),
            d.source_copies,
            bytes(d.available_bytes)
        )?;
        if let Some(w) = &d.warning {
            writeln!(f, "disk warning: {}", w.reason)?;
        }
        if let Some(a) = &self.atlas {
            write!(f, "atlas: {}", size(a.file_bytes))?;
            if let Some(n) = a.functions {
                write!(f, ", {n} functions")?;
            }
            writeln!(f)?;
        }
        if let Some(i) = &self.index {
            write!(
                f,
                "index: {} ms measured in {}/{} units",
                i.measured_parse_ms, i.measured_units, i.units
            )?;
            if let Some(ms) = i.estimated_total_index_ms {
                write!(f, ", about {ms} ms for all of them uncached and in turn")?;
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

/// Reads a `repo-atlas-cost/1` profile. The estimate is `EstimateReport::new` of atlas-cpp: the units
/// without a time cost their heuristic weight at the rate of the measured ones.
pub(crate) fn read_cost_profile(path: &Path) -> Result<IndexCost> {
    #[derive(Deserialize)]
    struct Profile {
        schema: String,
        units: BTreeMap<String, Unit>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Unit {
        parse_ms: Option<u64>,
        heuristic_cost: u64,
    }
    let shown = || format!("cost profile {}", path.display());
    let p: Profile =
        serde_json::from_slice(&fs::read(path).with_context(shown)?).with_context(shown)?;
    ensure!(
        p.schema == "repo-atlas-cost/1",
        "{}: unknown schema {}",
        shown(),
        p.schema
    );
    let units = || p.units.values();
    let measured = || units().filter_map(|u| Some((u.parse_ms?, u.heuristic_cost)));
    let total: u64 = units().map(|u| u.heuristic_cost).sum();
    let (ms, weight) = measured().fold((0, 0), |(ms, w), (m, h)| (ms + m, w + h));
    let scaled = u128::from(ms) * u128::from(total) / u128::from(weight.max(1));
    Ok(IndexCost {
        units: p.units.len(),
        measured_units: measured().count(),
        measured_parse_ms: ms,
        estimated_total_index_ms: (weight > 0).then(|| u64::try_from(scaled).unwrap_or(u64::MAX)),
    })
}

/// The free bytes where `path` is or will be. None when the system does not say.
pub(crate) fn available_bytes(path: &Path) -> Option<u64> {
    let path = std::path::absolute(path).ok()?;
    let dir = path.ancestors().find(|p| p.is_dir())?;
    let mut c;
    if cfg!(windows) {
        c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg("[IO.DriveInfo]::new([IO.Path]::GetPathRoot($env:ATLAS_DISK_PATH)).AvailableFreeSpace")
            .env("ATLAS_DISK_PATH", dir);
    } else {
        c = Command::new("df");
        c.arg("-Pk").arg(dir);
    }
    let out = c.output().ok().filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    if cfg!(windows) {
        text.trim().parse().ok()
    } else {
        parse_df(&text)
    }
}

/// The Available column of `df -Pk`, the one before Capacity. A device name can have spaces.
fn parse_df(text: &str) -> Option<u64> {
    let row: Vec<_> = text.lines().nth(1)?.split_whitespace().collect();
    let capacity = row.iter().position(|s| {
        s.strip_suffix('%')
            .is_some_and(|n| n.parse::<u64>().is_ok())
    })?;
    let kib: u64 = row.get(capacity.checked_sub(1)?)?.parse().ok()?;
    kib.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{OracleV2, WorkloadV2},
        fixture::temp,
    };
    use serde_json::json;

    fn config() -> ConfigV2 {
        let mut cfg = ConfigV2::default();
        cfg.rsi.max_rounds = 3;
        cfg.rsi.candidates_per_round = 5;
        cfg.rsi.beam_width = 4;
        cfg.rsi.max_attempts = 2;
        cfg.gate.ab_pairs = 8;
        cfg.workloads = [false, false, true]
            .into_iter()
            .enumerate()
            .map(|(i, holdout)| WorkloadV2 {
                name: format!("w{i}"),
                cmd: "{bin}".into(),
                cwd: None,
                oracle: OracleV2::StdoutEqual,
                comparator: None,
                comparator_version: None,
                comparator_version_cmd: None,
                holdout,
                weight: 1.0,
                objective: None,
            })
            .collect();
        cfg
    }

    #[test]
    fn a_group_of_one_fills_the_beam() {
        for (limit, beam, arms) in [
            (0, 4, 0),
            (1, 1, 1),
            (5, 1, 5),
            (1, 4, 4),
            (4, 4, 4),
            (5, 4, 8),
            (6, 4, 8),
            (7, 4, 8),
            (3, 2, 4),
        ] {
            assert_eq!(max_arms_per_round(limit, beam), arms, "{limit} {beam}");
        }
    }

    #[test]
    fn counts_agents_trials_and_the_final_check() {
        let mut cfg = config();
        let e = estimate(&cfg, CostInputs::default());
        assert_eq!(e.candidates.max_agent_calls, 3 * 8 * 2);
        // Groups of 4 and 1: three passes of the first run again.
        assert_eq!(e.candidates.max_reapply, 3 * 3);
        assert_eq!(e.measure.trials_per_ab, 3 * (2 + 2 * 8));
        assert_eq!(e.measure.oracle_runs_per_ab, 3);
        assert_eq!(e.measure.max_ab_runs, 48 + 9);
        assert!(e.final_verify.is_none());
        let v = json!(e);
        assert!(v["finalVerify"].is_null() && v["disk"]["estimatedPeakBytes"].is_null());
        cfg.gate.final_verify = true;
        let v = json!(estimate(&cfg, CostInputs::default()));
        assert_eq!(
            v["finalVerify"],
            json!({"builds": 2, "trials": 54, "oracleRuns": 3})
        );
        assert_eq!(v["disk"]["sourceCopies"], 1 + 2 * 57 + 2);
    }

    #[test]
    fn warns_only_when_the_disk_is_known_to_be_too_small() {
        let run = |workspace_bytes, available_bytes| {
            let inputs = CostInputs {
                workspace_bytes,
                available_bytes,
                ..Default::default()
            };
            estimate(&config(), inputs)
        };
        let copies = 1 + 2 * 57;
        let low = run(Some(1000), Some(1000 * copies - 1));
        assert_eq!(low.disk.estimated_peak_bytes, Some(1000 * copies));
        assert!(low.to_string().contains("disk warning: the state root has"));
        let v = json!(low);
        assert_eq!(v["disk"]["warning"]["code"], "low_disk_space");
        assert!(v.get("warnings").is_none());
        for (bytes, free) in [
            (Some(1000), Some(1000 * copies)),
            (Some(1000), None),
            (None, Some(0)),
        ] {
            let e = run(bytes, free);
            assert!(e.disk.warning.is_none());
            assert!(!e.to_string().contains("disk warning"));
        }
    }

    #[test]
    fn scales_measured_parse_times_to_every_unit() -> Result<()> {
        let dir = temp("cost-profile");
        let path = dir.join("cost.json");
        let unit = |ms: Option<u64>, cost: u64| {
            json!({"rel": "a.cc", "dir": "", "argsHash": "", "parseMs": ms, "cacheHit": false,
                "defCount": null, "heuristicCost": cost})
        };
        let mut v = json!({"schema": "repo-atlas-cost/1",
            "units": {"a": unit(Some(100), 10), "b": unit(Some(50), 5), "c": unit(None, 7)}});
        fs::write(&path, v.to_string())?;
        let index = read_cost_profile(&path)?;
        assert_eq!((index.units, index.measured_units), (3, 2));
        assert_eq!(index.measured_parse_ms, 150);
        assert_eq!(index.estimated_total_index_ms, Some(150 * 22 / 15));
        let inputs = CostInputs {
            index: Some(index),
            atlas: Some(AtlasSummary {
                file_bytes: 1 << 20,
                functions: Some(9),
            }),
            ..Default::default()
        };
        let e = estimate(&config(), inputs);
        assert_eq!(json!(e)["index"]["estimatedTotalIndexMs"], 220);
        let text = e.to_string();
        assert!(text.contains("150 ms measured in 2/3 units, about 220 ms"));
        assert!(text.contains("atlas: 1.0 MiB, 9 functions"));

        v["units"] = json!({"c": unit(None, 7)});
        fs::write(&path, v.to_string())?;
        let index = read_cost_profile(&path)?;
        assert_eq!(index.measured_parse_ms, 0);
        assert_eq!(index.estimated_total_index_ms, None);
        v["schema"] = json!("repo-atlas-cost/2");
        fs::write(&path, v.to_string())?;
        assert!(read_cost_profile(&path).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn reads_free_space() {
        let head = "Filesystem 1024-blocks Used Available Capacity Mounted on\n";
        for (row, bytes) in [
            ("/dev/sda1 100 40 60 40% /", Some(60 * 1024)),
            ("map auto home 0 0 0 100% /System/a 5% b", Some(0)),
            ("tmpfs - - - - /x", None),
            ("", None),
        ] {
            assert_eq!(parse_df(&format!("{head}{row}\n")), bytes, "{row}");
        }
        // A state root that does not exist yet.
        let free = available_bytes(&std::env::temp_dir().join("no/such/state"));
        #[cfg(target_os = "linux")]
        assert!(free.is_some());
        let _ = free;
    }
}
