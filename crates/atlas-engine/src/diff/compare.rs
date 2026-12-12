use super::*;

impl<'a> Engine<'a> {
    /// Compares snapshot `base` with snapshot `head` (`base <= head < history().len()`).
    pub fn diff(&self, base: usize, head: usize) -> Diff<'a> {
        assert!(
            base <= head && head < self.history.len(),
            "diff {base}..{head} of {}",
            self.history.len()
        );
        self.diff_snapshots(base, head).0
    }

    /// `diff` plus the two snapshots it compared, for callers that show names or labels.
    pub fn diff_snapshots(
        &self,
        base: usize,
        head: usize,
    ) -> (Diff<'a>, Snapshot<'a>, Snapshot<'a>) {
        assert!(
            base <= head && head < self.history.len(),
            "diff {base}..{head} of {}",
            self.history.len()
        );
        let b = self.history.snapshot(base);
        let mut h = b.clone();
        h.apply_all(&self.atlas.commits()[base..head]);
        let d = self.compare(base, head, &b, &h);
        (d, b, h)
    }

    fn compare(&self, bi: usize, hi: usize, b: &Snapshot<'a>, h: &Snapshot<'a>) -> Diff<'a> {
        let status = changes(b, h);
        let ids_with = |s: Change| {
            status
                .iter()
                .filter(|&(_, &v)| v == s)
                .map(|(k, _)| k.to_string())
                .collect::<Vec<_>>()
        };
        let (added, modified, removed) = (ids_with(Add), ids_with(Mod), ids_with(Del));
        let changed: Vec<&str> = status
            .iter()
            .filter(|&(_, &v)| v != Del)
            .map(|(k, _)| *k)
            .collect();
        let gone: Vec<&str> = status
            .iter()
            .filter(|&(_, &v)| v == Del)
            .map(|(k, _)| *k)
            .collect();

        let (edges_added, edges_removed) = changes::edge_changes(b, h);
        let base_cmds: HashSet<&str> = b.commands.iter().map(|c| c.id.as_str()).collect();
        let commands_added: Vec<String> = h
            .commands
            .iter()
            .filter(|c| !base_cmds.contains(c.id.as_str()))
            .map(|c| c.id.clone())
            .collect();
        let files = self.changed_files(bi, hi);
        let groups = self.coupling_groups(&status);
        let cmp = Compared {
            bi,
            hi,
            b,
            h,
            gh: Graph::with_ids(h, &self.ids, |_| false),
            status,
            changed,
            gone,
            groups,
            base_cmds,
            commands_added,
        };
        let impact = self.impact(&cmp);
        let (tests, skipped) = self.select_tests(&cmp, &files);
        let (rules, verdict, hub_crates) = self.rules_and_verdict(&cmp, &files, &impact);
        let mut diff = Diff {
            base: bi,
            head: hi,
            base_sha: self.history.sha(bi).to_string(),
            head_sha: self.history.sha(hi).to_string(),
            added,
            modified,
            removed,
            edges_added,
            edges_removed,
            commands_added: cmp.commands_added,
            files,
            impact,
            tests,
            skipped,
            rules,
            verdict,
            hub_crates,
        };
        if bi < hi
            && let Some(rule) =
                self.coverage_rule(b, h, hi, diff.files.iter().map(|f| f.path.as_str()))
        {
            diff.apply_coverage(rule, h, self.atlas.repo.lang());
        }
        diff
    }

    /// The files of the commits after `bi` up to `hi`, in commit order.
    fn changed_files(&self, bi: usize, hi: usize) -> Vec<ChangedFile> {
        let mut files = Vec::new();
        for k in bi + 1..=hi {
            let commit = &self.atlas.commits()[k - 1];
            for f in commit.files.iter().flatten() {
                files.push(ChangedFile {
                    path: f.path.clone(),
                    add: f.add,
                    del: f.del,
                    sha: commit.sha.clone(),
                });
            }
        }
        files
    }

    /// The coupling groups that list at least one changed function.
    fn coupling_groups(&self, status: &FxIndexMap<&str, Change>) -> Vec<&'a Coupling> {
        self.couplings()
            .iter()
            .filter(|g| {
                g.functions
                    .iter()
                    .any(|id| status.contains_key(id.as_str()))
            })
            .collect()
    }
}

impl<'a> Diff<'a> {
    fn apply_coverage(&mut self, rule: Rule, h: &Snapshot<'a>, lang: Lang) {
        let Evidence::Coverage {
            binaries, packages, ..
        } = &rule.evidence
        else {
            unreachable!()
        };

        let mut members: HashSet<&str> = packages.iter().map(String::as_str).collect();
        members.extend(self.hub_crates.iter().map(String::as_str));
        if !members.is_empty() {
            loop {
                let before = members.len();
                for package in h.test_coverage.into_iter().flatten() {
                    if package
                        .deps
                        .iter()
                        .flatten()
                        .any(|dep| members.contains(dep.as_str()))
                    {
                        members.insert(&package.name);
                    }
                }
                if before == members.len() {
                    break;
                }
            }
        }
        self.verdict = if rule.level == RuleLevel::Full {
            Verdict::Full
        } else if self.verdict == Verdict::Select {
            Verdict::Widen
        } else {
            self.verdict
        };
        self.skipped.retain(|t| {
            if self.verdict == Verdict::Full
                || t.record
                    .krate
                    .as_deref()
                    .is_some_and(|p| members.contains(p))
                || test_binary(t.record, lang).is_some_and(|b| binaries.contains(&b))
            {
                self.tests.push(SelectedTest {
                    record: t.record,
                    index: t.index,
                    id: t.id.clone(),
                    name: t.name.clone(),
                    reason: Reason::Coverage,
                });
                false
            } else {
                true
            }
        });
        self.rules.push(rule);
    }
}
