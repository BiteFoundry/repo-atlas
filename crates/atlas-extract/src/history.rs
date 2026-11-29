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

    let key = |e: &Edge| (e.from.clone(), e.to.clone());
    let old_edges: HashMap<(String, String), &Edge> =
        old.edges.iter().map(|e| (key(e), e)).collect();
    let new_edges: HashMap<(String, String), &Edge> =
        new.edges.iter().map(|e| (key(e), e)).collect();
    // removing a function already drops its edges
    let mut edges_removed: Vec<EdgeRef> = old
        .edges
        .iter()
        .filter(|e| !gone.contains(e.from.as_str()) && !gone.contains(e.to.as_str()))
        .filter(|e| new_edges.get(&key(e)).is_none_or(|n| *n != *e))
        .map(|e| EdgeRef {
            from: e.from.clone(),
            to: e.to.clone(),
        })
        .collect();
    edges_removed.sort_unstable_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    let edges_added: Vec<Edge> = new
        .edges
        .iter()
        .filter(|e| old_edges.get(&key(e)).is_none_or(|o| *o != *e))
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

/// `data` with `steps` added after its last commit, whose snapshot is `prev` (see
/// `last_snapshot`). Gives what `assemble` gives for all the steps at once: `base.tests` and
/// `delta.tests` record per-commit test additions, modifications and removals by stable test
/// identity, and top-level `tests[].since` is the commit from which each test identity is in
/// every snapshot up to the last (`None` when that is the base).
pub fn extend(mut data: Atlas, mut prev: Base, steps: Vec<Step>) -> Atlas {
    if steps.is_empty() {
        return data;
    }
    let mut test_since: HashMap<String, Option<String>> = data
        .tests
        .iter()
        .flatten()
        .map(|t| (t.identity_key().into_owned(), t.since.clone()))
        .collect();
    let mut last_tests = data.tests.take();
    let mut commits = data.commits.take().unwrap_or_default();
    if data.base.tests.is_none() {
        if commits.is_empty() {
            let base_tests: Vec<Test> = last_tests.iter().flatten().map(without_since).collect();
            data.base.tests = Some(base_tests.clone());
            if prev.tests.is_none() {
                prev.tests = Some(base_tests);
            }
        } else {
            // Legacy atlas without commit-scoped test history: preserve its recorded base/since
            // split so newly appended commits carry accurate test deltas without changing prior
            // commit ranges.
            let mut base_tests = Vec::new();
            let mut added_by_sha: HashMap<String, Vec<Test>> = HashMap::new();
            for t in last_tests.iter().flatten() {
                match &t.since {
                    Some(sha) => added_by_sha
                        .entry(sha.clone())
                        .or_default()
                        .push(without_since(t)),
                    None => base_tests.push(without_since(t)),
                }
            }
            data.base.tests = Some(base_tests);
            for c in &mut commits {
                if let Some(added) = added_by_sha.remove(&c.sha) {
                    let d = c.delta.get_or_insert(Delta {
                        functions: None,
                        edges: None,
                        commands: None,
                        tests: None,
                    });
                    d.tests = Some(TestDelta {
                        added: none_if_empty(added),
                        modified: None,
                        removed: None,
                    });
                }
            }
            if prev.tests.is_none() {
                prev.tests = Some(last_tests.iter().flatten().map(without_since).collect());
            }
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
