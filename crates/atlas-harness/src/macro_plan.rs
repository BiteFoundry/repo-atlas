//! Profile-guided clusters of connected functions, structural smells and shared data.
use crate::config::Objective;
use crate::triage::{Candidate, cpu_share, metric};
use atlas_engine::{
    CoverageSidecar, MetricsSidecar, Reached, SmellItem, SmellKind, View, build_refs_index,
    extract_signature, tests_for,
};
use atlas_model::{
    Atlas,
    schema::{Function, RefKind},
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const SEED: f64 = 2.0;
const COMBINED: f64 = 5.0;
const MAX_MEMBERS: usize = 5;

pub fn shares(s: &MetricsSidecar, f: &Function) -> (f64, f64) {
    let cpu = if s.profile_source.as_deref() == Some("dhat") {
        0.0
    } else {
        metric(&s.profile, f).map_or(0.0, cpu_share)
    };
    let mem = metric(&s.memory, f).map_or(0.0, |m| m.peak_live_pct.unwrap_or(m.alloc_pct));
    (cpu, mem)
}

/// The share of all allocations of a function that has nothing live at the peak.
pub fn churn_alloc_share(s: &MetricsSidecar, f: &Function) -> f64 {
    metric(&s.memory, f)
        .filter(|m| m.peak_live_pct == Some(0.0))
        .map_or(0.0, |m| m.alloc_pct)
}

/// The memory share that finds clusters: at the peak, or the churn of a function without one.
fn mem_seed_share(s: &MetricsSidecar, f: &Function) -> f64 {
    match churn_alloc_share(s, f) {
        churn if churn > 0.0 => churn,
        _ => shares(s, f).1,
    }
}

/// `excluded` is asked for each file, `member` whether a function may be in a cluster.
#[allow(clippy::too_many_arguments)]
pub fn discover(
    atlas: &Atlas,
    view: &View<'_>,
    root: &Path,
    sidecar: &MetricsSidecar,
    objective: Objective,
    smells: &[SmellItem],
    excluded: impl Fn(&str) -> bool,
    member: impl Fn(&Function) -> bool,
) -> Vec<Candidate> {
    let functions = &view.snapshot.functions;
    let by_objective = |cpu: f64, mem: f64| match objective {
        Objective::Runtime => cpu,
        Objective::Memory => mem,
        Objective::Pareto => cpu.max(mem),
    };
    // `scores` finds and orders the members, `parts` (CPU, memory, churn) scores their cluster
    let (mut scores, mut parts) = (BTreeMap::new(), BTreeMap::new());
    for (&id, &f) in functions {
        if !excluded(&f.file) && member(f) {
            let (cpu, mem) = shares(sidecar, f);
            let cpu = if cpu > 0.0 {
                cpu
            } else {
                crate::triage::unattributed_cpu_pct(view, sidecar, f)
            };
            scores.insert(id, by_objective(cpu, mem_seed_share(sidecar, f)));
            parts.insert(id, (cpu, mem, churn_alloc_share(sidecar, f)));
        }
    }
    let hottest = |a: &&str, b: &&str| scores[b].total_cmp(&scores[a]).then(a.cmp(b));
    let neighbours = |members: &[&str]| {
        let mut near = Vec::new();
        for &id in members {
            near.extend(view.callers(id).into_iter().map(|(from, ..)| from));
            near.extend(
                view.snapshot
                    .edges
                    .get(id)
                    .into_iter()
                    .flatten()
                    .map(|e| e.to.as_str()),
            );
        }
        near.retain(|id| scores.contains_key(id) && !members.contains(id));
        near.sort_unstable_by(hottest);
        near.dedup();
        near
    };
    let mut raw = Vec::new();
    let mut add = |pattern: &str,
                   key: &str,
                   reason: String,
                   mut ids: Vec<&str>,
                   type_def: Option<(String, u32)>| {
        ids.truncate(MAX_MEMBERS);
        // churn counts only where no member has memory at the peak
        let live = ids.iter().any(|id| parts[id].1 > 0.0);
        let score = (ids.iter().map(|id| parts[id]))
            .map(|(cpu, mem, churn)| by_objective(cpu, if live { mem } else { churn }))
            .sum();
        if pattern != "struct" && (ids.len() < 2 || score < COMBINED) {
            return;
        }
        let f = functions[ids[0]];
        let (file, line) = type_def.clone().unwrap_or_else(|| (f.file.clone(), f.line));
        raw.push(Candidate {
            id: format!("macro:{pattern}:{key}"),
            kind: format!("macro_{pattern}"),
            file,
            line,
            score,
            reason,
            commands: 0,
            tests: 0,
            members: ids.into_iter().map(str::to_owned).collect(),
            type_def,
            brief: None,
        });
    };

    for (&anchor, &score) in &scores {
        if score < SEED || view.reached(anchor) != Some(Reached::Command) {
            continue;
        }
        let mut ids = vec![anchor];
        while ids.len() < MAX_MEMBERS {
            let Some(next) = neighbours(&ids).first().copied() else {
                break;
            };
            ids.push(next);
        }
        add(
            "chain",
            anchor,
            format!("hot call chain around {anchor}"),
            ids,
            None,
        );
    }

    for smell in smells {
        let mut ids: Vec<_> = match smell.kind {
            SmellKind::GodFunction | SmellKind::Hub => vec![smell.target.as_str()],
            SmellKind::Duplicate => smell.metrics["functions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["id"].as_str())
                .collect(),
            _ => continue,
        };
        ids.retain(|id| scores.contains_key(id));
        ids.sort_unstable_by(hottest);
        let Some(&primary) = ids.first() else {
            continue;
        };
        let near = neighbours(&ids);
        if scores[primary] > 0.0 || near.first().is_some_and(|id| scores[id] >= SEED) {
            ids.extend(near.into_iter().take(3));
            add(
                "struct",
                primary,
                format!("{}: {}", smell.kind.as_str(), smell.reason),
                ids,
                None,
            );
        }
    }

    if let Some(refs) = &atlas.refs {
        let index = build_refs_index(atlas);
        for (sym, uses) in refs.symbols.iter().zip(&index.by_sym) {
            if !matches!(sym.kind, RefKind::Type | RefKind::Field) || excluded(&sym.file) {
                continue;
            }
            let mut ids: Vec<_> = uses
                .iter()
                .map(|u| u.0.as_str())
                .filter(|id| scores.contains_key(id))
                .collect();
            ids.sort_unstable_by(hottest);
            ids.dedup();
            add(
                "type",
                &sym.symbol,
                format!("shared {}", sym.name),
                ids,
                Some((sym.file.clone(), sym.line)),
            );
        }
    } else {
        let mut accessors = BTreeMap::<String, Vec<&str>>::new();
        for (&id, &score) in &scores {
            if score > 0.0 {
                let f = functions[id];
                let sig = f
                    .signature
                    .clone()
                    .unwrap_or_else(|| extract_signature(&f.code));
                for name in words(&sig)
                    .filter(|name| type_name(name))
                    .collect::<BTreeSet<_>>()
                {
                    accessors.entry(name.into()).or_default().push(id);
                }
            }
        }
        if accessors.values().any(|ids| ids.len() >= 2) {
            for (name, def) in rust_definitions(atlas, root) {
                if let Some(mut ids) = accessors.remove(&name)
                    && !excluded(&def.0)
                {
                    ids.sort_unstable_by(hottest);
                    add(
                        "type",
                        &format!("{}::{name}", def.0),
                        format!("shared {name}"),
                        ids,
                        Some(def),
                    );
                }
            }
        }
    }
    raw
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
}

fn type_name(name: &str) -> bool {
    const STD: &str = "Vec String Option Result HashMap BTreeMap HashSet BTreeSet Path PathBuf \
        Box Arc Rc Value Error Self Fn Iterator Slice Str FnMut FnOnce IntoIterator VecDeque Cow Mutex";
    name.starts_with(char::is_uppercase)
        && !name.contains('_')
        && !STD.split_whitespace().any(|s| s == name)
}

// Preserve line numbers while skipping comments and quoted examples of declarations.
fn declarations(source: &str) -> Vec<(&str, u32)> {
    let mut found = Vec::new();
    let (mut declaration, mut block, mut quote) = (None, 0, None::<String>);
    for (n, mut line) in source.lines().enumerate() {
        while !line.is_empty() {
            if let Some(end) = &quote {
                if line.starts_with(end) {
                    line = &line[end.len()..];
                    quote = None;
                    continue;
                }
                if end == "\"" && line.starts_with('\\') {
                    line = &line[1..];
                }
            } else if line.starts_with("/*") {
                block += 1;
                line = &line[2..];
                continue;
            } else if block > 0 {
                if line.starts_with("*/") {
                    block -= 1;
                    line = &line[2..];
                    continue;
                }
            } else if line.starts_with("//") {
                break;
            } else if line.starts_with("'\"'") {
                line = &line[3..];
                continue;
            } else if line.starts_with('"') {
                quote = Some("\"".into());
            } else if line.starts_with("r#") && line[1..].trim_start_matches('#').starts_with('"') {
                let end = line.find('"').unwrap();
                quote = Some(format!("\"{}", &line[1..end]));
                line = &line[end..];
            } else if line.starts_with(char::is_alphanumeric) || line.starts_with('_') {
                let rest = line.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
                let word = &line[..line.len() - rest.len()];
                if let Some(start) = declaration.take() {
                    found.push((word, start));
                }
                if matches!(word, "struct" | "enum") {
                    declaration = Some(n as u32 + 1);
                }
                line = rest;
                continue;
            }
            let mut chars = line.chars();
            chars.next();
            line = chars.as_str();
        }
    }
    found
}

/// Count declarations before applying path policy, including modules with no functions.
pub fn rust_definitions(atlas: &Atlas, root: &Path) -> BTreeMap<String, (String, u32)> {
    let mut files: BTreeSet<_> = atlas
        .base
        .functions
        .iter()
        .filter(|f| f.file.ends_with(".rs"))
        .map(|f| f.file.replace('\\', "/"))
        .collect();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && entry.file_name() != ".git" && entry.file_name() != "target" {
                dirs.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                files.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let mut defs = BTreeMap::new();
    for file in files {
        let Ok(source) = std::fs::read_to_string(root.join(&file)) else {
            continue;
        };
        for (name, line) in declarations(&source) {
            defs.entry(name.to_owned())
                .and_modify(|d| *d = None)
                .or_insert_with(|| Some((file.clone(), line)));
        }
    }
    defs.into_iter()
        .filter_map(|(name, def)| Some((name, def?)))
        .collect()
}

/// Rank only surviving candidates. Compute full reach counts for the chosen clusters.
/// A `demoted` cluster, which failed in earlier runs, comes last and so displaces no other.
#[allow(dead_code)] // the queue calls the variant below; this signature stays for other callers
pub fn select_with_memory(
    atlas: &Atlas,
    view: &View<'_>,
    raw: Vec<Candidate>,
    limit: usize,
    demoted: impl Fn(&Candidate) -> bool,
) -> Vec<Candidate> {
    select_with_memory_with_coverage(atlas, view, raw, limit, demoted, None)
}

/// [`select_with_memory`] whose test counts include what a coverage sidecar has.
pub fn select_with_memory_with_coverage(
    atlas: &Atlas,
    view: &View<'_>,
    mut raw: Vec<Candidate>,
    limit: usize,
    demoted: impl Fn(&Candidate) -> bool,
    coverage: Option<&CoverageSidecar>,
) -> Vec<Candidate> {
    let reached = |c: &Candidate| {
        c.members
            .iter()
            .any(|id| view.reached(id) == Some(Reached::Command))
    };
    raw.sort_by(|a, b| {
        (reached(b).cmp(&reached(a)))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.id.cmp(&b.id))
    });
    raw.sort_by_cached_key(demoted);
    let mut selected: Vec<Candidate> = Vec::new();
    for mut c in raw {
        if selected.len() == limit {
            break;
        }
        if selected.iter().any(|other| {
            let shared = c
                .members
                .iter()
                .filter(|id| other.members.contains(id))
                .count();
            other.id == c.id || shared * 2 >= c.members.len().min(other.members.len())
        }) {
            continue;
        }
        let ids: Vec<_> = c.members.iter().map(String::as_str).collect();
        c.commands = ids
            .iter()
            .flat_map(|id| view.kinship(id))
            .map(|k| &k.command.id)
            .collect::<BTreeSet<_>>()
            .len();
        c.tests = tests_for(atlas, view, &ids, coverage).tests.len();
        selected.push(c);
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Scope;
    use crate::fixture::{atlas, run_args, temp};
    use crate::triage::{resolve_macro_type_def, rsi_candidates_with_scope};
    use std::fs;

    #[test]
    fn greedy_growth_uses_the_whole_frontier_and_breaks_ties_by_id() {
        let a = atlas(
            &[
                ("seed", 1, ""),
                ("b", 2, ""),
                ("c", 3, ""),
                ("d", 4, ""),
                ("e", 5, ""),
                ("f", 6, ""),
            ],
            &[
                ("seed", "b", 0),
                ("c", "seed", 0),
                ("seed", "e", 0),
                ("seed", "d", 0),
                ("b", "f", 0),
            ],
            &[],
            &["seed"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"seed":{"selfPct":2},"b":{"selfPct":1.5},"c":{"selfPct":1.4},
            "d":{"selfPct":1},"e":{"selfPct":1},"f":{"selfPct":1.6}}}"#,
        )
        .unwrap();
        let found = plan(&a, &s, Objective::Runtime, Path::new("."));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].members, ["seed", "b", "f", "c", "d"]);
    }

    #[test]
    fn reached_beats_score_at_exactly_half_overlap() {
        let a = atlas(
            &[("a", 1, ""), ("b", 2, ""), ("c", 3, ""), ("d", 4, "")],
            &[("a", "b", 0)],
            &[],
            &["a"],
        );
        let mut found = plan(&a, &profile(), Objective::Runtime, Path::new("."));
        let mut other = found[0].clone();
        other.id = "macro:struct:c".into();
        other.score = 100.0;
        other.members = vec!["c".into(), "d".into()];
        found[0].members.push("c".into());
        found.insert(0, other);
        let engine = atlas_engine::Engine::new(&a).unwrap();
        let selected = select_with_memory(&a, &engine.view(0), found, 2, |_| false);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, "macro:chain:a");
    }

    fn plan(a: &Atlas, s: &MetricsSidecar, objective: Objective, root: &Path) -> Vec<Candidate> {
        let args = run_args(&["--readonly-prefix", "locked/", "--exclude-prefix", "vendor"]);
        rsi_candidates_with_scope(
            a,
            &args.queue,
            objective,
            Some(s),
            &args.readonly_prefix,
            &Default::default(),
            &Default::default(),
            None,
            Scope::Macro,
            root,
        )
        .unwrap()
    }

    fn profile() -> MetricsSidecar {
        MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":3},"b":{"selfPct":2},"c":{"selfPct":1},"d":{"selfPct":40}},
            "memory":{"a":{"peakLivePct":2,"allocPct":50},"b":{"allocPct":4}}}"#,
        )
        .unwrap()
    }

    #[test]
    fn chains_stop_at_readonly_and_excluded_boundaries_and_follow_objective() {
        let mut a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
            ],
            &[("a", "b", 0), ("a", "c", 0), ("d", "c", 0)],
            &["a", "b"],
            &["a"],
        );
        let mut s = profile();
        for path in ["locked/file.rs", "vendor/code.rs"] {
            a.base.functions[2].file = path.into();
            let found = plan(&a, &s, Objective::Runtime, Path::new("."));
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].id, "macro:chain:a");
            assert_eq!(found[0].members, ["a", "b"]);
            assert_eq!(
                (found[0].score, found[0].tests, found[0].commands),
                (5.0, 2, 1)
            );
        }
        let pick = |s: &MetricsSidecar, objective| plan(&a, s, objective, Path::new("."));
        assert_eq!(pick(&s, Objective::Pareto)[0].score, 7.0);
        s.profile_source = Some("dhat".into());
        assert!(pick(&s, Objective::Runtime).is_empty());
        assert_eq!(pick(&s, Objective::Memory)[0].score, 6.0);
        s.memory.get_mut("b").unwrap().alloc_pct = 2.99;
        assert!(pick(&s, Objective::Memory).is_empty());
    }

    #[test]
    fn a_chain_of_pure_churn_scores_by_its_allocations() {
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &[],
            &["a"],
        );
        let mut s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","memory":{
            "a":{"peakLivePct":0,"allocPct":3},"b":{"peakLivePct":0,"allocPct":3}}}"#,
        )
        .unwrap();
        for objective in [Objective::Memory, Objective::Pareto] {
            let found = plan(&a, &s, objective, Path::new("."));
            assert_eq!(found.len(), 1);
            assert_eq!(
                (found[0].id.as_str(), found[0].score),
                ("macro:chain:a", 6.0)
            );
            assert_eq!(found[0].members, ["a", "b"]);
        }
        assert!(plan(&a, &s, Objective::Runtime, Path::new(".")).is_empty());
        // shares of the peak and of all allocations do not add up
        s.memory.get_mut("b").unwrap().peak_live_pct = Some(5.5);
        assert_eq!(
            plan(&a, &s, Objective::Memory, Path::new("."))[0].score,
            5.5
        );
    }

    #[test]
    fn duplicate_uses_eligible_function_ids_and_one_hop_profile() {
        let body = "    work();\n".repeat(18);
        let mut a = atlas(
            &[
                ("locked", 1, &body),
                ("x", 24, &body),
                ("y", 52, &body),
                ("b", 80, "fn b() {}"),
            ],
            &[("y", "b", 0)],
            &[],
            &[],
        );
        a.base.functions[0].file = "locked/lib.rs".into();
        for f in &mut a.base.functions[..3] {
            f.hash = "same".into();
        }
        let mut s = profile();
        let found = plan(&a, &s, Objective::Runtime, Path::new("."));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "macro:struct:x");
        assert_eq!(found[0].kind, "macro_struct");
        assert_eq!(found[0].members, ["x", "y", "b"]);
        s.profile.get_mut("b").unwrap().self_pct = 1.99;
        assert!(plan(&a, &s, Objective::Runtime, Path::new(".")).is_empty());
        s.profile.insert(
            "y".into(),
            atlas_engine::ProfileMetric {
                self_pct: 0.1,
                ..Default::default()
            },
        );
        assert_eq!(
            plan(&a, &s, Objective::Runtime, Path::new("."))[0].id,
            "macro:struct:y"
        );
    }

    #[test]
    fn cpp_uses_symbol_identity_and_enforces_header_policy() {
        let mut a = atlas(
            &[("a", 1, "void a() {}"), ("b", 2, "void b() {}")],
            &[],
            &[],
            &[],
        );
        a.refs = Some(serde_json::from_value(serde_json::json!({
            "symbols":[
                {"symbol":"c:@S@Left","name":"Options","kind":"type","file":"locked/a.h","line":2},
                {"symbol":"c:@S@Right","name":"Options","kind":"type","file":"inc/b.h","line":7}
            ],
            "byFn":{"a":[{"sym":0},{"sym":1}],"b":[{"sym":0},{"sym":1}]}
        })).unwrap());
        let root = Path::new(".");
        let found = plan(&a, &profile(), Objective::Runtime, root);
        assert_eq!(found.len(), 1);
        let c = &found[0];
        assert_eq!(c.id, "macro:type:c:@S@Right");
        assert_eq!(c.type_def, Some(("inc/b.h".into(), 7)));
        assert_eq!(c.type_def, resolve_macro_type_def(&a, root, &c.id));
        assert_eq!(c.members, ["a", "b"]);
        a.refs.as_mut().unwrap().symbols[1].file = "vendor/b.h".into();
        assert!(plan(&a, &profile(), Objective::Runtime, root).is_empty());
    }

    #[test]
    fn rust_counts_definitions_in_all_modules_and_readonly_crates_before_filtering() {
        let root = temp("macro-rust");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("locked")).unwrap();
        let mut a = atlas(
            &[
                ("a", 1, ""),
                ("b", 2, "fn b(x: Vec<Options>) -> Options {}"),
                ("cold", 1, "fn cold() {}"),
            ],
            &[],
            &[],
            &[],
        );
        a.base.functions[0].signature = Some("fn a(x: Vec<Options>)".into());
        a.base.functions[2].file = "locked/lib.rs".into();
        a.base.functions[2].krate = "other".into();
        let local = root.join("src/lib.rs");
        let locked = root.join("locked/lib.rs");
        fs::write(&local, "struct Vec;\npub enum Options {}").unwrap();
        fs::write(
            &locked,
            r##"
            /* example: struct Options; */
            const DOC: &str = r#"enum Options { Sample }"#;
            // struct Options;
        "##,
        )
        .unwrap();
        let pick = || plan(&a, &profile(), Objective::Runtime, &root);
        let found = pick();
        assert_eq!(found.len(), 1);
        let c = &found[0];
        assert_eq!(c.id, "macro:type:src/lib.rs::Options");
        assert_eq!(c.members, ["a", "b"]);
        assert_eq!(c.type_def, Some(("src/lib.rs".into(), 2)));
        assert_eq!(resolve_macro_type_def(&a, &root, &c.id), c.type_def);
        let types = root.join("src/types.rs");
        fs::write(&types, "pub struct /* comment */ Options;").unwrap();
        assert!(pick().is_empty());
        fs::write(&local, "struct Vec;").unwrap();
        assert_eq!(pick()[0].id, "macro:type:src/types.rs::Options");
        fs::write(&types, "").unwrap();
        fs::write(&local, "pub enum Options {}").unwrap();
        fs::write(&locked, "struct Options;").unwrap();
        assert!(pick().is_empty());
        assert!(resolve_macro_type_def(&a, &root, &c.id).is_none());
        fs::write(&local, "struct Vec;").unwrap();
        assert!(pick().is_empty());
        fs::write(&locked, "").unwrap();
        fs::write(
            &local,
            "mod a { struct Options; } mod b { enum Options {} }",
        )
        .unwrap();
        assert!(pick().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
