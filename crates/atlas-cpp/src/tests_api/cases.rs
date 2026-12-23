use super::{Case, Found, Role};
use crate::Targets;
use atlas_model::fx::FxHashSet;
use atlas_model::schema::Test;
use std::collections::BTreeSet;

impl Found {
    fn entries(&self, c: &Case, adj: &[Vec<usize>], ids: &[String]) -> Vec<String> {
        let mut entry = Vec::new();
        if let Some(d) = c.direct {
            entry.push(ids[d].clone());
        } else {
            let mut seen: FxHashSet<usize> = c.starts.iter().copied().collect();
            let mut stack = c.starts.clone();
            let mut found = BTreeSet::new();
            while let Some(f) = stack.pop() {
                for &to in &adj[f] {
                    if !seen.insert(to) {
                        continue;
                    }
                    match self.roles[to] {
                        Role::Graph => {
                            found.insert(to);
                        }
                        Role::TestOnly => stack.push(to),
                        Role::Test => {}
                    }
                }
            }
            entry.extend(found.into_iter().map(|k| ids[k].clone()));
        }
        entry
    }

    /// The tests, with the graph functions each reaches first through code only tests use.
    /// `adj[k]`: the functions `k` calls.
    pub fn tests(&mut self, adj: &[Vec<usize>], ids: &[String], targets: &Targets) -> Vec<Test> {
        let first_calls = |k: usize| self.cases[k].starts.iter().map(|&s| adj[s].len()).sum();
        let entries = atlas_common::par::map(self.cases.len(), first_calls, |k| {
            self.entries(&self.cases[k], adj, ids)
        });
        let mut out = Vec::with_capacity(entries.len());
        for ((c, &t), entry) in (self.cases.iter().zip(&self.crate_of_case)).zip(entries) {
            self.report.tests_without_entry += usize::from(entry.is_empty());
            out.push(Test {
                id: None,
                name: c.name.clone(),
                krate: Some(targets.list[t].name.clone()),
                kind: None,
                framework: Some(c.framework.clone()),
                entry: Some(entry),
                deps: None,
                entry_ctx: None,
                unresolved: None,
                input_files: None,
                since: None,
            });
        }
        out
    }
}
