use crate::compdb;
use crate::parse::{Scope, Unit};
use atlas_model::fx::FxHashMap;
use atlas_model::schema::CompileConfig;
use std::collections::{BTreeMap, BTreeSet};

/// How the targets were found.
pub(super) struct Targets {
    pub(super) list: Vec<compdb::Target>,
    pub(super) from_cmake: bool,
    /// for the report: `cmake`, `cmake-configure` or `folders`
    pub(super) from: &'static str,
    /// Relative source path → compiling targets, in display preference order.
    pub(super) by_file: FxHashMap<String, Vec<usize>>,
}

impl Targets {
    pub(super) fn from_cmake(mut list: Vec<compdb::Target>, scope: &Scope) -> Self {
        // Interface sources are usage requirements. Their consumers own the compiled definitions.
        list.sort_by_key(|t| t.kind == "INTERFACE_LIBRARY");
        let mut by_file = FxHashMap::default();
        for (i, t) in list
            .iter()
            .enumerate()
            .take_while(|(_, t)| t.kind != "INTERFACE_LIBRARY")
        {
            for s in &t.sources {
                if let Some(r) = scope.relative(s) {
                    by_file.entry(r).or_insert_with(Vec::new).push(i);
                }
            }
        }
        Self {
            list,
            from_cmake: true,
            from: "cmake",
            by_file,
        }
    }

    /// One target per top folder of the units' files; files at the top go to `top`.
    pub(super) fn from_folders(files: &[String], top: &str) -> Self {
        let mut names: Vec<String> = files.iter().map(|f| top_folder(f, top)).collect();
        names.sort();
        names.dedup();
        let list = names
            .into_iter()
            .map(|name| compdb::Target {
                name,
                executable: false,
                ..Default::default()
            })
            .collect();
        Self {
            list,
            from_cmake: false,
            from: "folders",
            by_file: FxHashMap::default(),
        }
    }

    pub(super) fn index_of(&self, name: &str) -> Option<usize> {
        self.list.iter().position(|t| t.name == name)
    }

    /// Returns the index of target `name`, adding a non-executable synthetic target when absent
    /// so header definitions outside any target's sources keep a stable folder target (A7).
    pub(super) fn ensure_folder_target(&mut self, name: String) -> usize {
        if let Some(i) = self.index_of(&name) {
            return i;
        }
        let i = self.list.len();
        self.list.push(compdb::Target {
            name,
            executable: false,
            ..Default::default()
        });
        i
    }

    /// Each CMake target's link closure, itself included, through interface libraries as
    /// `context::apply` follows it (`links` holds no `add_dependencies`); none for folders.
    pub(super) fn linked(&self) -> Vec<BTreeSet<usize>> {
        if !self.from_cmake {
            return Vec::new();
        }
        let by_id: FxHashMap<&str, usize> = (self.list.iter().enumerate())
            .filter(|(_, t)| !t.id.is_empty())
            .map(|(i, t)| (t.id.as_str(), i))
            .collect();
        (0..self.list.len())
            .map(|t| {
                let (mut set, mut stack) = (BTreeSet::new(), vec![t]);
                while let Some(u) = stack.pop() {
                    if set.insert(u) {
                        stack.extend(
                            self.list[u]
                                .links
                                .iter()
                                .filter_map(|id| by_id.get(id.as_str()).copied()),
                        );
                    }
                }
                set
            })
            .collect()
    }
}

pub(super) fn top_folder(rel: &str, top: &str) -> String {
    match rel.split_once('/') {
        Some((d, _)) => d.to_string(),
        None => top.to_string(),
    }
}

/// Deterministic compile configuration derived strictly from compile-command arguments (A5).
pub(super) fn compile_config_of(units: &[(String, Unit)]) -> Option<CompileConfig> {
    if units.is_empty() {
        return None;
    }
    let mut explicit_targets: BTreeSet<String> = BTreeSet::new();
    let mut units_with_target = 0usize;
    let mut stds: BTreeSet<String> = BTreeSet::new();
    let mut define_sets: BTreeSet<Vec<(String, String)>> = BTreeSet::new();
    let mut common_defines: Option<BTreeMap<String, String>> = None;

    for (_, unit) in units {
        let unit_target = target_and_standards(unit, &mut stds);
        if let Some(t) = unit_target {
            units_with_target += 1;
            explicit_targets.insert(t);
        }
        let defs: BTreeMap<String, String> = active_defines(&unit.args).into_iter().collect();
        define_sets.insert(defs.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        common_defines = Some(match common_defines {
            None => defs,
            Some(mut cur) => {
                cur.retain(|k, v| defs.get(k) == Some(v));
                cur
            }
        });
    }

    let target = (units_with_target == units.len() && explicit_targets.len() == 1)
        .then(|| explicit_targets.into_iter().next())
        .flatten();
    let stds = (!stds.is_empty()).then(|| stds.into_iter().collect::<Vec<_>>());
    let any_defines = define_sets.iter().any(|s| !s.is_empty());
    let defines = common_defines
        .map(|m| {
            m.into_iter()
                .map(|(k, v)| if v == "1" { k } else { format!("{k}={v}") })
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    let define_sets = any_defines.then_some(define_sets.len() as u32);

    let mut units: Vec<_> = units.iter().map(|(rel, _)| rel.clone()).collect();
    units.sort();
    Some(CompileConfig {
        units,
        target,
        stds,
        defines,
        define_sets,
    })
}

fn target_and_standards(unit: &Unit, stds: &mut BTreeSet<String>) -> Option<String> {
    let mut unit_target: Option<String> = None;
    let mut it = unit.args.iter().skip(1);
    while let Some(arg) = it.next() {
        if let Some(rest) = arg.strip_prefix("--target=") {
            if !rest.is_empty() {
                unit_target = Some(rest.to_string());
            }
        } else if let Some(rest) = arg.strip_prefix("-target=") {
            if !rest.is_empty() {
                unit_target = Some(rest.to_string());
            }
        } else if arg == "--target" || arg == "-target" {
            if let Some(next) = it.next()
                && !next.is_empty()
            {
                unit_target = Some(next.clone());
            }
        } else if let Some(std) = arg
            .strip_prefix("-std=")
            .or_else(|| arg.strip_prefix("--std="))
            .or_else(|| arg.strip_prefix("/std:"))
            && !std.is_empty()
        {
            stds.insert(std.to_string());
        }
    }
    unit_target
}

/// Macro definitions active in a unit's normalized clang arguments (`-D`/`-U` in order).
pub(super) fn active_defines(args: &[String]) -> FxHashMap<String, String> {
    let mut out = FxHashMap::default();
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if let Some(rest) = a.strip_prefix("-D") {
            let v = if rest.is_empty() {
                it.next().map(String::as_str)
            } else {
                Some(rest)
            };
            if let Some(d) = v.filter(|s| !s.is_empty()) {
                let (k, val) = d.split_once('=').unwrap_or((d, "1"));
                out.insert(k.to_string(), val.to_string());
            }
        } else if let Some(rest) = a.strip_prefix("-U") {
            let v = if rest.is_empty() {
                it.next().map(String::as_str)
            } else {
                Some(rest)
            };
            if let Some(k) = v {
                out.remove(k);
            }
        }
    }
    out
}

/// The owning targets of one compilation variant: matched from `unit.outputs` (`CMakeFiles/<t>.dir`),
/// else a non-CMake output path segment, else CMake File API `compileGroups` defines, else all
/// targets listing `rel` (or its top folder).
pub(super) fn unit_owners_of(
    targets: &Targets,
    scope: &Scope,
    rel: &str,
    unit: &Unit,
    top: &str,
) -> Vec<usize> {
    let Some(cands) = targets.by_file.get(rel).filter(|v| !v.is_empty()) else {
        return targets
            .index_of(&top_folder(rel, top))
            .into_iter()
            .collect();
    };
    let mut deduped: Vec<usize> = Vec::with_capacity(cands.len());
    for &t in cands {
        if !deduped.contains(&t) {
            deduped.push(t);
        }
    }
    if deduped.len() <= 1 {
        return deduped;
    }
    if let Some(matched) = output_owners(targets, unit, &deduped) {
        return matched;
    }
    let defs = active_defines(&unit.args);
    let mut scored: Vec<(usize, usize)> = Vec::new();
    let mut all_have_groups = true;
    for &t in &deduped {
        let target = &targets.list[t];
        let group = target
            .sources
            .iter()
            .zip(&target.source_groups)
            .find_map(|(s, g)| (scope.relative(s).as_deref() == Some(rel)).then_some(*g))
            .flatten();
        let Some(t_defs) = group.and_then(|g| target.compile_defines.get(g)) else {
            all_have_groups = false;
            break;
        };
        let fits = t_defs.iter().all(|d| {
            let (k, val) = d.split_once('=').unwrap_or((d.as_str(), "1"));
            defs.get(k).is_some_and(|v| v == val)
        });
        if fits {
            scored.push((t, t_defs.len()));
        }
    }
    if all_have_groups && !scored.is_empty() {
        let best = scored.iter().map(|&(_, n)| n).max().unwrap_or(0);
        let matched: Vec<usize> = scored
            .into_iter()
            .filter(|&(_, n)| n == best)
            .map(|(t, _)| t)
            .collect();
        if matched.len() < deduped.len() {
            return matched;
        }
    }
    deduped
}

fn output_owners(targets: &Targets, unit: &Unit, deduped: &[usize]) -> Option<Vec<usize>> {
    let mut cmake_dirs: Vec<String> = Vec::new();
    let mut all_segs: Vec<Vec<String>> = Vec::new();
    for out in &unit.outputs {
        let s = out.to_string_lossy();
        let segs: Vec<String> = s.split(['/', '\\']).map(str::to_owned).collect();
        for pair in segs.windows(2) {
            if pair[0] == "CMakeFiles"
                && let Some(name) = pair[1].strip_suffix(".dir")
            {
                cmake_dirs.push(name.to_owned());
            }
        }
        all_segs.push(segs);
    }
    if !cmake_dirs.is_empty() {
        let matched: Vec<usize> = deduped
            .iter()
            .copied()
            .filter(|&t| cmake_dirs.iter().any(|n| n == &targets.list[t].name))
            .collect();
        if !matched.is_empty() {
            return Some(matched);
        }
    }
    if !all_segs.is_empty() {
        let matched: Vec<usize> = deduped
            .iter()
            .copied()
            .filter(|&t| {
                let name = &targets.list[t].name;
                let dir = format!("{name}.dir");
                all_segs
                    .iter()
                    .any(|segs| segs.iter().any(|s| s == name || s == &dir))
            })
            .collect();
        if !matched.is_empty() && matched.len() < deduped.len() {
            return Some(matched);
        }
    }
    None
}
