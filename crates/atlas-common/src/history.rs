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
    let mut out = Append::from_base(base);
    steps.into_iter().for_each(|s| out.push(s));
    out.finish()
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

fn group_by_entry<'a>(tests: &'a [Test], indices: &[usize]) -> HashMap<Vec<&'a str>, Vec<usize>> {
    let mut groups = HashMap::new();
    for &i in indices {
        groups
            .entry(sorted_entries(&tests[i]))
            .or_insert_with(Vec::new)
            .push(i);
    }
    groups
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
            let leg_by_entry = group_by_entry(legacy, &leg_idxs);
            let ref_by_entry = group_by_entry(reference, ref_idxs);
            for (entry, group) in leg_by_entry {
                if let [i] = group.as_slice()
                    && let Some([j]) = ref_by_entry.get(&entry).map(Vec::as_slice)
                {
                    matched[*i] = Some(&reference[*j]);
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

fn commit_test_delta(commit: &mut Commit) -> &mut TestDelta {
    commit
        .delta
        .get_or_insert(Delta {
            test_coverage: None,
            functions: None,
            edges: None,
            commands: None,
            tests: None,
        })
        .tests
        .get_or_insert(TestDelta {
            added: None,
            modified: None,
            removed: None,
        })
}

fn apply_legacy_deltas(
    commits: &mut [Commit],
    mut added_by_sha: HashMap<&str, Vec<Test>>,
    tip_modified: Vec<Test>,
) {
    for commit in commits.iter_mut() {
        if let Some(added) = added_by_sha.remove(commit.sha.as_str()) {
            commit_test_delta(commit).added = none_if_empty(added);
        }
    }
    if !tip_modified.is_empty()
        && let Some(tip) = commits.last_mut()
    {
        commit_test_delta(tip).modified = Some(tip_modified);
    }
}

// Only the freshly indexed tip can acquire these relations.
fn apply_tip_observation(test: &mut Test, observed: Option<&Test>) {
    if let Some(observed) = observed {
        if test.deps.is_none() {
            test.deps.clone_from(&observed.deps);
        }
        if test.input_files.is_none() {
            test.input_files.clone_from(&observed.input_files);
        }
    }
}

fn previous_tests(
    base: &mut Base,
    prev: &mut Base,
    commits: &mut [Commit],
    legacy: &[Test],
    tip_tests: Option<&[Test]>,
    first_tests: Option<&[Test]>,
) -> HashMap<String, Option<String>> {
    if base.tests.is_some() {
        return legacy
            .iter()
            .map(|t| (t.identity_key().into_owned(), t.since.clone()))
            .collect();
    }
    let matches = match tip_tests.or(first_tests) {
        Some(reference) if legacy.iter().any(|t| t.id.is_none()) => {
            match_legacy_tests(legacy, reference, tip_tests.is_some())
        }
        _ => vec![None; legacy.len()],
    };
    // Preserve the base/since split and the recorded order within each revision.
    let mut since = HashMap::new();
    let mut base_tests = Vec::new();
    let mut added_by_sha: HashMap<&str, Vec<Test>> = HashMap::new();
    let mut tip_modified = Vec::new();
    let mut tip_state = Vec::with_capacity(legacy.len());
    let last = commits.last().map(|c| c.sha.as_str());
    for (test, matched) in legacy.iter().zip(matches) {
        let mut rec = without_since(test);
        if let Some(reference) = matched {
            rec.id.clone_from(&reference.id);
        }
        since.insert(rec.identity_key().into_owned(), test.since.clone());
        let observed = matched.filter(|_| tip_tests.is_some());
        let Some(last_sha) = last else {
            apply_tip_observation(&mut rec, observed);
            base_tests.push(rec);
            continue;
        };
        let mut tip = rec.clone();
        apply_tip_observation(&mut tip, observed);
        let added_at_tip = test.since.as_deref() == Some(last_sha);
        if !added_at_tip && rec != tip {
            tip_modified.push(tip.clone());
        }
        match test.since.as_deref() {
            Some(sha) => {
                let added = if added_at_tip { tip.clone() } else { rec };
                added_by_sha.entry(sha).or_default().push(added);
            }
            None => base_tests.push(rec),
        }
        tip_state.push(tip);
    }
    if commits.is_empty() {
        if prev.tests.is_none() {
            prev.tests = Some(base_tests.clone());
        }
    } else {
        apply_legacy_deltas(commits, added_by_sha, tip_modified);
        prev.tests = Some(tip_state);
    }
    base.tests = Some(base_tests);
    since
}

/// Like [`extend`], with optional `tip_tests` freshly extracted at the existing atlas's last
/// commit when upgrading a legacy atlas (built without `base.tests` or target-scoped `Test.id`).
///
/// Legacy tests that match unambiguously get their target-scoped `id` across the migrated test
/// history without fabricating `deps` for earlier commits; observed `deps` from `tip_tests` are
/// recorded only at the legacy tip commit itself. Ambiguous matches are left un-upgraded.
pub fn extend_with_tip_tests(
    data: Atlas,
    prev: Base,
    tip_tests: Option<&[Test]>,
    steps: Vec<Step>,
) -> Atlas {
    let mut out = Append::new(data, prev, tip_tests);
    steps.into_iter().for_each(|s| out.push(s));
    out.finish()
}

/// [`extend_with_tip_tests`] one step at a time: each snapshot becomes its commit's delta when it
/// is pushed, so only the last one is held.
pub struct Append<'t> {
    data: Atlas,
    prev: Base,
    tip_tests: Option<&'t [Test]>,
    /// from the first step on
    run: Option<Run>,
}

struct Run {
    commits: Vec<Commit>,
    last_tests: Option<Vec<Test>>,
    /// each test of the last snapshot: the commit from which it is in every snapshot
    since: HashMap<String, Option<String>>,
}

impl Append<'static> {
    /// [`assemble`]'s start: `base` is the first snapshot.
    pub fn from_base(base: Atlas) -> Self {
        let mut prev = base.base.clone();
        if prev.tests.is_none() {
            prev.tests = Some(base.tests.iter().flatten().map(without_since).collect());
        }
        Self::new(base, prev, None)
    }
}

impl<'t> Append<'t> {
    /// See [`extend_with_tip_tests`].
    pub fn new(data: Atlas, prev: Base, tip_tests: Option<&'t [Test]>) -> Self {
        Self {
            data,
            prev,
            tip_tests,
            run: None,
        }
    }

    pub fn push(&mut self, s: Step) {
        let (data, prev) = (&mut self.data, &mut self.prev);
        let run = self.run.get_or_insert_with(|| {
            let last_tests = data.tests.take();
            let mut commits = data.commits.take().unwrap_or_default();
            let since = previous_tests(
                &mut data.base,
                prev,
                &mut commits,
                last_tests.as_deref().unwrap_or_default(),
                self.tip_tests,
                s.atlas.tests.as_deref(),
            );
            Run {
                commits,
                last_tests,
                since,
            }
        });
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
                .or_insert_with_key(|key| match run.since.get(key) {
                    Some(v) => v.clone(),
                    None => Some(s.commit.sha.clone()),
                });
        }
        run.since = next;
        let mut next_base = s.atlas.base;
        next_base.tests = Some(s.atlas.tests.iter().flatten().map(without_since).collect());
        run.commits.push(Commit {
            sha: s.commit.sha,
            title: s.commit.title,
            pr: s.commit.pr,
            merged_at: s.commit.merged_at,
            files: Some(s.files),
            delta: Some(delta(prev, &next_base)),
        });
        *prev = next_base;
        run.last_tests = s.atlas.tests;
        data.file_hashes = s.atlas.file_hashes;
        data.refs = s.atlas.refs;
        data.compile_config = s.atlas.compile_config;
    }

    /// The data with the steps pushed; unchanged without any.
    pub fn finish(self) -> Atlas {
        let mut data = self.data;
        let Some(run) = self.run else { return data };
        data.tests = run.last_tests.map(|ts| {
            ts.into_iter()
                .map(|mut t| {
                    let k = t.identity_key();
                    t.since = run.since.get(k.as_ref()).cloned().flatten();
                    t
                })
                .collect()
        });
        data.commits = none_if_empty(run.commits);
        data
    }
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
                path: unquote_git_path(path).into_owned(),
                add: a.parse().unwrap_or(0),
                del: d.parse().unwrap_or(0),
            })
        })
        .collect()
}

/// A path as Git writes it in C quotes (`core.quotePath`): `"caf\303\251.cpp"` -> `café.cpp`. A
/// path without the quotes stays as it is.
pub fn unquote_git_path(raw: &str) -> Cow<'_, str> {
    let Some(quoted) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return Cow::Borrowed(raw);
    };
    let mut out = Vec::with_capacity(quoted.len());
    let mut rest = quoted.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        let (byte, used) = match *tail {
            _ if byte != b'\\' => (byte, 0),
            [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', ..] => {
                ((a - b'0') << 6 | (b - b'0') << 3 | (c - b'0'), 3)
            }
            [b'a', ..] => (0x07, 1),
            [b'b', ..] => (0x08, 1),
            [b't', ..] => (b'\t', 1),
            [b'n', ..] => (b'\n', 1),
            [b'v', ..] => (0x0b, 1),
            [b'f', ..] => (0x0c, 1),
            [b'r', ..] => (b'\r', 1),
            [c @ (b'"' | b'\\'), ..] => (c, 1),
            _ => (byte, 0),
        };
        out.push(byte);
        rest = &tail[used..];
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquote_git_path_decodes_octal_utf8_and_escapes() {
        for (raw, want) in [
            (r#""caf\303\251.cpp""#, "café.cpp"),
            (r#""src/\355\225\234\352\270\200.cpp""#, "src/한글.cpp"),
            (r#""a\tb\nc\rd\"e\\f""#, "a\tb\nc\rd\"e\\f"),
            // an escaped backslash does not start an octal escape
            (r#""a\\303""#, r"a\303"),
            (r#""한\011글""#, "한\t글"),
            (r"plain\303.cpp", r"plain\303.cpp"),
            ("\"", "\""),
            ("", ""),
        ] {
            assert_eq!(unquote_git_path(raw), want, "{raw}");
        }
        assert!(matches!(unquote_git_path("src/a.rs"), Cow::Borrowed(_)));
    }

    #[test]
    fn numstat_unquotes_paths() {
        let files = numstat("3\t1\t\"caf\\303\\251.cpp\"\n-\t-\tlogo.png\n");
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["café.cpp", "logo.png"]);
        assert_eq!((files[0].add, files[0].del), (3, 1));
    }
}
