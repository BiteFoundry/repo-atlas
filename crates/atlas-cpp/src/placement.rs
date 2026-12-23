use crate::parse::{At, Scope};
use crate::targets::top_folder;
use crate::{Merged, Targets, can_cut, cut_lines};
use atlas_model::fx::FxHashMap;
use std::collections::BTreeSet;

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
    /// where each line starts in `text` ([`line_starts`])
    pub(super) line_starts: Vec<u32>,
    pub(super) functions: std::ops::Range<usize>,
}

impl Source {
    /// [`crate::cut`] on the file, from the lines of the definition alone.
    pub(super) fn cut(&self, start: At, end: At) -> Option<String> {
        let taken = taken(&self.line_starts, start, end)?;
        let last = At {
            line: taken.len() as u32,
            col: end.col,
        };
        let lines: Vec<&str> = taken
            .map(|k| line_at(&self.text, &self.line_starts, k))
            .collect();
        cut_lines(&lines, At { line: 1, ..start }, last)
    }
}

/// The byte offset of each line of `text.lines()`, eight bytes looked at together. Clang reads no
/// file of 4 GiB, so an offset fits.
fn line_starts(text: &str) -> Vec<u32> {
    const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    const NEWLINES: u64 = 0x0a0a_0a0a_0a0a_0a0a;
    let mut starts = Vec::with_capacity(text.len() / 32 + 1);
    starts.push(0);
    let (words, rest) = text.as_bytes().as_chunks::<8>();
    for (k, word) in words.iter().enumerate() {
        let x = u64::from_le_bytes(*word) ^ NEWLINES;
        // the high bit of each byte that is a newline
        let mut found = !(((x & LOW) + LOW) | x | LOW);
        while found != 0 {
            starts.push((8 * k) as u32 + found.trailing_zeros() / 8 + 1);
            found &= found - 1;
        }
    }
    let done = text.len() - rest.len();
    let newlines = rest.iter().enumerate().filter(|(_, b)| **b == b'\n');
    starts.extend(newlines.map(|(k, _)| (done + k) as u32 + 1));
    // no line after the last newline
    if starts.last() == Some(&(text.len() as u32)) {
        starts.pop();
    }
    starts
}

/// Line `k` (from 0) of `text`, whose lines start at `starts`, as `str::lines` gives it.
fn line_at<'t>(text: &'t str, starts: &[u32], k: usize) -> &'t str {
    let end = starts.get(k + 1).map_or(text.len(), |&e| e as usize);
    let line = &text[starts[k] as usize..end];
    match line.strip_suffix('\n') {
        Some(line) => line.strip_suffix('\r').unwrap_or(line),
        None => line,
    }
}

/// The lines (from 0) a definition from `start` to `end` is on; none when the file has no such.
fn taken(starts: &[u32], start: At, end: At) -> Option<std::ops::Range<usize>> {
    let first = start.line.checked_sub(1)? as usize;
    let end = end.line as usize;
    (first < end && end <= starts.len()).then_some(first..end)
}

/// [`can_cut`] on the file, a line at a time: whether some line there is not blank.
fn can_cut_at(text: &str, starts: &[u32], start: At, end: At) -> bool {
    let Some(taken) = taken(starts, start, end) else {
        return false;
    };
    let (first, last) = (taken.start, taken.end - 1);
    taken.into_iter().any(|k| {
        let from = if k == first { start.col } else { 1 };
        let to = if k == last { end.col } else { u32::MAX };
        let on_one = |col| At { line: 1, col };
        can_cut(&[line_at(text, starts, k)], on_one(from), on_one(to))
    })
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
            let starts = line_starts(&text);
            let cuttable =
                |&k: &usize| can_cut_at(&text, &starts, all[k].def.start, all[k].def.end);
            let kept: Vec<usize> = runs[r].iter().copied().filter(cuttable).collect();
            Some((text, starts, kept))
        },
    );
    let mut sources = Vec::with_capacity(found.len());
    let mut kept = Vec::with_capacity(merged.len());
    for (text, line_starts, of_file) in found.into_iter().flatten() {
        let first = kept.len();
        kept.extend(of_file);
        sources.push(Source {
            text,
            line_starts,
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
    let mut header_owner: FxHashMap<&str, usize> = FxHashMap::default();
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
        header_owner.insert(f, owner);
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
) -> FxHashMap<&'s str, usize> {
    let mut near: FxHashMap<&str, usize> = FxHashMap::default();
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
    let len: usize = parts.clone().map(|p| p.len() + 2).sum();
    let mut name = String::with_capacity(len.saturating_sub(2));
    for (k, part) in parts.enumerate() {
        if k > 0 {
            name.push_str("::");
        }
        name.push_str(part);
    }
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

#[cfg(test)]
mod tests {
    use super::{Source, can_cut_at, line_at, line_starts, path_name};
    use crate::parse::At;
    use crate::{can_cut, cut_lines};

    #[test]
    fn lines_and_cuts_are_those_of_the_list_of_lines() {
        let texts = [
            "",
            "\n",
            "\r\n",
            "\r",
            "a",
            "a\nb",
            "a\r\nb\r\n",
            "a\r\r\nb\r",
            "\n\n\n\n\n\n\n\n\n\n",
            "  int f() {\n\t\tg();\r\n\n é가 {\n\u{3000}h;\n      \n} // é",
            "\u{8a}\u{10a}\u{a0a}\u{b}\t\n0123456\n01234567\n",
        ];
        let mut cut = 0;
        for text in texts {
            let lines: Vec<&str> = text.lines().collect();
            let source = Source {
                text: text.into(),
                line_starts: line_starts(text),
                functions: 0..0,
            };
            let starts = &source.line_starts;
            let found: Vec<&str> = (0..starts.len())
                .map(|k| line_at(text, starts, k))
                .collect();
            assert_eq!(found, lines, "{text:?}");
            let ats = || (0..=8).flat_map(|line| (0..14).map(move |col| At { line, col }));
            for (start, end) in ats().flat_map(|a| ats().map(move |b| (a, b))) {
                let want = cut_lines(&lines, start, end);
                assert_eq!(source.cut(start, end), want, "{text:?} {start:?} {end:?}");
                assert_eq!(
                    can_cut_at(text, starts, start, end),
                    can_cut(&lines, start, end),
                    "{text:?} {start:?} {end:?}"
                );
                cut += usize::from(want.is_some());
            }
        }
        assert!(cut > 1000, "{cut}");
    }

    #[test]
    fn a_path_name_is_the_joined_parts_with_no_room_left() {
        for parts in [&[][..], &["f"], &["t", "ns", "C", "f"]] {
            let name = path_name(parts.iter().copied());
            assert_eq!(name, parts.join("::"));
            assert_eq!(name.capacity(), name.len());
        }
    }
}
