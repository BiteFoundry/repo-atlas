use crate::parse::Scope;
use crate::targets::top_folder;
use crate::{Merged, Targets, can_cut};
use atlas_model::fx::FxHashMap;
use std::collections::{BTreeSet, HashMap};

/// The directory segments two paths share.
#[cfg(test)]
pub(super) fn shared_dirs(a: &str, b: &str) -> usize {
    let a: Vec<&str> = a.split('/').collect();
    let b: Vec<&str> = b.split('/').collect();
    a[..a.len().saturating_sub(1)]
        .iter()
        .zip(&b[..b.len().saturating_sub(1)])
        .take_while(|(x, y)| x == y)
        .count()
}

/// Where a call is, as far as its resolver knows: the caller's file, its unit (when the
/// definitions' units are known too) and its target.
pub(crate) struct Near<'a> {
    pub file: Option<&'a str>,
    pub unit: Option<usize>,
    pub target: Option<usize>,
}

/// The definition a call reaches among `list`, which share a USR: one in the caller's file and
/// unit (or, with no unit, its target), then one in its file or unit, one its target may own,
/// one a target it links (`linked`) may own, else the first. `file`, `units` and `owners`
/// give a definition's file, units and possible targets.
pub(crate) fn pick_definition<'f, O: AsRef<[usize]>>(
    list: &[usize],
    near: &Near,
    linked: &[BTreeSet<usize>],
    file: impl Fn(usize) -> &'f str,
    units: impl Fn(usize) -> &'f [usize],
    owners: impl Fn(usize) -> O,
) -> Option<usize> {
    if let [one] = list {
        return Some(*one);
    }
    let same_file = |i| near.file == Some(file(i));
    let same_unit = |i| near.unit.is_some_and(|u| units(i).contains(&u));
    let same_target = |i| near.target.is_some_and(|t| owners(i).as_ref().contains(&t));
    let same_place = |i| match near.unit {
        Some(_) => same_unit(i),
        None => same_target(i),
    };
    let links = near.target.and_then(|t| linked.get(t));
    let find = |p: &dyn Fn(usize) -> bool| list.iter().copied().find(|&i| p(i));
    find(&|i| same_file(i) && same_place(i))
        .or_else(|| find(&|i| same_file(i) || same_unit(i)))
        .or_else(|| find(&same_target))
        .or_else(|| {
            find(&|i| links.is_some_and(|l| owners(i).as_ref().iter().any(|t| l.contains(t))))
        })
        .or(list.first().copied())
}

/// A file's text and the merged functions it defines, which are next to each other.
pub(super) struct Source {
    pub(super) text: String,
    pub(super) functions: std::ops::Range<usize>,
}

/// Sorts the merged functions by file and start; functions whose text cannot be cut are left out.
/// The functions of a file are next to each other then, so each file is read once, the files on
/// the machine's threads. Returns the files, for `records::cut_code` once the functions outside
/// the graph are known, and each function's index before.
pub(super) fn order_functions(
    merged: &mut Vec<Merged>,
    read: &(dyn Fn(&str) -> Option<String> + Sync),
) -> (Vec<Source>, Vec<usize>) {
    let mut order: Vec<usize> = (0..merged.len()).collect();
    order.sort_by(|&a, &b| {
        let (am, bm) = (&merged[a], &merged[b]);
        (am.def.file.as_str(), am.def.start, &am.units).cmp(&(
            bm.def.file.as_str(),
            bm.def.start,
            &bm.units,
        ))
    });
    let all: &[Merged] = merged;
    let runs: Vec<&[usize]> =
        (order.chunk_by(|&a, &b| all[a].def.file == all[b].def.file)).collect();
    let found = atlas_common::par::map(
        runs.len(),
        |r| runs[r].len(),
        |r| {
            let text = read(&all[runs[r][0]].def.file)?;
            let lines: Vec<&str> = text.lines().collect();
            let cuttable = |&k: &usize| can_cut(&lines, all[k].def.start, all[k].def.end);
            let kept: Vec<usize> = runs[r].iter().copied().filter(cuttable).collect();
            Some((text, kept))
        },
    );
    let mut sources = Vec::with_capacity(found.len());
    let mut kept = Vec::with_capacity(merged.len());
    for (text, of_file) in found.into_iter().flatten() {
        let first = kept.len();
        kept.extend(of_file);
        sources.push(Source {
            text,
            functions: first..kept.len(),
        });
    }
    // each function swapped to its place, those left out after the others: no second list of them
    let mut place = vec![usize::MAX; merged.len()];
    for (new, &k) in kept.iter().enumerate() {
        place[k] = new;
    }
    let left_out = place.iter_mut().filter(|p| **p == usize::MAX);
    left_out.zip(kept.len()..).for_each(|(p, new)| *p = new);
    for i in 0..place.len() {
        while place[i] != i {
            let to = place[i];
            merged.swap(i, to);
            place.swap(i, to);
        }
    }
    merged.truncate(kept.len());
    (sources, kept)
}

/// Give each function its file's target or, for a header, the nearest source target; headers
/// outside any target's directory (and all headers in folder mode) use their own top folder so
/// IDs do not shift with the set of translation units (A7).
pub(super) fn function_targets(
    targets: &mut Targets,
    scope: &Scope,
    merged: &[Merged],
    unit_targets: &[Option<usize>],
    top: &str,
) -> Vec<usize> {
    // C3-3: each target's sources made relative once, and the nearness of a target to a file
    // worked out once (a header's functions are many, and each was read by many units)
    let cmake_count = targets.list.len();
    let rel_sources: Vec<Vec<String>> = if targets.from_cmake {
        targets
            .list
            .iter()
            .map(|t| t.sources.iter().filter_map(|s| scope.relative(s)).collect())
            .collect()
    } else {
        Vec::new()
    };
    let near = nearest_targets(targets, &rel_sources[..rel_sources.len().min(cmake_count)]);
    let mut header_owner: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(merged.len());
    for m in merged {
        let f = &m.def.file;
        if let Some(ts) = targets.by_file.get(f) {
            if let Some(t) = m
                .units
                .iter()
                .find_map(|&u| unit_targets[u].filter(|t| ts.contains(t)))
            {
                out.push(t);
                continue;
            }
            if let Some(&t) = ts.first() {
                out.push(t);
                continue;
            }
        }
        if !targets.from_cmake {
            let folder = top_folder(f, top);
            out.push(targets.ensure_folder_target(folder));
            continue;
        }
        if let Some(&t) = header_owner.get(f.as_str()) {
            out.push(t);
            continue;
        }
        // the deepest of the header's directories a target has sources under
        let nearest = (f.rmatch_indices('/')).find_map(|(p, _)| near.get(&f[..p]).copied());
        let owner = match nearest {
            Some(t) => t,
            None => targets.ensure_folder_target(top_folder(f, top)),
        };
        header_owner.insert(f.clone(), owner);
        out.push(owner);
    }
    out
}

/// For each directory (a path's text before one of its `/`), the non-interface target with sources
/// under it that comes first by name, the last of those with one name: the nearest target of a
/// header there whose directories go no deeper into theirs ([`shared_dirs`]).
fn nearest_targets<'s>(
    targets: &Targets,
    rel_sources: &'s [Vec<String>],
) -> HashMap<&'s str, usize> {
    let mut near: HashMap<&str, usize> = HashMap::new();
    let rank = |t: usize| (std::cmp::Reverse(targets.list[t].name.as_str()), t);
    for (t, sources) in rel_sources.iter().enumerate() {
        if targets.list[t].kind == "INTERFACE_LIBRARY" {
            continue;
        }
        for s in sources {
            for (p, _) in s.match_indices('/') {
                let best = near.entry(&s[..p]).or_insert(t);
                if rank(t) > rank(*best) {
                    *best = t;
                }
            }
        }
    }
    near
}

/// The functions' ids: target::namespace::class::name; overloads get their parameter types,
/// then a repeated id the file, then #2, #3.
pub(super) fn function_ids(
    merged: &[Merged],
    target_of: &[usize],
    targets: &Targets,
) -> Vec<String> {
    let mut ids: Vec<String> = (merged.iter().zip(target_of))
        .map(|(m, &t)| {
            let scope = m.def.scope.iter().map(String::as_str);
            path_name(
                std::iter::once(targets.list[t].name.as_str())
                    .chain(scope)
                    .chain([m.def.name.as_str()]),
            )
        })
        .collect();
    let mut renamed = Vec::new();
    for list in repeated(&ids) {
        let first = &merged[list[0]].def.params;
        if list.iter().any(|&i| &merged[i].def.params != first) {
            let with_params = |&i: &usize| (i, format!("{}{}", ids[i], merged[i].def.params));
            renamed.extend(list.iter().map(with_params));
        }
    }
    rename(&mut ids, renamed);
    let renamed = (repeated(&ids).into_iter().flatten())
        .map(|i| (i, format!("{}@{}", ids[i], merged[i].def.file)))
        .collect();
    rename(&mut ids, renamed);
    let mut renamed = Vec::new();
    for list in repeated(&ids) {
        let after_first = list.iter().enumerate().skip(1);
        renamed.extend(after_first.map(|(n, &i)| (i, format!("{}#{}", ids[i], n + 1))));
    }
    rename(&mut ids, renamed);
    ids
}

/// `parts` joined by `::`.
pub(super) fn path_name<'s>(parts: impl Iterator<Item = &'s str> + Clone) -> String {
    let mut name = String::with_capacity(parts.clone().map(|p| p.len() + 2).sum());
    for (k, part) in parts.enumerate() {
        if k > 0 {
            name.push_str("::");
        }
        name.push_str(part);
    }
    name.shrink_to_fit();
    name
}

/// The indices of each name that comes more than once, in order.
pub(super) fn repeated(names: &[String]) -> Vec<Vec<usize>> {
    // name → its first index, and its list once it came again
    let mut seen: FxHashMap<&str, (usize, Option<usize>)> = FxHashMap::default();
    seen.reserve(names.len());
    let mut lists: Vec<Vec<usize>> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let (first, list) = seen.entry(name).or_insert((i, None));
        if *first == i {
            continue;
        }
        let k = *list.get_or_insert_with(|| {
            lists.push(vec![*first]);
            lists.len() - 1
        });
        lists[k].push(i);
    }
    lists
}

pub(super) fn rename(names: &mut [String], renamed: Vec<(usize, String)>) {
    for (i, name) in renamed {
        names[i] = name;
    }
}

/// The merged functions and where they belong, which the steps after the ids look up.
pub(super) struct Placed<'a> {
    pub(super) merged: &'a [Merged],
    /// merged function → target
    pub(super) target_of: &'a [usize],
    /// unit → representative target
    pub(super) unit_targets: &'a [Option<usize>],
    /// unit → all owning targets of that compile variant
    pub(super) unit_owners: &'a [Vec<usize>],
    pub(super) ids: &'a [String],
    pub(super) targets: &'a Targets,
}
