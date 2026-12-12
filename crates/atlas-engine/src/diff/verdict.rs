use super::*;

impl<'a> Engine<'a> {
    fn needs_coverage(&self) -> bool {
        let has_gap = |test: &Test| test.unresolved.is_some();
        self.atlas.base.test_coverage.is_some()
            || self.atlas.base.tests.iter().flatten().any(has_gap)
            || self.atlas.tests.iter().flatten().any(has_gap)
            || self
                .atlas
                .commits()
                .iter()
                .filter_map(|c| c.delta.as_ref())
                .any(|d| {
                    d.test_coverage.is_some()
                        || d.tests.iter().any(|t| {
                            t.added
                                .iter()
                                .flatten()
                                .chain(t.modified.iter().flatten())
                                .any(has_gap)
                        })
                })
    }

    /// Each commit's verdict against the commit before it (index 0, the base, has none).
    /// Replay coverage data when present. Impact paths and test reachability are unnecessary.
    pub fn verdicts(&self) -> Vec<Option<Verdict>> {
        let mut fns: HashMap<&'a str, &'a Function> = self
            .atlas
            .base
            .functions
            .iter()
            .map(|f| (f.id.as_str(), f))
            .collect();
        let mut snapshot = self.needs_coverage().then(|| self.history.snapshot(0));
        if let Some(s) = &mut snapshot {
            s.edges.clear();
            s.commands.clear();
        }
        let mut out = vec![None];
        for (i, c) in self.atlas.commits().iter().enumerate() {
            let fx = c.delta.as_ref().and_then(|d| d.functions.as_ref());
            // changed ids, with the record that tells whether each is a hub (head, else base)
            let mut changed: Vec<(&'a str, &'a Function)> = Vec::new();
            for f in fx
                .into_iter()
                .flat_map(|x| x.added.iter().flatten().chain(x.modified.iter().flatten()))
            {
                if fns.get(f.id.as_str()).is_none_or(|old| old.hash != f.hash) {
                    changed.push((f.id.as_str(), f));
                }
                fns.insert(f.id.as_str(), f);
            }
            for id in fx.into_iter().flat_map(|x| x.removed.iter().flatten()) {
                if let Some(old) = fns.remove(id.as_str()) {
                    changed.push((id.as_str(), old));
                }
            }
            let deps = c
                .files
                .iter()
                .flatten()
                .any(|f| self.full_run.iter().any(|r| r.is_match(&f.path)));
            let coupled = self.couplings().iter().any(|g| {
                g.functions
                    .iter()
                    .any(|id| changed.iter().any(|(x, _)| x == id))
            });
            let hub = changed.iter().any(|(_, f)| f.hub.is_some());
            let coverage = snapshot.as_mut().and_then(|s| {
                let before = s.clone();
                s.apply(c);
                s.edges.clear();
                s.commands.clear();
                self.coverage_rule(
                    &before,
                    s,
                    i + 1,
                    c.files.iter().flatten().map(|f| f.path.as_str()),
                )
            });
            let level = coverage.map(|r| r.level);
            out.push(Some(if deps || level == Some(RuleLevel::Full) {
                Verdict::Full
            } else if coupled || hub || level == Some(RuleLevel::Widen) {
                Verdict::Widen
            } else {
                Verdict::Select
            }));
        }
        out
    }

    /// The rules that hit, the verdict they give, and the crates of the changed hubs.
    pub(super) fn rules_and_verdict(
        &self,
        cmp: &Compared<'_, 'a>,
        files: &[ChangedFile],
        impact: &[Impact<'a>],
    ) -> (Vec<Rule>, Verdict, Vec<String>) {
        let (b, h, status, groups) = (cmp.b, cmp.h, &cmp.status, &cmp.groups[..]);
        let deps: Vec<String> = files
            .iter()
            .filter(|f| self.full_run.iter().any(|r| r.is_match(&f.path)))
            .map(|f| f.path.clone())
            .collect();
        let changed_fn = |id: &str| h.functions.get(id).or_else(|| b.functions.get(id));
        let hubs: Vec<String> = status
            .keys()
            .filter(|id| changed_fn(id).is_some_and(|f| f.hub.is_some()))
            .map(|id| id.to_string())
            .collect();
        let mut hub_crates: Vec<String> = Vec::new();
        for id in &hubs {
            let krate = changed_fn(id).map(|f| f.krate.as_str()).unwrap_or_default();
            let name = self
                .crate_names
                .get(krate)
                .copied()
                .unwrap_or(krate)
                .to_string();
            if !hub_crates.contains(&name) {
                hub_crates.push(name);
            }
        }
        let dyn_path = impact
            .iter()
            .any(|x| x.edges.iter().any(|e| e.kind == EdgeKind::Dyn));
        let rules = vec![
            Rule {
                id: RuleId::Deps,
                level: RuleLevel::Full,
                hit: !deps.is_empty(),
                evidence: Evidence::Deps { paths: deps },
            },
            Rule {
                id: RuleId::Coupling,
                level: RuleLevel::Widen,
                hit: !groups.is_empty(),
                evidence: Evidence::Coupling {
                    groups: groups.iter().map(|g| g.id.clone()).collect(),
                },
            },
            Rule {
                id: RuleId::Hub,
                level: RuleLevel::Widen,
                hit: !hubs.is_empty(),
                evidence: Evidence::Hub {
                    functions: hubs,
                    crates: hub_crates.clone(),
                },
            },
            Rule {
                id: RuleId::Dyn,
                level: RuleLevel::Info,
                hit: dyn_path,
                evidence: Evidence::Dyn,
            },
        ];
        let any = |level| rules.iter().any(|r| r.hit && r.level == level);
        let verdict = if any(RuleLevel::Full) {
            Verdict::Full
        } else if any(RuleLevel::Widen) {
            Verdict::Widen
        } else {
            Verdict::Select
        };
        (rules, verdict, hub_crates)
    }
}
