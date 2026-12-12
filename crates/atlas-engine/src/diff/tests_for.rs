use super::*;

fn dep_priority(kind: TestDepKind) -> u8 {
    match kind {
        TestDepKind::Helper => 0,
        TestDepKind::Const => 1,
        TestDepKind::Type => 2,
    }
}

/// First non-graph dependency whose fingerprint changed between `bt` and `ht`, ordered by
/// directness (`helper` → `const` → `type`) then id.
fn changed_test_dep<'a>(
    bt: &'a Test,
    ht: &'a Test,
    base_dep_hashes: &HashMap<(&'a str, TestDepKind), HashSet<&'a str>>,
) -> Option<(&'a str, TestDepKind)> {
    let h_deps = ht.deps.as_deref()?;
    if h_deps.is_empty() {
        return None;
    }
    let base_map: HashMap<(&str, TestDepKind), &str> = bt
        .deps
        .iter()
        .flatten()
        .map(|d| ((d.id.as_str(), d.kind), d.hash.as_str()))
        .collect();
    let mut best: Option<(&str, TestDepKind)> = None;
    for hd in h_deps {
        let changed = match base_map.get(&(hd.id.as_str(), hd.kind)) {
            Some(&old_hash) => old_hash != hd.hash.as_str(),
            None => base_dep_hashes
                .get(&(hd.id.as_str(), hd.kind))
                .is_some_and(|hashes| !hashes.contains(hd.hash.as_str())),
        };
        if changed
            && best.is_none_or(|(bid, bkind)| {
                (dep_priority(hd.kind), hd.id.as_str()) < (dep_priority(bkind), bid)
            })
        {
            best = Some((hd.id.as_str(), hd.kind));
        }
    }
    best
}

fn entries<'a>(
    t: &'a Test,
    graph: &Graph<'a>,
    snapshot: &Snapshot<'a>,
) -> Vec<(Node, Option<&'a str>)> {
    let mut out = Vec::new();
    for en in t.entry.iter().flatten() {
        if !snapshot.functions.contains_key(en.as_str()) {
            continue;
        }
        let Some(node) = graph.node(en) else { continue };
        let ctxs = t
            .entry_ctx
            .as_deref()
            .and_then(|list| list.iter().find(|ec| ec.entry == *en))
            .map(|ec| ec.ctx.as_slice())
            .filter(|c| !c.is_empty());
        match ctxs {
            Some(list) => {
                for c in list {
                    out.push((node, Some(c.as_str())));
                }
            }
            None => out.push((node, None)),
        }
    }
    out
}

fn coupled_reach<'a>(cmp: &Compared<'_, 'a>) -> HashMap<&'a str, crate::graph::ReachesStates> {
    let (gh, status, groups) = (&cmp.gh, &cmp.status, &cmp.groups[..]);
    // unchanged coupled functions, with every node/state that reaches each
    let mut reaching: HashMap<&str, crate::graph::ReachesStates> = HashMap::new();
    for g in groups {
        for id in &g.functions {
            if !status.contains_key(id.as_str())
                && !reaching.contains_key(id.as_str())
                && let Some(n) = gh.node(id)
            {
                reaching.insert(id.as_str(), gh.reaches_states(n));
            }
        }
    }
    reaching
}

fn dependency_hashes<'a>(base: &Snapshot<'a>) -> HashMap<(&'a str, TestDepKind), HashSet<&'a str>> {
    let mut base_dep_hashes = HashMap::new();
    if let Some(base_tests) = &base.tests {
        for test in base_tests.values() {
            for dep in test.deps.iter().flatten() {
                base_dep_hashes
                    .entry((dep.id.as_str(), dep.kind))
                    .or_insert_with(HashSet::new)
                    .insert(dep.hash.as_str());
            }
        }
    }
    base_dep_hashes
}

impl<'a> Engine<'a> {
    /// The tests whose entry functions reach the change, with the reason, and the skipped rest.
    pub(super) fn select_tests(
        &self,
        cmp: &Compared<'_, 'a>,
        files: &[ChangedFile],
    ) -> (Vec<SelectedTest<'a>>, Vec<SkippedTest<'a>>) {
        let gh = &cmp.gh;
        let (changed, groups) = (&cmp.changed[..], &cmp.groups[..]);
        // tests whose entry functions reach the change. One search against the edges from every
        // changed function gives each entry its nearest change (first in change order on ties),
        // the same answer as a search from each entry.
        let changed_nodes: Vec<(Node, &str)> = changed
            .iter()
            .filter_map(|id| gh.node(id).map(|n| (n, *id)))
            .collect();
        let near = gh.nearest_states(&changed_nodes.iter().map(|&(n, _)| n).collect::<Vec<_>>());
        let reaching = coupled_reach(cmp);
        let base_dep_hashes = dependency_hashes(cmp.b);
        let changed_file_paths: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let base_reach = ((cmp.h.test_coverage.is_some() || cmp.b.test_coverage.is_some())
            && (!changed.is_empty() || !cmp.gone.is_empty()))
        .then(|| {
            let g = Graph::with_ids(cmp.b, &self.ids, |_| false);
            let nodes: Vec<_> = changed
                .iter()
                .chain(&cmp.gone)
                .filter_map(|id| {
                    cmp.b
                        .functions
                        .contains_key(id)
                        .then(|| g.node(id))
                        .flatten()
                        .map(|n| (n, *id))
                })
                .collect();
            let near = g.nearest_states(&nodes.iter().map(|&(n, _)| n).collect::<Vec<_>>());
            (g, nodes, near)
        });
        let selection_reason = |test: &'a Test, before: Option<&'a Test>| {
            let head_entries = entries(test, gh, cmp.h);
            let nearest = head_entries
                .iter()
                .filter_map(|&(node, context)| gh.query_nearest(&near, node, context))
                .min_by_key(|&(hops, _)| hops);
            if let Some((hops, first)) = nearest {
                return Some(Reason::Call {
                    function: changed_nodes[first as usize].1.to_string(),
                    d: hops + 1,
                });
            }
            if let (Some(before), Some((graph, nodes, near))) = (before, &base_reach)
                && let Some((hops, first)) = entries(before, graph, cmp.b)
                    .iter()
                    .filter_map(|&(node, context)| graph.query_nearest(near, node, context))
                    .min_by_key(|&(hops, _)| hops)
            {
                return Some(Reason::Call {
                    function: nodes[first as usize].1.to_string(),
                    d: hops + 1,
                });
            }
            if let Some((id, kind)) =
                before.and_then(|base| changed_test_dep(base, test, &base_dep_hashes))
            {
                return Some(Reason::Dep {
                    id: id.to_string(),
                    kind,
                });
            }
            if let Some(path) = test
                .input_files
                .iter()
                .flatten()
                .chain(
                    before
                        .into_iter()
                        .flat_map(|t| t.input_files.iter().flatten()),
                )
                .find(|path| changed_file_paths.contains(path.as_str()))
            {
                return Some(Reason::InputFile { path: path.clone() });
            }
            groups.iter().find_map(|group| {
                head_entries.iter().find_map(|&(node, context)| {
                    group
                        .functions
                        .iter()
                        .find(|id| {
                            reaching
                                .get(id.as_str())
                                .is_some_and(|states| gh.query_reaches(states, node, context))
                        })
                        .map(|hit| Reason::Data {
                            group: group.id.clone(),
                            function: hit.clone(),
                        })
                })
            })
        };

        self.classify_tests(cmp, selection_reason)
    }

    fn classify_tests(
        &self,
        cmp: &Compared<'_, 'a>,
        selection_reason: impl Fn(&'a Test, Option<&'a Test>) -> Option<Reason>,
    ) -> (Vec<SelectedTest<'a>>, Vec<SkippedTest<'a>>) {
        let (bi, hi) = (cmp.bi, cmp.hi);
        let (mut tests, mut skipped) = (Vec::new(), Vec::new());
        let mut record = |index, test: &'a Test, reason| match reason {
            Some(reason) => tests.push(SelectedTest {
                index,
                record: test,
                id: test.id.clone(),
                name: test.name.clone(),
                reason,
            }),
            None => skipped.push(SkippedTest {
                index,
                record: test,
                id: test.id.clone(),
                name: test.name.clone(),
            }),
        };
        if let (Some(base_tests), Some(head_tests)) = (&cmp.b.tests, &cmp.h.tests) {
            let latest_index: HashMap<Cow<'_, str>, usize> = self
                .atlas
                .tests
                .iter()
                .flatten()
                .enumerate()
                .map(|(i, t)| (t.identity_key(), i))
                .collect();
            for (position, (key, &test)) in head_tests.iter().enumerate() {
                let reason = match base_tests.get(key) {
                    None => Some(Reason::New),
                    Some(before) => selection_reason(test, Some(before)),
                };
                record(
                    latest_index.get(key).copied().unwrap_or(position),
                    test,
                    reason,
                );
            }
        } else {
            for (index, t) in self.tests.iter().enumerate().filter(|(_, t)| t.since <= hi) {
                let reason = if t.since > bi {
                    Some(Reason::New)
                } else {
                    selection_reason(t.test, None)
                };
                record(index, t.test, reason);
            }
        }
        (tests, skipped)
    }
}
