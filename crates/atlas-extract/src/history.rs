//! Commit history: snapshots extracted one per commit, turned into the deltas of
//! docs/DATA-SCHEMA.md 6장. Records are compared whole, so a moved function (same body, new line)
//! is "modified" too; the viewer marks a change only when the hash differs.
use atlas_model::schema::{
    Atlas, Base, BaseCommit, Command, CommandDelta, Commit, Delta, Edge, EdgeDelta, EdgeRef,
    FileChange, Function, FunctionDelta, Test,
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
    let removed: Vec<String> = old
        .functions
        .iter()
        .filter(|f| !new_ids.contains(f.id.as_str()))
        .map(|f| f.id.clone())
        .collect();
    let gone: HashSet<&str> = removed.iter().map(String::as_str).collect();

    let key = |e: &Edge| (e.from.clone(), e.to.clone());
    let old_edges: HashMap<(String, String), &Edge> =
        old.edges.iter().map(|e| (key(e), e)).collect();
    let new_edges: HashMap<(String, String), &Edge> =
        new.edges.iter().map(|e| (key(e), e)).collect();
    // removing a function already drops its edges
    let edges_removed: Vec<EdgeRef> = old
        .edges
        .iter()
        .filter(|e| !gone.contains(e.from.as_str()) && !gone.contains(e.to.as_str()))
        .filter(|e| new_edges.get(&key(e)).is_none_or(|n| *n != *e))
        .map(|e| EdgeRef {
            from: e.from.clone(),
            to: e.to.clone(),
        })
        .collect();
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
    let cmds_removed: Vec<String> = old
        .commands
        .iter()
        .filter(|c| new_cmds.get(c.id.as_str()).is_none_or(|n| *n != *c))
        .map(|c| c.id.clone())
        .collect();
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
    let mut out = base.clone();
    let mut prev = base.base.clone();
    let mut crates = base.crates.clone();
    let mut test_since: HashMap<String, Option<String>> = base
        .tests
        .iter()
        .flatten()
        .map(|t| (t.name.clone(), None))
        .collect();
    let mut last_tests: Option<Vec<Test>> = base.tests.clone();
    let mut commits = Vec::with_capacity(steps.len());
    for s in steps {
        for c in &s.atlas.crates {
            if !crates.iter().any(|k| k.id == c.id) {
                crates.push(c.clone());
            }
        }
        for t in s.atlas.tests.iter().flatten() {
            test_since
                .entry(t.name.clone())
                .or_insert_with(|| Some(s.commit.sha.clone()));
        }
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
    out.crates = crates;
    out.tests = last_tests.map(|ts| {
        ts.into_iter()
            .map(|mut t| {
                t.since = test_since.get(&t.name).cloned().flatten();
                t
            })
            .collect()
    });
    out.commits = none_if_empty(commits);
    out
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
