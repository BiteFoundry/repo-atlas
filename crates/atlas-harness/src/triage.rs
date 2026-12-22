//! The candidate queue: which functions to hand to the agent, in what order.

use crate::{
    Mode, Queue,
    config::{Objective, Scope},
    macro_plan,
};
use atlas_engine::{
    Engine, HotspotOptions, HotspotSort, MetricsSidecar, Reached, SmellKind, SmellOptions, View,
    compute_static_metrics, hotspots, smells, tests_for,
};
use atlas_model::{Atlas, schema::Function};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    /// a smell kind, `hotspot`, `profile`, `memory`, `target` or a macro pattern
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub score: f64,
    pub reason: String,
    /// commands that reach the function
    pub commands: usize,
    /// tests that reach the function
    pub tests: usize,
    /// Empty for a function. The first cluster member is the primary function.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    /// Recovered from the current workspace on resume.
    #[serde(skip)]
    pub type_def: Option<(String, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCandidate {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub fn_hash: String,
    pub members: Vec<String>,
    pub member_files: Vec<String>,
    pub type_def: Option<(String, u32)>,
}

pub fn resolve_candidate(atlas: &Atlas, cand: &Candidate) -> Option<ResolvedCandidate> {
    let micro = cand.members.is_empty();
    let members = if micro {
        std::slice::from_ref(&cand.id)
    } else {
        &cand.members
    };
    let mut functions = members
        .iter()
        .map(|id| atlas.base.functions.iter().find(|f| f.id == *id))
        .collect::<Option<Vec<_>>>()?;
    let primary = functions[0];
    let type_def = if micro { None } else { cand.type_def.clone() };
    let mut member_files = Vec::new();
    for f in &functions {
        if !member_files.contains(&f.file) {
            member_files.push(f.file.clone());
        }
    }
    let fn_hash = if micro {
        primary.hash.clone()
    } else {
        functions.sort_by_key(|f| &f.id);
        let payload: String = functions
            .iter()
            .map(|f| format!("{}\0{}\n", f.id, f.hash))
            .collect();
        atlas_model::hash::file_hash(payload.as_bytes())[..16].to_owned()
    };
    Some(ResolvedCandidate {
        id: cand.id.clone(),
        kind: cand.kind.clone(),
        file: type_def.as_ref().map_or(&primary.file, |d| &d.0).clone(),
        fn_hash,
        members: members.to_vec(),
        member_files,
        type_def,
    })
}

pub fn resolve_macro_type_def(atlas: &Atlas, root: &Path, cand_id: &str) -> Option<(String, u32)> {
    let key = cand_id.strip_prefix("macro:type:")?;
    if let Some(refs) = &atlas.refs {
        let sym = refs.symbols.iter().find(|s| s.symbol == key)?;
        return Some((sym.file.clone(), sym.line));
    }
    let (file, name) = key.rsplit_once("::")?;
    macro_plan::rust_definitions(atlas, root)
        .remove(name)
        .filter(|d| d.0 == file)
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

fn excluded(file: &str, queue: &Queue, readonly: &[String]) -> bool {
    queue
        .exclude_prefix
        .iter()
        .any(|p| matches_exclude_prefix(file, p))
        || readonly.iter().any(|p| matches_readonly_prefix(file, p))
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
    let excluded = |file: &str| excluded(file, queue, readonly);
    let out = ranked_candidates(atlas, &view, queue, sidecar, excluded);
    select_target(atlas, &view, out, excluded, target)
}

fn select_target(
    atlas: &Atlas,
    view: &View<'_>,
    mut out: Vec<Candidate>,
    excluded: impl Fn(&str) -> bool,
    target: Option<&str>,
) -> anyhow::Result<Vec<Candidate>> {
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
            out.push(candidate(
                atlas,
                view,
                f,
                "target".into(),
                0.0,
                "explicit target".into(),
            ));
        }
    }
    Ok(out)
}

pub(super) fn metric<'a, T>(map: &'a BTreeMap<String, T>, f: &Function) -> Option<&'a T> {
    map.get(&f.id).or_else(|| map.get(f.symbol.as_deref()?))
}

/// Unexplained inclusive share hints at external or unmapped calls for ranking.
/// Overlapping callee costs and incomplete edges prevent a mathematical lower bound.
pub(crate) fn unattributed_cpu_pct(view: &View<'_>, sidecar: &MetricsSidecar, f: &Function) -> f64 {
    if sidecar.profile_source.as_deref() == Some("dhat") {
        return 0.0;
    }
    let Some(p) = metric(&sidecar.profile, f) else {
        return 0.0;
    };
    let Some(total) = p.total_pct else { return 0.0 };
    let mut seen = HashSet::from([f.id.as_str()]);
    let callee_sum: f64 = view
        .snapshot
        .edges
        .get(f.id.as_str())
        .into_iter()
        .flatten()
        .filter(|e| {
            e.kind == atlas_model::schema::EdgeKind::Call
                && e.conf.is_none()
                && seen.insert(e.to.as_str())
        })
        .filter_map(|e| view.snapshot.functions.get(e.to.as_str()))
        .filter_map(|g| metric(&sidecar.profile, g))
        .map(|c| c.total_pct.unwrap_or(c.self_pct))
        .sum();
    (total - p.self_pct - callee_sum).max(0.0)
}

#[allow(clippy::too_many_arguments)]
pub fn rsi_candidates(
    atlas: &Atlas,
    queue: &Queue,
    objective: Objective,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    exhausted: &HashSet<(String, String)>,
    skip_ids: &HashSet<String>,
    target: Option<&str>,
) -> anyhow::Result<Vec<Candidate>> {
    rsi_candidates_with_scope(
        atlas,
        queue,
        objective,
        sidecar,
        readonly,
        exhausted,
        skip_ids,
        target,
        Scope::Micro,
        Path::new("."),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn rsi_candidates_with_scope(
    atlas: &Atlas,
    queue: &Queue,
    objective: Objective,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    exhausted: &HashSet<(String, String)>,
    skip_ids: &HashSet<String>,
    target: Option<&str>,
    scope: Scope,
    root: &Path,
) -> anyhow::Result<Vec<Candidate>> {
    let engine = Engine::new(atlas)?;
    let view = engine.view(0);
    let excluded = |file: &str| excluded(file, queue, readonly);
    let eligible = |f: &Function| {
        !excluded(&f.file)
            && (target == Some(&f.id)
                || (!skip_ids.contains(&f.id)
                    && !exhausted.contains(&(f.id.clone(), f.hash.clone()))))
    };
    let index = compute_static_metrics(atlas, &view);
    let mut loops = smells(atlas, &view, &index, None, &SmellOptions::default()).items;
    let mut macros = Vec::new();
    if target.is_none() && (scope == Scope::Macro || scope == Scope::Hybrid) {
        if let Some(s) = sidecar {
            macros = macro_plan::discover(atlas, &view, root, s, objective, &loops, excluded);
            macros.retain(|c| {
                resolve_candidate(atlas, c).is_some_and(|r| {
                    !exhausted.contains(&(r.id, r.fn_hash)) && !skip_ids.contains(&c.id)
                })
            });
            macros = macro_plan::select(atlas, &view, macros, queue.limit);
        }
        if scope == Scope::Macro {
            return Ok(macros);
        }
    }
    loops.retain(|i| matches!(i.kind, SmellKind::NestedLoop | SmellKind::LoopHotOp));
    loops.sort_by_key(|i| i.kind);

    let rank = |memory: bool| {
        let mut rows = Vec::new();
        let mut unattributed_rows = Vec::new();
        if let Some(s) = sidecar {
            for &f in view.snapshot.functions.values() {
                let id = f.id.as_str();
                if memory {
                    let Some(m) = metric(&s.memory, f) else {
                        continue;
                    };
                    let peak = m
                        .peak_live_pct
                        .map_or(String::new(), |p| format!("peakLivePct={p}, "));
                    let mut reason = format!(
                        "{peak}allocPct={}, allocBytes={}",
                        m.alloc_pct, m.alloc_bytes
                    );
                    if let Some(b) = m.blocks.filter(|&b| b > 0) {
                        reason.push_str(&format!(", blocks={b}, avgBytes={}", m.alloc_bytes / b));
                    }
                    if let Some(t) = m.total_alloc_pct.filter(|&t| t > m.alloc_pct + 1.0) {
                        reason.push_str(&format!(", totalAllocPct={t:.1}"));
                    }
                    let score = m.peak_live_pct.unwrap_or(m.alloc_pct);
                    rows.push((f, "memory", score, m.alloc_pct, reason));
                } else if s.profile_source.as_deref() != Some("dhat")
                    && let Some(p) = metric(&s.profile, f)
                {
                    let unattr = unattributed_cpu_pct(&view, s, f);
                    if p.self_pct <= 0.0 && unattr <= 0.0 {
                        continue;
                    }
                    let depth = index.by_id[id].loop_depth;
                    let mut reason = format!("selfPct={}, loopDepth={depth}", p.self_pct);
                    if unattr >= 1.0
                        && let Some(total) = p.total_pct
                    {
                        reason.push_str(&format!(
                            ", totalPct={total:.1}, unattributedPct={unattr:.1}"
                        ));
                    }
                    if p.self_pct > 0.0 {
                        rows.push((f, "profile", p.self_pct, unattr, reason));
                    } else {
                        unattributed_rows.push((f, "profile", unattr, 0.0, reason));
                    }
                }
            }
        }
        let mut smell_rows = Vec::new();
        for i in &loops {
            if !memory || i.kind == SmellKind::LoopHotOp {
                let f = view.snapshot.functions[i.target.as_str()];
                smell_rows.push((f, i.kind.as_str(), i.score, 0.0, i.reason.clone()));
            }
        }
        for group in [&mut rows, &mut unattributed_rows] {
            group.sort_by(|a, b| {
                b.2.total_cmp(&a.2)
                    .then_with(|| b.3.total_cmp(&a.3))
                    .then_with(|| a.0.id.cmp(&b.0.id))
            });
        }
        for group in [&mut rows, &mut unattributed_rows, &mut smell_rows] {
            group.retain(|(f, ..)| eligible(f));
            // Rank by cached reach before computing kinship and test paths for the selected IDs.
            group.sort_by_key(|(f, ..)| view.reached(&f.id) != Some(Reached::Command));
        }
        rows.extend(unattributed_rows);
        (rows.into_iter(), smell_rows.into_iter())
    };
    let mut tiers = match objective {
        Objective::Runtime => {
            let (prof, smells) = rank(false);
            vec![vec![prof], vec![smells]]
        }
        Objective::Memory => {
            let (prof, smells) = rank(true);
            vec![vec![prof], vec![smells]]
        }
        Objective::Pareto => {
            let (cpu_prof, cpu_smells) = rank(false);
            let (mem_prof, mem_smells) = rank(true);
            vec![vec![cpu_prof, mem_prof], vec![cpu_smells, mem_smells]]
        }
    };
    let mut seen = HashSet::new();
    let micro = std::iter::from_fn(|| {
        for lists in &mut tiers {
            if let Some(next) = lists
                .iter_mut()
                .find_map(|list| list.find(|(f, ..)| seen.insert(f.id.as_str())))
            {
                lists.rotate_left(1);
                return Some(next);
            }
        }
        None
    })
    .take(queue.limit)
    .map(|(f, kind, score, _, reason)| candidate(atlas, &view, f, kind.into(), score, reason));
    if macros.is_empty() {
        return select_target(atlas, &view, micro.collect(), excluded, target);
    }
    let mut micro = micro;
    let mut macros = macros.into_iter();
    let mut micro_turn = true;
    let mut seen = HashSet::new();
    Ok(std::iter::from_fn(|| {
        let mut unique = |c: &Candidate| seen.insert(c.id.clone());
        let next = if micro_turn {
            micro.find(&mut unique).or_else(|| macros.find(unique))
        } else {
            macros.find(&mut unique).or_else(|| micro.find(unique))
        };
        micro_turn = !micro_turn;
        next
    })
    .take(queue.limit)
    .collect())
}

fn candidate(
    atlas: &Atlas,
    view: &View<'_>,
    f: &Function,
    kind: String,
    score: f64,
    reason: String,
) -> Candidate {
    let id = f.id.as_str();
    Candidate {
        commands: view.kinship(id).len(),
        tests: tests_for(atlas, view, &[id], None).tests.len(),
        file: f.file.clone(),
        line: f.line,
        id: id.into(),
        kind,
        score,
        reason,
        members: Vec::new(),
        type_def: None,
    }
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
        if let Some(f) = view.snapshot.functions.get(id.as_str())
            && seen.insert(id)
        {
            out.push(candidate(atlas, view, f, kind, score, reason));
        }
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

    fn paired() -> (Atlas, MetricsSidecar) {
        let a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
            ],
            &[("a", "b", 0), ("c", "d", 0)],
            &["b"],
            &["a", "c"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":8},"b":{"selfPct":7},"c":{"selfPct":3},"d":{"selfPct":2}}}"#,
        )
        .unwrap();
        (a, s)
    }

    #[test]
    fn resolution_preserves_micro_json_and_hashes_sorted_members_only() {
        let (mut a, s) = paired();
        let mut c = ranked(&a, &s, Objective::Runtime, 1).remove(0);
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"id":"a","kind":"profile","file":"src/lib.rs","line":1,"score":8.0,"reason":"selfPct=8, loopDepth=0","commands":1,"tests":0}"#
        );
        let single = resolve_candidate(&a, &c).unwrap();
        assert_eq!(
            serde_json::from_value::<Candidate>(serde_json::json!(c)).unwrap(),
            c
        );
        assert_eq!(single.fn_hash, "a");
        assert_eq!(single.members, ["a"]);
        assert_eq!(single.member_files, ["src/lib.rs"]);
        c.id = "macro:chain:a".into();
        c.members = vec!["a".into(), "b".into(), "c".into()];
        a.base.functions[2].file = "c.rs".into();
        let r = resolve_candidate(&a, &c).unwrap();
        assert_eq!(r.file, "src/lib.rs");
        assert_eq!(
            r.fn_hash,
            &atlas_model::hash::file_hash(b"a\0a\nb\0b\nc\0c\n")[..16]
        );
        assert_eq!(r.member_files, ["src/lib.rs", "c.rs"]);
        c.members.reverse();
        c.type_def = Some(("types.rs".into(), 22));
        let restored: Candidate = serde_json::from_value(serde_json::json!(c)).unwrap();
        assert_eq!(restored.members, c.members);
        assert_eq!(restored.type_def, None);
        let other = resolve_candidate(&a, &c).unwrap();
        assert_eq!(other.fn_hash, r.fn_hash);
        assert_eq!(other.file, "types.rs");
        a.base.functions[1].hash = "changed".into();
        assert_ne!(resolve_candidate(&a, &c).unwrap().fn_hash, r.fn_hash);
        a.base.functions.remove(1);
        assert!(resolve_candidate(&a, &c).is_none());
    }

    #[test]
    fn exhausted_and_skipped_anchors_do_not_suppress_overlapping_clusters_at_limit_one() {
        let (a, s) = paired();
        let q = crate::fixture::run_args(&["--limit", "1"]).queue;
        let pick = |exhausted: &HashSet<_>, skip: &HashSet<_>| {
            rsi_candidates_with_scope(
                &a,
                &q,
                Objective::Runtime,
                Some(&s),
                &[],
                exhausted,
                skip,
                None,
                Scope::Macro,
                Path::new("."),
            )
            .unwrap()
            .remove(0)
        };
        let winner = pick(&HashSet::new(), &HashSet::new());
        assert_eq!(winner.id, "macro:chain:a");
        let r = resolve_candidate(&a, &winner).unwrap();
        let exhausted = HashSet::from([(r.id.clone(), r.fn_hash)]);
        assert_eq!(pick(&exhausted, &HashSet::new()).id, "macro:chain:b");
        assert_eq!(
            pick(&HashSet::new(), &HashSet::from([r.id])).id,
            "macro:chain:b"
        );
        assert_eq!(
            pick(&exhausted, &HashSet::from(["macro:chain:b".into()])).id,
            "macro:chain:c"
        );
    }

    #[test]
    fn hybrid_alternates_and_drains_remaining_tier_while_target_is_always_micro() {
        let (a, s) = paired();
        let pick = |scope, readonly: &[String], target, limit| {
            let mut q = crate::fixture::run_args(&[]).queue;
            q.limit = limit;
            rsi_candidates_with_scope(
                &a,
                &q,
                Objective::Runtime,
                Some(&s),
                readonly,
                &HashSet::new(),
                &HashSet::new(),
                target,
                scope,
                Path::new("."),
            )
        };
        let all = pick(Scope::Hybrid, &[], None, 10).unwrap();
        assert_eq!(
            ids(&all),
            [
                ("a", "profile"),
                ("macro:chain:a", "macro_chain"),
                ("b", "profile"),
                ("macro:chain:c", "macro_chain"),
                ("c", "profile"),
                ("d", "profile")
            ]
        );
        assert_eq!(pick(Scope::Hybrid, &[], None, 3).unwrap(), all[..3]);
        for scope in [Scope::Hybrid, Scope::Macro] {
            assert_eq!(
                ids(&pick(scope, &[], Some("b"), 2).unwrap()),
                [("b", "profile")]
            );
            assert!(pick(scope, &["src/".into()], Some("b"), 2).is_err());
        }
    }

    fn ids(found: &[Candidate]) -> Vec<(&str, &str)> {
        (found.iter().map(|c| (c.id.as_str(), c.kind.as_str()))).collect()
    }

    #[test]
    fn rsi_fills_the_limit_after_skipping_exhausted_and_completed_functions() {
        let mut a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
            ],
            &[],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":50},"b":{"selfPct":30},"c":{"selfPct":20}}}"#,
        )
        .unwrap();
        let queue = crate::fixture::run_args(&["--limit", "1"]).queue;
        let exhausted = HashSet::from([("a".into(), "a".into())]);
        let skip = HashSet::from(["b".into()]);
        let pick = |a: &Atlas, readonly: &[String], target| {
            rsi_candidates(
                a,
                &queue,
                Objective::Runtime,
                Some(&s),
                readonly,
                &exhausted,
                &skip,
                target,
            )
        };
        assert_eq!(ids(&pick(&a, &[], None).unwrap()), [("c", "profile")]);
        assert_eq!(ids(&pick(&a, &[], Some("a")).unwrap()), [("a", "profile")]);
        assert!(pick(&a, &["src/".into()], Some("a")).is_err());
        a.base.functions[0].hash = "new".into();
        assert_eq!(ids(&pick(&a, &[], None).unwrap()), [("a", "profile")]);
    }

    fn ranked(a: &Atlas, s: &MetricsSidecar, objective: Objective, limit: usize) -> Vec<Candidate> {
        let mut q = crate::fixture::run_args(&[]).queue;
        q.limit = limit;
        rsi_candidates(
            a,
            &q,
            objective,
            Some(s),
            &[],
            &HashSet::new(),
            &HashSet::new(),
            None,
        )
        .unwrap()
    }

    #[test]
    fn unexplained_cpu_promotes_callers_and_counts_only_distinct_direct_calls() {
        use atlas_model::schema::{Confidence, EdgeKind};
        let mut a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
                ("e", 5, "fn e() {}"),
            ],
            &[
                ("a", "b", 0),
                ("a", "c", 0),
                ("b", "d", 0),
                ("c", "d", 0),
                ("a", "d", 0),
                ("a", "e", 0),
            ],
            &[],
            &["a"],
        );
        a.base.functions[0].symbol = Some("caller".into());
        a.base.functions[1].symbol = Some("callee".into());
        a.base.edges[4].conf = Some(Confidence::Inferred);
        a.base.edges[5].kind = EdgeKind::Dyn;
        a.base.edges.push(a.base.edges[0].clone());
        let mut recursive = a.base.edges[0].clone();
        recursive.to = "a".into();
        a.base.edges.push(recursive);
        let mut s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"caller":{"totalPct":25},"callee":{"selfPct":2,"totalPct":8},
            "c":{"selfPct":6},"d":{"selfPct":4},"e":{"selfPct":2}}}"#,
        )
        .unwrap();
        let engine = Engine::new(&a).unwrap();
        let view = engine.view(0);
        let caller = &a.base.functions[0];
        assert_eq!(unattributed_cpu_pct(&view, &s, caller), 11.0);
        assert_eq!(unattributed_cpu_pct(&view, &s, &a.base.functions[2]), 0.0);
        // Self-time hotspots rank first; zero-self unattributed callers follow as a secondary tier.
        let all = ranked(&a, &s, Objective::Runtime, 10);
        assert_eq!(
            ids(&all),
            [
                ("c", "profile"),
                ("d", "profile"),
                ("b", "profile"),
                ("e", "profile"),
                ("a", "profile"),
            ]
        );
        let fallback = &all[4];
        assert_eq!((fallback.id.as_str(), fallback.score), ("a", 11.0));
        assert_eq!(
            fallback.reason,
            "selfPct=0, loopDepth=0, totalPct=25.0, unattributedPct=11.0"
        );
        // A low-self wrapper with high unexplained inclusive share never outranks a real self hotspot.
        s.profile.get_mut("caller").unwrap().self_pct = 0.5;
        s.profile.get_mut("caller").unwrap().total_pct = Some(55.0);
        let wrapped = ranked(&a, &s, Objective::Runtime, 5);
        assert_eq!(wrapped[0].id, "c");
        assert_eq!(wrapped[4].id, "a");
        assert_eq!(wrapped[4].score, 0.5);
        s.profile.get_mut("caller").unwrap().self_pct = 0.0;
        s.profile.get_mut("caller").unwrap().total_pct = Some(25.0);
        let clusters = macro_plan::discover(
            &a,
            &view,
            Path::new("."),
            &s,
            Objective::Runtime,
            &[],
            |_| false,
        );
        // Sum self (14) and zero-self unexplained share (11 for a; b already has self_pct > 0).
        assert_eq!(
            clusters
                .iter()
                .find(|c| c.id == "macro:chain:a")
                .unwrap()
                .score,
            25.0
        );
        s.profile_source = Some("dhat".into());
        assert_eq!(unattributed_cpu_pct(&view, &s, caller), 0.0);
        s.profile_source = None;
        s.profile.get_mut("caller").unwrap().total_pct = Some(10.0);
        s.profile.get_mut("c").unwrap().total_pct = Some(7.0);
        assert_eq!(unattributed_cpu_pct(&view, &s, caller), 0.0);
    }

    #[test]
    fn churn_diagnostics_preserve_peak_ranking_and_skip_zero_blocks() {
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(r#"{"schema":"repo-atlas-metrics/1",
            "memory":{"a":{"allocPct":5,"peakLivePct":20,"allocBytes":127,"blocks":3,"totalAllocPct":20.1},
                      "b":{"allocPct":10,"blocks":0,"totalAllocPct":11}}}"#).unwrap();
        let found = ranked(&a, &s, Objective::Memory, 2);
        assert_eq!(
            found[0].reason,
            "peakLivePct=20, allocPct=5, allocBytes=127, blocks=3, avgBytes=42, totalAllocPct=20.1"
        );
        assert_eq!(found[1].reason, "allocPct=10, allocBytes=0");
    }

    #[test]
    fn dhat_mirror_never_ranks_as_cpu_and_memory_uses_peak_then_alloc_then_loops() {
        let cloning =
            "fn f(v: &[String]) {\n    for x in v {\n        let a = x.clone();\n    }\n}";
        let a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("clone", 4, cloning),
            ],
            &[],
            &[],
            &[],
        );
        let mut s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profileSource":"dhat",
            "profile":{"a":{"selfPct":60}},
            "memory":{"a":{"peakLivePct":10,"allocPct":30,"allocBytes":300},
                      "b":{"peakLivePct":10,"allocPct":50},"c":{"peakLivePct":20,"allocPct":5}}}"#,
        )
        .unwrap();
        assert_eq!(
            ids(&ranked(&a, &s, Objective::Runtime, 4)),
            [("clone", "loop_hot_op")]
        );
        let found = ranked(&a, &s, Objective::Memory, 4);
        assert_eq!(
            ids(&found),
            [
                ("c", "memory"),
                ("b", "memory"),
                ("a", "memory"),
                ("clone", "loop_hot_op")
            ]
        );
        assert_eq!(
            found[2].reason,
            "peakLivePct=10, allocPct=30, allocBytes=300"
        );
        assert_eq!(
            ids(&ranked(&a, &s, Objective::Pareto, 4)),
            [
                ("c", "memory"),
                ("b", "memory"),
                ("a", "memory"),
                ("clone", "loop_hot_op")
            ]
        );
        for m in s.memory.values_mut() {
            m.peak_live_pct = None;
        }
        assert_eq!(
            ids(&ranked(&a, &s, Objective::Memory, 1)),
            [("b", "memory")]
        );
    }

    #[test]
    fn pareto_alternates_distinct_functions_with_command_reach_first() {
        let a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
            ],
            &[],
            &[],
            &["a", "c"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":10},"b":{"selfPct":90},"d":{"selfPct":0}},
            "memory":{"a":{"allocPct":30},"c":{"allocPct":10},"d":{"allocPct":60}}}"#,
        )
        .unwrap();
        let found = ranked(&a, &s, Objective::Pareto, 4);
        assert_eq!(
            ids(&found),
            [
                ("a", "profile"),
                ("c", "memory"),
                ("b", "profile"),
                ("d", "memory")
            ]
        );
        assert_eq!(ranked(&a, &s, Objective::Pareto, 3), found[..3]);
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
