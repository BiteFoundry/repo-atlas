//! The candidate queue: which functions to hand to the agent, in what order.

use crate::{Mode, Queue};
use atlas_engine::{
    Engine, HotspotOptions, HotspotSort, MetricsSidecar, SmellKind, SmellOptions, View,
    compute_static_metrics, hotspots, smells, tests_for,
};
use atlas_model::Atlas;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    /// a smell kind, `hotspot` or `profile`
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub score: f64,
    pub reason: String,
    /// commands that reach the function
    pub commands: usize,
    /// tests that reach the function
    pub tests: usize,
}

fn matches_exclude_prefix(path: &str, prefix: &str) -> bool {
    let prefix = prefix.replace('\\', "/");
    path.replace('\\', "/")
        .strip_prefix(prefix.trim_end_matches('/'))
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
}

pub fn matches_readonly_prefix(path: &str, prefix: &str) -> bool {
    path.replace('\\', "/")
        .starts_with(&prefix.replace('\\', "/"))
}

/// At most `limit` functions, each once. `struct`: god_function, then hub, then duplicate smells, then
/// the top hotspots; functions a command reaches come first, then those a test reaches. `perf`: the
/// sidecar's profiled functions by self time, then nested_loop and loop_hot_op smells; functions a command reaches
/// come first. Within that the engine's order stays.
pub fn candidates(
    atlas: &Atlas,
    queue: &Queue,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    target: Option<&str>,
) -> anyhow::Result<Vec<Candidate>> {
    let engine = Engine::new(atlas)?;
    let view = engine.view(0);
    let excluded = |file: &str| {
        queue
            .exclude_prefix
            .iter()
            .any(|p| matches_exclude_prefix(file, p))
            || readonly.iter().any(|p| matches_readonly_prefix(file, p))
    };
    let mut out = ranked_candidates(atlas, &view, queue, sidecar, excluded);
    if let Some(id) = target {
        out.retain(|c| c.id == id);
        if out.is_empty() {
            let f = view
                .snapshot
                .functions
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("target not found in atlas: {id}"))?;
            anyhow::ensure!(
                !excluded(&f.file),
                "target {id} is in excluded/read-only path {}",
                f.file
            );
            out.push(Candidate {
                id: id.into(),
                file: f.file.clone(),
                line: f.line,
                kind: "target".into(),
                score: 0.0,
                reason: "explicit target".into(),
                commands: view.kinship(id).len(),
                tests: tests_for(atlas, &view, &[id], None).tests.len(),
            });
        }
    }
    Ok(out)
}

fn ranked_candidates(
    atlas: &Atlas,
    view: &View<'_>,
    queue: &Queue,
    sidecar: Option<&MetricsSidecar>,
    excluded: impl Fn(&str) -> bool,
) -> Vec<Candidate> {
    let (mode, limit) = (queue.mode, queue.limit);
    let index = compute_static_metrics(atlas, view);
    let (kinds, sort_by): (&[SmellKind], _) = match mode {
        Mode::Struct => (
            &[SmellKind::GodFunction, SmellKind::Hub, SmellKind::Duplicate],
            HotspotSort::Score,
        ),
        Mode::Perf => (
            &[SmellKind::NestedLoop, SmellKind::LoopHotOp],
            HotspotSort::Profile,
        ),
    };
    // the kinds in the order above (their scores do not compare), each in the engine's order
    let mut smelly = smells(atlas, view, &index, None, &SmellOptions::default()).items;
    smelly.retain(|i| kinds.contains(&i.kind));
    smelly.sort_by_key(|i| kinds.iter().position(|k| *k == i.kind));
    let smelly = smelly.into_iter();
    // a duplicate names its hash: its first function stands for the group
    let smelly = smelly.map(|i| {
        let id = i.metrics["functions"][0]["id"].as_str();
        let id = id.unwrap_or(&i.target).to_string();
        (id, i.kind.as_str().to_string(), i.score, i.reason)
    });
    let smelly = smelly.filter(|(id, ..)| {
        view.snapshot
            .functions
            .get(id.as_str())
            .is_some_and(|f| !excluded(&f.file))
    });
    let options = HotspotOptions {
        sort_by,
        ..HotspotOptions::default()
    };
    let hot = hotspots(atlas, view, &index, sidecar, &options).rows;
    let hot = hot.into_iter().filter(|r| !excluded(&r.file));
    let rows = hot.filter_map(|r| {
        let m = r.metrics;
        match (mode, &r.profile) {
            (Mode::Perf, Some(p)) if p.self_pct > 0.0 => {
                let reason = format!("selfPct={}, loopDepth={}", p.self_pct, m.loop_depth);
                Some((r.id, "profile".to_string(), p.self_pct, reason))
            }
            (Mode::Perf, _) => None,
            (Mode::Struct, _) => {
                let (lines, cyc, fan_in, fan_out) = (m.lines, m.cyclomatic, m.fan_in, m.fan_out);
                let reason =
                    format!("lines={lines}, cyclomatic={cyc}, fanIn={fan_in}, fanOut={fan_out}");
                Some((r.id, "hotspot".to_string(), r.score, reason))
            }
        }
    });
    let rows = rows.take(limit);
    let found: Vec<(String, String, f64, String)> = match mode {
        Mode::Struct => smelly.chain(rows).collect(),
        Mode::Perf => rows.chain(smelly).collect(),
    };

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (id, kind, score, reason) in found {
        let Some(f) = view.snapshot.functions.get(id.as_str()) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        out.push(Candidate {
            commands: view.kinship(&id).len(),
            tests: tests_for(atlas, view, &[id.as_str()], None).tests.len(),
            file: f.file.clone(),
            line: f.line,
            id,
            kind,
            score,
            reason,
        });
    }
    out.sort_by_key(|c| (c.commands == 0, mode == Mode::Struct && c.tests == 0));
    out.truncate(limit);
    out
}

#[cfg(test)]
pub fn triage(
    atlas: &Atlas,
    mode: Mode,
    sidecar: Option<&MetricsSidecar>,
    limit: usize,
) -> anyhow::Result<Vec<Candidate>> {
    let mut queue = crate::fixture::run_args(&[]).queue;
    queue.mode = mode;
    queue.limit = limit;
    candidates(atlas, &queue, sidecar, &[], None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::atlas;

    fn ids(found: &[Candidate]) -> Vec<(&str, &str)> {
        (found.iter().map(|c| (c.id.as_str(), c.kind.as_str()))).collect()
    }

    #[test]
    fn struct_puts_reached_and_tested_functions_first_and_god_functions_before_hubs() {
        let god = format!("fn f() {{\n{}}}", "    a();\n".repeat(130));
        let bigger = format!("fn f() {{\n{}}}", "    a();\n".repeat(200));
        let hub = format!("fn hub() {{\n{}}}", "    a();\n".repeat(6));
        let callers: Vec<String> = (0..15).map(|i| format!("caller{i}")).collect();
        let mut functions = vec![
            ("lonely_god", 1, bigger.as_str()),
            ("tested_god", 300, &god),
            (
                "main",
                500,
                "fn main() {\n    reached_god();\n    caller0()\n}",
            ),
            ("reached_god", 600, &god),
            ("hub", 800, &hub),
        ];
        let mut edges = vec![("main", "reached_god", 0), ("main", "caller0", 0)];
        for c in &callers {
            functions.push((c, 900, "fn caller() {\n    hub()\n}"));
            edges.push((c, "hub", 0));
        }
        let a = atlas(
            &functions,
            &edges,
            &["tested_god", "reached_god", "hub"],
            &["main"],
        );
        let found = triage(&a, Mode::Struct, None, 30).unwrap();
        let smelly: Vec<_> = ids(&found)
            .into_iter()
            .filter(|c| c.1 != "hotspot")
            .collect();
        // the hub's score is the larger one, and the god function still comes first
        assert_eq!(
            smelly,
            [
                ("reached_god", "god_function"),
                ("hub", "hub"),
                ("tested_god", "god_function"),
                ("lonely_god", "god_function"),
            ]
        );
        assert!(found[1].score > found[0].score);
        assert_eq!(
            (found[0].id.as_str(), found[0].commands, found[0].tests),
            ("reached_god", 1, 1)
        );
        let lonely = found.iter().find(|c| c.id == "lonely_god").unwrap();
        assert_eq!((lonely.commands, lonely.tests), (0, 0));
        assert!(ids(&found).contains(&("main", "hotspot")));
        // each function once, and no more than asked for
        assert_eq!(found.len(), functions.len());
        assert_eq!(
            ids(&triage(&a, Mode::Struct, None, 2).unwrap()),
            smelly[..2]
        );
    }

    #[test]
    fn excluded_smells_and_hotspots_leave_room_for_product_code() {
        let god = format!("fn big() {{\n{}}}", "    work();\n".repeat(150));
        let mut a = atlas(
            &[
                ("vendor", 1, &god),
                ("locked", 1, &god),
                ("product", 1, "fn f() {}"),
            ],
            &[],
            &[],
            &[],
        );
        for (f, file) in a.base.functions.iter_mut().zip([
            r"third_party\big.rs",
            "src/locked_gen.rs",
            "third_party2/f.rs",
        ]) {
            f.file = file.into();
        }
        for directory in ["third_party", "third_party/", r"third_party\"] {
            let args = crate::fixture::run_args(&[
                "--limit",
                "1",
                "--exclude-prefix",
                directory,
                "--readonly-prefix",
                r"src\lock",
            ]);
            let found = candidates(&a, &args.queue, None, &args.readonly_prefix, None).unwrap();
            assert_eq!(ids(&found), [("product", "hotspot")]);
        }
    }

    #[test]
    fn perf_takes_the_profile_and_nested_loops_reached_ones_first() {
        let looping = "fn f() {\n    for x in xs {\n        g(x)\n    }\n}";
        let a = atlas(
            &[
                ("hot_but_unreached", 1, "fn f() {}"),
                ("main", 10, "fn main() {\n    warm();\n    outer()\n}"),
                ("warm", 20, "fn warm() {}"),
                ("outer", 30, looping),
                ("inner", 40, looping),
            ],
            &[
                ("main", "warm", 0),
                ("main", "outer", 0),
                ("outer", "inner", 1),
            ],
            &[],
            &["main"],
        );
        let sidecar = MetricsSidecar::from_json(
            r#"{"schema": "repo-atlas-metrics/1", "profile": {
                "hot_but_unreached": {"selfPct": 60.0}, "main": {"selfPct": 0.0, "totalPct": 100.0}, "warm": {"selfPct": 10.0}}}"#,
        )
        .unwrap();
        let found = triage(&a, Mode::Perf, Some(&sidecar), 10).unwrap();
        assert_eq!(
            ids(&found),
            [
                ("warm", "profile"),
                ("outer", "nested_loop"),
                ("hot_but_unreached", "profile")
            ]
        );
        assert_eq!(found[0].score, 10.0);
        // without a profile only the smell is left
        assert_eq!(
            ids(&triage(&a, Mode::Perf, None, 10).unwrap()),
            [("outer", "nested_loop")]
        );
    }

    #[test]
    fn perf_takes_allocations_locks_and_io_in_a_loop_after_nested_loops() {
        let looping = "fn f() {\n    for x in xs {\n        g(x)\n    }\n}";
        let cloning =
            "fn f(v: &[String]) {\n    for x in v {\n        let a = x.clone();\n    }\n}";
        let a = atlas(
            &[
                ("cloning", 1, cloning),
                ("outer", 30, looping),
                ("inner", 40, looping),
            ],
            &[("outer", "inner", 1)],
            &[],
            &[],
        );
        let found = triage(&a, Mode::Perf, None, 10).unwrap();
        assert_eq!(
            ids(&found),
            [("outer", "nested_loop"), ("cloning", "loop_hot_op")]
        );
        assert!(found[1].reason.contains(".clone"), "{}", found[1].reason);
        assert!(
            triage(&a, Mode::Struct, None, 10)
                .unwrap()
                .iter()
                .all(|c| c.kind == "hotspot")
        );
    }
}
