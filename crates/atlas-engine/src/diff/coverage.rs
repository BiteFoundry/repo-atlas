use super::*;
use atlas_model::schema::TestPackage;

impl<'a> Engine<'a> {
    /// The smallest runnable scopes covering recorded gaps and files with no graph/input owner.
    pub(super) fn coverage_rule<'p>(
        &self,
        before: &Snapshot<'a>,
        after: &Snapshot<'a>,
        hi: usize,
        paths: impl IntoIterator<Item = &'p str>,
    ) -> Option<Rule> {
        let coverage = after.test_coverage;
        let lang = self.atlas.repo.lang();
        let mut scope = Coverage::default();
        let legacy = || self.tests.iter().filter(|t| t.since <= hi).map(|t| t.test);
        let head_tests: Vec<_> = after
            .tests
            .as_ref()
            .map_or_else(|| legacy().collect(), |ts| ts.values().copied().collect());
        for test in &head_tests {
            let prior = before
                .tests
                .as_ref()
                .and_then(|ts| ts.get(&test.identity_key()))
                .copied();
            scope.add_test(test, prior, coverage, lang);
        }
        if let Some(roots) = coverage {
            let base_tests = before.tests.iter().flat_map(|ts| ts.values().copied());
            let mut paths: HashSet<_> = paths.into_iter().collect();
            if !paths.is_empty() {
                for f in before.functions.values().chain(after.functions.values()) {
                    paths.remove(f.file.as_str());
                }
                for t in head_tests.iter().copied().chain(base_tests) {
                    for file in t.input_files.iter().flatten() {
                        paths.remove(file.as_str());
                    }
                }
                for path in paths {
                    scope.add_path(path, roots, before.test_coverage);
                }
            }
        }
        scope.into_rule(coverage, lang)
    }
}

#[derive(Default)]
struct Coverage {
    binaries: BTreeSet<String>,
    packages: BTreeSet<String>,
    gaps: Vec<String>,
    unowned: BTreeSet<String>,
    full: bool,
}

impl Coverage {
    fn add_test(
        &mut self,
        test: &Test,
        prior: Option<&Test>,
        coverage: Option<&[TestPackage]>,
        lang: Lang,
    ) {
        let notes: BTreeSet<_> = test
            .unresolved
            .iter()
            .flatten()
            .chain(
                prior
                    .into_iter()
                    .flat_map(|t| t.unresolved.iter().flatten()),
            )
            .collect();
        let missing = coverage.is_some()
            && (test.entry.is_none()
                || test.deps.is_none()
                || test.input_files.is_none()
                || prior.is_some_and(|old| {
                    old.deps.iter().flatten().any(|dep| {
                        !test
                            .deps
                            .iter()
                            .flatten()
                            .any(|d| d.id == dep.id && d.kind == dep.kind)
                    })
                }));
        if !missing && notes.is_empty() {
            return;
        }
        let id = test.identity_key();
        if missing {
            self.gaps
                .push(format!("{id}: incomplete test dependencies"));
        }
        self.gaps
            .extend(notes.into_iter().map(|note| format!("{id}: {note}")));
        if let Some(binary) = test_binary(test, lang) {
            self.binaries.insert(binary);
        } else if let Some(package) = &test.krate
            && coverage.is_some_and(|pkgs| pkgs.iter().any(|p| p.name == *package))
        {
            self.packages.insert(package.clone());
        } else {
            self.full = true;
        }
    }

    fn add_path(&mut self, path: &str, roots: &[TestPackage], old: Option<&[TestPackage]>) {
        self.unowned.insert(path.to_owned());
        let mut owners = roots
            .iter()
            .chain(old.into_iter().flatten())
            .filter(|p| {
                !p.dir.is_empty()
                    && path
                        .strip_prefix(&p.dir)
                        .is_some_and(|suffix| suffix.starts_with('/'))
            })
            .peekable();
        if owners.peek().is_some() {
            for owner in owners {
                if roots.iter().any(|p| p.name == owner.name) {
                    self.packages.insert(owner.name.clone());
                } else {
                    self.full = true;
                }
            }
        } else if let [root] = roots
            && root.dir.is_empty()
        {
            self.packages.insert(root.name.clone());
        } else {
            self.full = true;
        }
    }

    fn into_rule(self, coverage: Option<&[TestPackage]>, lang: Lang) -> Option<Rule> {
        let Self {
            binaries,
            packages,
            gaps,
            unowned,
            mut full,
        } = self;
        if gaps.is_empty() && unowned.is_empty() {
            return None;
        }
        full |= !packages.is_empty()
            && (lang.is_c_family()
                || coverage.is_some_and(|ps| {
                    ps.iter()
                        .any(|p| p.deps.is_none() && !packages.contains(&p.name))
                }));

        Some(Rule {
            id: RuleId::Coverage,
            level: if full {
                RuleLevel::Full
            } else {
                RuleLevel::Widen
            },
            hit: true,
            evidence: Evidence::Coverage {
                gaps,
                paths: unowned.into_iter().collect(),
                binaries,
                packages,
            },
        })
    }
}
