//! Commit history: snapshots extracted one per commit, turned into the deltas of
//! docs/DATA-SCHEMA.md 6장. Records are compared whole, so a moved function (same body, new line)
//! is "modified" too; the viewer marks a change only when the hash differs.
//!
//! Removed ids are sorted, so a delta depends on what the old snapshot holds and not on its order:
//! a snapshot replayed from the data (`last_snapshot`, for `build --append`) keeps records in
//! another order than the extracted one, and both give the same delta.
use atlas_model::History;
use atlas_model::schema::{
    Atlas, Base, BaseCommit, Command, CommandDelta, Commit, Delta, Edge, EdgeDelta, EdgeRef,
    FileChange, Function, FunctionDelta, Test, TestDelta,
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

fn none_if_empty<T>(v: Vec<T>) -> Option<Vec<T>> {
    (!v.is_empty()).then_some(v)
}

fn without_since(t: &Test) -> Test {
    let mut out = t.clone();
    out.since = None;
    out
}

fn test_delta(old: &[Test], new: &[Test]) -> Option<TestDelta> {
    let old_map: HashMap<Cow<'_, str>, Test> = old
        .iter()
        .map(|t| (t.identity_key(), without_since(t)))
        .collect();
    let new_keys: HashSet<Cow<'_, str>> = new.iter().map(Test::identity_key).collect();
    let mut added = Vec::new();
    let mut modified = Vec::new();
    for t in new {
        let norm = without_since(t);
        match old_map.get(&t.identity_key()) {
            None => added.push(norm),
            Some(o) if *o != norm => modified.push(norm),
            Some(_) => {}
        }
    }
    let mut removed: Vec<String> = old
        .iter()
        .map(|t| t.identity_key().into_owned())
        .filter(|k| !new_keys.contains(k.as_str()))
        .collect();
    removed.sort_unstable();
    removed.dedup();
    (!added.is_empty() || !modified.is_empty() || !removed.is_empty()).then(|| TestDelta {
        added: none_if_empty(added),
        modified: none_if_empty(modified),
        removed: none_if_empty(removed),
    })
}

fn edge_groups(edges: &[Edge]) -> HashMap<(&str, &str), Vec<&Edge>> {
    let mut groups: HashMap<_, Vec<_>> = HashMap::new();
    for e in edges {
        groups
            .entry((e.from.as_str(), e.to.as_str()))
            .or_default()
            .push(e);
    }
    for group in groups.values_mut() {
        group.sort_by_key(|e| e.kind.as_str());
    }
    groups
}

/// What turns snapshot `old` into snapshot `new`.
pub fn delta(old: &Base, new: &Base) -> Delta {
    let old_fns: HashMap<&str, &Function> =
        old.functions.iter().map(|f| (f.id.as_str(), f)).collect();
    let new_ids: HashSet<&str> = new.functions.iter().map(|f| f.id.as_str()).collect();
    let mut added = Vec::new();
    let mut modified = Vec::new();
    for f in &new.functions {
        match old_fns.get(f.id.as_str()) {
            None => added.push(f.clone()),
            Some(o) if *o != f => modified.push(f.clone()),
            Some(_) => {}
        }
    }
    let mut removed: Vec<String> = old
        .functions
        .iter()
        .filter(|f| !new_ids.contains(f.id.as_str()))
        .map(|f| f.id.clone())
        .collect();
    removed.sort_unstable();
    let gone: HashSet<&str> = removed.iter().map(String::as_str).collect();

    // EdgeRef removes the entire endpoint pair during replay. Replace all its kinds together.
    let old_edges = edge_groups(&old.edges);
    let new_edges = edge_groups(&new.edges);
    let mut edges_removed: Vec<EdgeRef> = old_edges
        .iter()
        .filter(|((from, to), _)| !gone.contains(from) && !gone.contains(to))
        .filter(|(pair, group)| new_edges.get(*pair) != Some(*group))
        .map(|(&(from, to), _)| EdgeRef {
            from: from.into(),
            to: to.into(),
        })
        .collect();
    edges_removed.sort_unstable_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    let edges_added: Vec<Edge> = new
        .edges
        .iter()
        .filter(|e| {
            let pair = (e.from.as_str(), e.to.as_str());
            old_edges.get(&pair) != new_edges.get(&pair)
        })
        .cloned()
        .collect();

    let old_cmds: HashMap<&str, &Command> =
        old.commands.iter().map(|c| (c.id.as_str(), c)).collect();
    let new_cmds: HashMap<&str, &Command> =
        new.commands.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut cmds_removed: Vec<String> = old
        .commands
        .iter()
        .filter(|c| new_cmds.get(c.id.as_str()).is_none_or(|n| *n != *c))
        .map(|c| c.id.clone())
        .collect();
    cmds_removed.sort_unstable();
    let cmds_added: Vec<Command> = new
        .commands
        .iter()
        .filter(|c| old_cmds.get(c.id.as_str()).is_none_or(|o| *o != *c))
        .cloned()
        .collect();

    let functions =
        (!added.is_empty() || !modified.is_empty() || !removed.is_empty()).then(|| FunctionDelta {
            added: none_if_empty(added),
            modified: none_if_empty(modified),
            removed: none_if_empty(removed),
        });
    let edges = (!edges_added.is_empty() || !edges_removed.is_empty()).then(|| EdgeDelta {
        added: none_if_empty(edges_added),
        removed: none_if_empty(edges_removed),
    });
    let commands = (!cmds_added.is_empty() || !cmds_removed.is_empty()).then(|| CommandDelta {
        added: none_if_empty(cmds_added),
        removed: none_if_empty(cmds_removed),
    });
    let tests = if old.tests.is_some() || new.tests.is_some() {
        test_delta(
            old.tests.as_deref().unwrap_or_default(),
            new.tests.as_deref().unwrap_or_default(),
        )
    } else {
        None
    };
    Delta {
        test_coverage: if old.test_coverage != new.test_coverage {
            new.test_coverage.clone()
        } else {
            None
        },
        functions,
        edges,
        commands,
        tests,
    }
}

/// One commit after the base: its record and the data extracted at it.
pub struct Step {
    pub commit: BaseCommit,
    pub files: Vec<FileChange>,
    pub atlas: Atlas,
}

/// The base snapshot with the later commits as deltas. Crates are every crate any snapshot uses,
/// in order of first use; `base.tests` and per-commit `delta.tests` preserve commit-scoped test
/// records across history, while top-level `tests` holds the last snapshot's tests with `since`
/// keyed by stable test identity.
pub fn assemble(base: Atlas, steps: Vec<Step>) -> Atlas {
    if steps.is_empty() {
        return base;
    }
    let mut prev = base.base.clone();
    if prev.tests.is_none() {
        prev.tests = Some(base.tests.iter().flatten().map(without_since).collect());
    }
    extend(base, prev, steps)
}

/// Whether `data` was built before commit-scoped test history / target-scoped test IDs and
/// therefore needs legacy test identity reconciliation (and old-tip re-indexing in `build --append`).
pub fn needs_legacy_test_upgrade(data: &Atlas) -> bool {
    let has_tests = data.tests.as_ref().is_some_and(|ts| !ts.is_empty());
    has_tests && (data.base.tests.is_none() || data.tests.iter().flatten().any(|t| t.id.is_none()))
}

type LegacyTestKey<'a> = (&'a str, Option<&'a str>, Option<&'a str>, &'a str);

fn legacy_test_key(t: &Test) -> Option<LegacyTestKey<'_>> {
    // Never match legacy tests by name alone: require an explicit crate name.
    let krate = t.krate.as_deref().filter(|s| !s.is_empty())?;
    Some((krate, t.kind.as_deref(), t.framework.as_deref(), &t.name))
}

fn sorted_entries(t: &Test) -> Vec<&str> {
    let mut entries: Vec<&str> = t.entry.iter().flatten().map(String::as_str).collect();
    entries.sort_unstable();
    entries.dedup();
    entries
}

/// Conservatively matches legacy (`id: None`) test records to target-scoped (`id: Some`)
/// reference test records.
///
/// - Never matches by `name` alone (requires `crate` to be present on both sides).
/// - Accepts unique 1-to-1 `(crate, kind, framework, name)` matches.
/// - When `from_tip_reindex` is true (the reference came from re-indexing the exact legacy tip
///   commit) and multiple legacy tests share `(crate, kind, framework, name)` with the same
///   multiplicity on the reference side, refines by sorted `entry` and accepts only strict 1-to-1
///   subgroups.
/// - Leaves any ambiguous or unmatched test as `None`.
fn match_legacy_tests<'a>(
    legacy: &[Test],
    reference: &'a [Test],
    from_tip_reindex: bool,
) -> Vec<Option<&'a Test>> {
    let mut matched = vec![None; legacy.len()];
    let mut leg_groups: HashMap<LegacyTestKey<'_>, Vec<usize>> = HashMap::new();
    for (i, t) in legacy.iter().enumerate() {
        if t.id.is_none()
            && let Some(key) = legacy_test_key(t)
        {
            leg_groups.entry(key).or_default().push(i);
        }
    }
    if leg_groups.is_empty() {
        return matched;
    }
    let mut ref_groups: HashMap<LegacyTestKey<'_>, Vec<usize>> = HashMap::new();
    for (j, t) in reference.iter().enumerate() {
        if t.id.as_deref().is_some_and(|s| !s.is_empty())
            && let Some(key) = legacy_test_key(t)
        {
            ref_groups.entry(key).or_default().push(j);
        }
    }
    for (key, leg_idxs) in leg_groups {
        let Some(ref_idxs) = ref_groups.get(&key) else {
            continue;
        };
        if leg_idxs.len() == 1 && ref_idxs.len() == 1 {
            matched[leg_idxs[0]] = Some(&reference[ref_idxs[0]]);
        } else if from_tip_reindex && leg_idxs.len() == ref_idxs.len() {
            let mut leg_by_entry: HashMap<Vec<&str>, Vec<usize>> = HashMap::new();
            for &i in &leg_idxs {
                leg_by_entry
                    .entry(sorted_entries(&legacy[i]))
                    .or_default()
                    .push(i);
            }
            let mut ref_by_entry: HashMap<Vec<&str>, Vec<usize>> = HashMap::new();
            for &j in ref_idxs {
                ref_by_entry
                    .entry(sorted_entries(&reference[j]))
                    .or_default()
                    .push(j);
            }
            for (entry_key, l_sub) in leg_by_entry {
                if let Some(r_sub) = ref_by_entry.get(&entry_key)
                    && l_sub.len() == 1
                    && r_sub.len() == 1
                {
                    matched[l_sub[0]] = Some(&reference[r_sub[0]]);
                }
            }
        }
    }
    matched
}

/// `data` with `steps` added after its last commit, whose snapshot is `prev` (see
/// `last_snapshot`). Gives what `assemble` gives for all the steps at once: `base.tests` and
/// `delta.tests` record per-commit test additions, modifications and removals by stable test
/// identity, and top-level `tests[].since` is the commit from which each test identity is in
/// every snapshot up to the last (`None` when that is the base).
pub fn extend(data: Atlas, prev: Base, steps: Vec<Step>) -> Atlas {
    extend_with_tip_tests(data, prev, None, steps)
}

/// Like [`extend`], with optional `tip_tests` freshly extracted at the existing atlas's last
/// commit when upgrading a legacy atlas (built without `base.tests` or target-scoped `Test.id`).
///
/// Legacy tests that match unambiguously get their target-scoped `id` across the migrated test
/// history without fabricating `deps` for earlier commits; observed `deps` from `tip_tests` are
/// recorded only at the legacy tip commit itself. Ambiguous matches are left un-upgraded.
pub fn extend_with_tip_tests(
    mut data: Atlas,
    mut prev: Base,
    tip_tests: Option<&[Test]>,
    steps: Vec<Step>,
) -> Atlas {
    if steps.is_empty() {
        return data;
    }
    let mut last_tests = data.tests.take();
    let mut commits = data.commits.take().unwrap_or_default();
    let (reference, from_tip_reindex) = match tip_tests {
        Some(ts) => (Some(ts), true),
        None => (steps.first().and_then(|s| s.atlas.tests.as_deref()), false),
    };
    let legacy_slice = last_tests.as_deref().unwrap_or_default();
    let legacy_matches: Vec<Option<&Test>> = match reference {
        Some(ref_ts) if legacy_slice.iter().any(|t| t.id.is_none()) => {
            match_legacy_tests(legacy_slice, ref_ts, from_tip_reindex)
        }
        _ => vec![None; legacy_slice.len()],
    };

    let mut test_since: HashMap<String, Option<String>> = HashMap::new();
    if data.base.tests.is_none() {
        if commits.is_empty() {
            let mut base_tests = Vec::with_capacity(legacy_slice.len());
            for (i, t) in legacy_slice.iter().enumerate() {
                let mut rec = without_since(t);
                if let Some(ref_t) = legacy_matches[i] {
                    rec.id = ref_t.id.clone();
                    if from_tip_reindex {
                        if rec.deps.is_none() {
                            rec.deps = ref_t.deps.clone();
                        }
                        if rec.input_files.is_none() {
                            rec.input_files = ref_t.input_files.clone();
                        }
                    }
                }
                test_since.insert(rec.identity_key().into_owned(), t.since.clone());
                base_tests.push(rec);
            }
            data.base.tests = Some(base_tests.clone());
            if prev.tests.is_none() {
                prev.tests = Some(base_tests);
            }
        } else {
            // Legacy multi-commit atlas without commit-scoped test history: preserve its recorded
            // base/since split, upgrade unambiguously matched test IDs, and never fabricate `deps`
            // or `input_files` onto older revisions (base or commits before the re-indexed tip).
            let last_sha = commits.last().map(|c| c.sha.clone()).unwrap_or_default();
            let mut base_tests = Vec::new();
            let mut added_by_sha: HashMap<String, Vec<Test>> = HashMap::new();
            let mut tip_modified: Vec<Test> = Vec::new();
            let mut tip_state: Vec<Test> = Vec::with_capacity(legacy_slice.len());
            for (i, t) in legacy_slice.iter().enumerate() {
                let mut rec = without_since(t);
                let matched = legacy_matches[i];
                if let Some(ref_t) = matched {
                    rec.id = ref_t.id.clone();
                }
                test_since.insert(rec.identity_key().into_owned(), t.since.clone());

                let mut tip = rec.clone();
                if from_tip_reindex && let Some(observed) = matched {
                    if tip.deps.is_none() {
                        tip.deps.clone_from(&observed.deps);
                    }
                    if tip.input_files.is_none() {
                        tip.input_files.clone_from(&observed.input_files);
                    }
                }
                // Only the freshly indexed tip can acquire these relations.
                let added_at_tip = t.since.as_deref() == Some(last_sha.as_str());
                if !added_at_tip && rec != tip {
                    tip_modified.push(tip.clone());
                }
                match &t.since {
                    Some(sha) => {
                        let added = if added_at_tip { tip.clone() } else { rec };
                        added_by_sha.entry(sha.clone()).or_default().push(added);
                    }
                    None => base_tests.push(rec),
                }
                tip_state.push(tip);
            }
            data.base.tests = Some(base_tests);
            for c in &mut commits {
                if let Some(added) = added_by_sha.remove(&c.sha) {
                    let d = c.delta.get_or_insert(Delta {
                        test_coverage: None,
                        functions: None,
                        edges: None,
                        commands: None,
                        tests: None,
                    });
                    let tx = d.tests.get_or_insert(TestDelta {
                        added: None,
                        modified: None,
                        removed: None,
                    });
                    tx.added = none_if_empty(added);
                }
            }
            if !tip_modified.is_empty()
                && let Some(last_commit) = commits.last_mut()
            {
                let d = last_commit.delta.get_or_insert(Delta {
                    test_coverage: None,
                    functions: None,
                    edges: None,
                    commands: None,
                    tests: None,
                });
                let tx = d.tests.get_or_insert(TestDelta {
                    added: None,
                    modified: None,
                    removed: None,
                });
                tx.modified = none_if_empty(tip_modified);
            }
            prev.tests = Some(tip_state);
        }
    } else {
        for t in legacy_slice {
            test_since.insert(t.identity_key().into_owned(), t.since.clone());
        }
    }
    commits.reserve(steps.len());
    for s in steps {
        for c in &s.atlas.crates {
            if !data.crates.iter().any(|k| k.id == c.id) {
                data.crates.push(c.clone());
            }
        }
        // a test missing from a snapshot is added again by the commit that brings it back
        let mut next: HashMap<String, Option<String>> = HashMap::new();
        for t in s.atlas.tests.iter().flatten() {
            let k = t.identity_key().into_owned();
            next.entry(k)
                .or_insert_with_key(|key| match test_since.get(key) {
                    Some(v) => v.clone(),
                    None => Some(s.commit.sha.clone()),
                });
        }
        test_since = next;
        let mut next_base = s.atlas.base;
        next_base.tests = Some(s.atlas.tests.iter().flatten().map(without_since).collect());
        commits.push(Commit {
            sha: s.commit.sha.clone(),
            title: s.commit.title.clone(),
            pr: s.commit.pr,
            merged_at: s.commit.merged_at.clone(),
            files: Some(s.files),
            delta: Some(delta(&prev, &next_base)),
        });
        prev = next_base;
        last_tests = s.atlas.tests;
    }
    data.tests = last_tests.map(|ts| {
        ts.into_iter()
            .map(|mut t| {
                let k = t.identity_key();
                t.since = test_since.get(k.as_ref()).cloned().flatten();
                t
            })
            .collect()
    });
    data.commits = none_if_empty(commits);
    data
}

/// The snapshot at the data's last commit, replayed from its deltas.
pub fn last_snapshot(data: &Atlas) -> Base {
    let h = History::new(data);
    let s = h.snapshot(h.len() - 1);
    let commit = match data.commits().last() {
        Some(c) => BaseCommit {
            sha: c.sha.clone(),
            title: c.title.clone(),
            pr: c.pr,
            merged_at: c.merged_at.clone(),
        },
        None => data.base.commit.clone(),
    };
    let tests = s
        .tests
        .map(|ts| ts.values().map(|t| without_since(t)).collect())
        .or_else(|| {
            data.tests
                .as_ref()
                .map(|ts| ts.iter().map(without_since).collect())
        });
    Base {
        test_coverage: s.test_coverage.map(<[_]>::to_vec),
        commit,
        functions: s.functions.values().map(|f| (*f).clone()).collect(),
        edges: s.edges.values().flatten().map(|e| (*e).clone()).collect(),
        commands: s.commands.iter().map(|c| (*c).clone()).collect(),
        tests,
    }
}

/// `git diff --numstat` output → file changes (binary files count as 0 lines).
pub fn numstat(text: &str) -> Vec<FileChange> {
    text.lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            let (a, d, path) = (p.next()?, p.next()?, p.next()?);
            Some(FileChange {
                path: path.to_string(),
                add: a.parse().unwrap_or(0),
                del: d.parse().unwrap_or(0),
            })
        })
        .collect()
}
