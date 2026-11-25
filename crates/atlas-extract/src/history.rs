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
    FileChange, Function, FunctionDelta,
};
use std::collections::{HashMap, HashSet};

fn none_if_empty<T>(v: Vec<T>) -> Option<Vec<T>> {
    (!v.is_empty()).then_some(v)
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
    Delta {
        functions,
        edges,
        commands,
    }
}

/// One commit after the base: its record and the data extracted at it.
pub struct Step {
    pub commit: BaseCommit,
    pub files: Vec<FileChange>,
    pub atlas: Atlas,
}

/// The base snapshot with the later commits as deltas. Crates are every crate any snapshot uses,
/// in order of first use; tests are the last snapshot's, with `since` set to the commit that
/// added the test.
pub fn assemble(base: Atlas, steps: Vec<Step>) -> Atlas {
    let prev = base.base.clone();
    extend(base, prev, steps)
}

/// `data` with `steps` added after its last commit, whose snapshot is `prev` (see
/// `last_snapshot`). Gives what `assemble` gives for all the steps at once: a test's `since` is
/// the commit from which it is in every snapshot up to the last (`None` when that is the base), so
/// it follows from the last snapshot's tests alone.
pub fn extend(mut data: Atlas, mut prev: Base, steps: Vec<Step>) -> Atlas {
    let mut test_since: HashMap<String, Option<String>> = data
        .tests
        .iter()
        .flatten()
        .map(|t| (t.name.clone(), t.since.clone()))
        .collect();
    let mut last_tests = data.tests.take();
    let mut commits = data.commits.take().unwrap_or_default();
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
            if !next.contains_key(&t.name) {
                let since = match test_since.get(&t.name) {
                    Some(v) => v.clone(),
                    None => Some(s.commit.sha.clone()),
                };
                next.insert(t.name.clone(), since);
            }
        }
        test_since = next;
        commits.push(Commit {
            sha: s.commit.sha.clone(),
            title: s.commit.title.clone(),
            pr: s.commit.pr,
            merged_at: s.commit.merged_at.clone(),
            files: Some(s.files),
            delta: Some(delta(&prev, &s.atlas.base)),
        });
        prev = s.atlas.base;
        last_tests = s.atlas.tests;
    }
    data.tests = last_tests.map(|ts| {
        ts.into_iter()
            .map(|mut t| {
                t.since = test_since.get(&t.name).cloned().flatten();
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
    Base {
        commit,
        functions: s.functions.values().map(|f| (*f).clone()).collect(),
        edges: s.edges.values().flatten().map(|e| (*e).clone()).collect(),
        commands: s.commands.iter().map(|c| (*c).clone()).collect(),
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
