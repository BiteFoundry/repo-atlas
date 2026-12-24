//! Static + coverage-sidecar test lookup for one or more target function IDs (C7).

use crate::sidecar::{CoverageSidecar, CoverageTestEntry};
use crate::{Graph, Node, View};
use atlas_model::fx::FxHashMap;
use atlas_model::schema::{Atlas, Function, Test};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(crate) enum Start<'a> {
    State(u32),
    Unmaterialized(Node, &'a str),
}

pub(crate) type UnmatCache<'a> = FxHashMap<(Node, &'a str), Vec<u32>>;

/// The tests in effect for `view`: the snapshot's own list when present, else `Atlas.tests`.
fn effective_tests<'a>(atlas: &'a Atlas, view: &'a View<'_>) -> Vec<&'a Test> {
    match &view.snapshot.tests {
        Some(tests) => tests.values().copied().collect(),
        None => atlas.tests.iter().flatten().collect(),
    }
}

/// Reuse the entry index and one-step transitions across ranking and exact counts.
pub struct StaticTestReach<'a> {
    graph: &'a Graph<'a>,
    tests: Vec<&'a Test>,
    contexts: FxHashMap<(usize, Node), Vec<Start<'a>>>,
    unmat_cache: UnmatCache<'a>,
}

impl<'a> StaticTestReach<'a> {
    pub fn new(atlas: &'a Atlas, view: &'a View<'_>) -> Self {
        let graph = &view.graph;
        let tests = effective_tests(atlas, view);
        let mut contexts = FxHashMap::default();
        let mut unmat_cache = UnmatCache::default();
        for (i, test) in tests.iter().enumerate() {
            let Some(records) = &test.entry_ctx else {
                continue;
            };
            let mut index = FxHashMap::default();
            // The first record wins even when its list is empty (unconstrained).
            for ec in records {
                index.entry(ec.entry.as_str()).or_insert(ec.ctx.as_slice());
            }
            for id in test.entry.iter().flatten() {
                if let Some(ctxs) = index.remove(id.as_str())
                    && !ctxs.is_empty()
                    && let Some(node) = graph.node(id)
                {
                    let starts = ctxs
                        .iter()
                        .map(|c| graph.test_start(node, c, &mut unmat_cache));
                    contexts.insert((i, node), starts.collect());
                }
            }
        }
        Self {
            graph,
            tests,
            contexts,
            unmat_cache,
        }
    }

    fn starts(&self, i: usize) -> impl Iterator<Item = Start<'a>> {
        self.tests[i]
            .entry
            .iter()
            .flatten()
            .filter_map(|id| self.graph.node(id))
            .flat_map(move |n| {
                let starts = self.contexts.get(&(i, n));
                starts
                    .is_none()
                    .then_some(Start::State(n))
                    .into_iter()
                    .chain(starts.into_iter().flatten().copied())
            })
    }

    /// Indexed by graph node, excluding non-function targets just like tests_for.
    pub fn functions_reached_by_any_test(&self) -> Vec<bool> {
        let mut reached = vec![0; self.graph.len()];
        self.graph.forward_from_starts(
            (0..self.tests.len()).flat_map(|i| self.starts(i)),
            &self.unmat_cache,
            &mut vec![0; self.graph.state_count()],
            &mut reached,
            1,
        );
        reached
            .into_iter()
            .enumerate()
            .map(|(n, mark)| mark == 1 && self.graph.is_function(n as Node))
            .collect()
    }

    fn count_for(&self, target: Node) -> usize {
        if !self.graph.is_function(target) {
            return 0;
        }
        let near = self.graph.nearest_states(&[target]);
        let mut reach_cache = FxHashMap::default();
        (0..self.tests.len())
            .filter(|&i| {
                self.starts(i).any(|start| match start {
                    Start::State(st) => near.has(st),
                    Start::Unmaterialized(node, ctx) => {
                        *reach_cache.entry((node, ctx)).or_insert_with(|| {
                            #[cfg(test)]
                            tests::PROBES.update(|n| n + 1);
                            node == target
                                || self.unmat_cache[&(node, ctx)]
                                    .iter()
                                    .any(|&st| near.has(st))
                        })
                    }
                })
            })
            .count()
    }

    fn counts_batch(&self, targets: &[Node], proceed: impl FnMut() -> bool) -> Option<Vec<usize>> {
        let sources = (0..self.tests.len()).map(|i| (1, self.starts(i)));
        let mut counts =
            self.graph
                .counts_from_starts(targets, sources, &self.unmat_cache, proceed)?;
        for (&n, count) in targets.iter().zip(&mut counts) {
            if !self.graph.is_function(n) {
                *count = 0;
            }
        }
        Some(counts)
    }

    /// Search from the smaller side, stopping before a search if `proceed` returns false.
    pub fn counts_while(
        &self,
        targets: &[Node],
        mut proceed: impl FnMut() -> bool,
    ) -> Option<Vec<usize>> {
        if targets.len() <= self.tests.len() {
            targets
                .iter()
                .map(|&n| proceed().then(|| self.count_for(n)))
                .collect()
        } else {
            self.counts_batch(targets, proceed)
        }
    }
}

pub fn functions_reached_by_any_test(atlas: &Atlas, view: &View<'_>) -> Vec<bool> {
    StaticTestReach::new(atlas, view).functions_reached_by_any_test()
}

pub fn static_test_count_for(atlas: &Atlas, view: &View<'_>, id: &str) -> usize {
    view.graph
        .node(id)
        .map_or(0, |n| StaticTestReach::new(atlas, view).count_for(n))
}

pub fn static_test_counts_batch(atlas: &Atlas, view: &View<'_>, targets: &[Node]) -> Vec<usize> {
    StaticTestReach::new(atlas, view)
        .counts_batch(targets, || true)
        .unwrap()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestMatch {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub krate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    /// `"static"`, `"coverage"`, `"static+coverage"`, or `"file_map"`: the test is only known to
    /// belong to a target's file, not to run the target.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

impl TestMatch {
    pub fn is_file_map(&self) -> bool {
        self.source == "file_map"
    }
}

/// Why a valid target function has zero covering tests (`tests: 0` 5-way taxonomy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZeroTestsReason {
    None,
    Unmapped,
    NoCoverage,
    OutOfScope,
    MeasuredZero,
}

impl ZeroTestsReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Unmapped => "unmapped",
            Self::NoCoverage => "no_coverage",
            Self::OutOfScope => "out_of_scope",
            Self::MeasuredZero => "measured_zero",
        }
    }
}

/// The first reason that holds for `targets`, which no test reaches.
fn zero_tests_reason(
    atlas: &Atlas,
    view: &View<'_>,
    targets: &[&Function],
    coverage: Option<&CoverageSidecar>,
) -> ZeroTestsReason {
    let in_files = |files: &[String]| targets.iter().any(|f| files.contains(&f.file));
    if let Some(cov) = coverage {
        let zero = |key: &String| cov.measured_zero_symbols.contains(key);
        if (targets.iter()).any(|f| zero(&f.id) || f.symbol.as_ref().is_some_and(zero)) {
            return ZeroTestsReason::MeasuredZero;
        }
    }
    let observed = coverage.map_or(&[][..], |c| &c.observed_files);
    let out_of_scope = if observed.is_empty() {
        (view.snapshot.test_coverage).is_some_and(|packages| {
            !targets
                .iter()
                .any(|f| packages.iter().any(|p| p.name == f.krate))
        })
    } else {
        !in_files(observed)
    };
    if out_of_scope {
        return ZeroTestsReason::OutOfScope;
    }
    if let Some(cov) = coverage {
        return if in_files(&cov.unmapped_files) {
            ZeroTestsReason::Unmapped
        } else if !observed.is_empty() || !cov.tests.is_empty() {
            // observed files that got here hold a target
            ZeroTestsReason::NoCoverage
        } else {
            ZeroTestsReason::None
        };
    }
    let tests = effective_tests(atlas, view);
    let unmapped = |t: &&Test| {
        let entry = t.entry.as_deref().unwrap_or_default();
        entry.is_empty()
            || entry.iter().any(|id| view.graph.node(id).is_none())
            || t.unresolved.as_ref().is_some_and(|u| !u.is_empty())
    };
    if tests.iter().any(unmapped) {
        return ZeroTestsReason::Unmapped;
    }
    let gaps = |f: &&Function| {
        [f.indirect_calls, f.unresolved_calls, f.unindexed_calls]
            .iter()
            .any(|n| n.is_some_and(|n| n > 0))
            || f.partial == Some(true)
    };
    if !tests.is_empty() || targets.iter().any(gaps) {
        ZeroTestsReason::NoCoverage
    } else {
        ZeroTestsReason::None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestsForResult {
    pub tests: Vec<TestMatch>,
    pub static_count: usize,
    pub coverage_count: usize,
    #[serde(default, skip_serializing_if = "crate::sidecar::is_zero_usize")]
    pub file_map_count: usize,
    pub has_coverage_sidecar: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_tests_reason: Option<ZeroTestsReason>,
}

/// Finds tests reaching `targets` statically (via `Atlas.tests` entries + call graph) and/or via
/// an optional `repo-atlas-coverage/1` sidecar: nearest first, then by name, with the tests that are
/// only mapped to a target's file last.
pub fn tests_for(
    atlas: &Atlas,
    view: &View<'_>,
    targets: &[&str],
    coverage: Option<&CoverageSidecar>,
) -> TestsForResult {
    let snap = &view.snapshot;
    let graph = &view.graph;
    let target_nodes: Vec<_> = targets
        .iter()
        .filter_map(|t| graph.node(t).filter(|&n| graph.is_function(n)))
        .collect();
    let near = graph.nearest_states(&target_nodes);
    let mut tests: Vec<TestMatch> = Vec::new();
    for t in effective_tests(atlas, view) {
        // an entry is searched from each context the test enters it in, or unconstrained
        let nearest = t
            .entry
            .iter()
            .flatten()
            .filter_map(|e| {
                let node = graph.node(e)?;
                let ctxs = t
                    .entry_ctx
                    .as_deref()
                    .and_then(|list| list.iter().find(|ec| ec.entry == *e))
                    .map(|ec| ec.ctx.as_slice())
                    .filter(|c| !c.is_empty());
                let hops = match ctxs {
                    Some(list) => list
                        .iter()
                        .filter_map(|c| graph.query_nearest(&near, node, Some(c)))
                        .map(|(h, _)| h)
                        .min()?,
                    None => graph.query_nearest(&near, node, None)?.0,
                };
                Some((hops as usize, e))
            })
            .min();
        if let Some((d, entry)) = nearest {
            tests.push(TestMatch {
                name: t.name.clone(),
                krate: t.krate.clone(),
                framework: t.framework.clone(),
                source: "static".into(),
                distance: Some(d),
                entry: Some(entry.clone()),
            });
        }
    }
    let static_count = tests.len();

    // the sidecar names a function by its atlas ID or by its symbol (USR)
    let mut covering: BTreeMap<&str, &CoverageTestEntry> = BTreeMap::new();
    if let Some(cov) = coverage {
        let by_sym = cov.index_by_symbol();
        for &id in targets {
            let symbol = snap.functions.get(id).and_then(|f| f.symbol.as_deref());
            for key in std::iter::once(id).chain(symbol) {
                for &t in by_sym.get(key).into_iter().flatten() {
                    covering
                        .entry(t.name.as_deref().unwrap_or(&t.id))
                        .or_insert(t);
                }
            }
        }
    }
    let coverage_count = covering.len();
    let target_fns: Vec<&Function> = (targets.iter())
        .filter_map(|&id| snap.functions.get(id).copied())
        .collect();
    for (name, t) in covering {
        let mut is_static = false;
        for m in tests[..static_count].iter_mut().filter(|m| m.name == name) {
            m.source = "static+coverage".into();
            is_static = true;
        }
        if !is_static {
            tests.push(TestMatch {
                name: name.into(),
                krate: None,
                framework: t.kind.clone(),
                source: "coverage".into(),
                distance: None,
                entry: None,
            });
        }
    }
    let mut by_file: BTreeMap<&str, &CoverageTestEntry> = BTreeMap::new();
    for t in coverage.iter().flat_map(|cov| &cov.tests) {
        let name = t.name.as_deref().unwrap_or(&t.id);
        if target_fns.iter().any(|f| t.mapped_files.contains(&f.file))
            && !tests.iter().any(|m| m.name == name)
        {
            by_file.entry(name).or_insert(t);
        }
    }
    let file_map_count = by_file.len();
    tests.extend(by_file.into_iter().map(|(name, t)| TestMatch {
        name: name.into(),
        krate: None,
        framework: t.kind.clone(),
        source: "file_map".into(),
        distance: None,
        entry: None,
    }));
    let rank = |t: &TestMatch| (t.distance.unwrap_or(usize::MAX), t.is_file_map());
    tests.sort_by(|a, b| (rank(a), &a.name).cmp(&(rank(b), &b.name)));
    let zero_tests_reason = (tests.is_empty() && !target_fns.is_empty())
        .then(|| zero_tests_reason(atlas, view, &target_fns, coverage));
    TestsForResult {
        tests,
        static_count,
        coverage_count,
        file_map_count,
        has_coverage_sidecar: coverage.is_some(),
        zero_tests_reason,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;

    thread_local! {
        pub(crate) static BUILDS: Cell<usize> = const { Cell::new(0) };
        pub(super) static PROBES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn e01_2_builds_once_per_pair_and_probes_once_per_pair_per_target() {
        let functions = ["a", "b", "c"].map(|id| json!({
            "id": id, "crate": "t", "name": id, "file": "src/lib.rs", "line": 1, "code": "", "hash": id
        }));
        let tests: Vec<_> = (0..100)
            .map(|i| {
                json!({
                    "name": format!("test{i}"), "entry": ["a"],
                    "entryCtx": [{"entry": "a", "ctx": ["shared"]}]
                })
            })
            .collect();
        let mut rules: Vec<_> = (0..64).map(|i| json!({"to": format!("c{i}")})).collect();
        rules.push(rules[0].clone());
        let mut atlas = Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name":"t"}, "crates": [{"id":"t","name":"t"}],
            "base": {"commit":{"sha":"0"}, "functions": functions, "commands": [],
                "edges": [{"from":"a","to":"b","kind":"call","ctx":rules}]},
            "tests": tests
        }))
        .unwrap();
        let view = crate::Engine::new(&atlas).unwrap().view(0);
        BUILDS.set(0);
        PROBES.set(0);
        let index = StaticTestReach::new(&atlas, &view);
        assert_eq!(index.unmat_cache[&(0, "shared")].len(), 64);
        assert_eq!(index.functions_reached_by_any_test(), [true, true, false]);
        assert_eq!(index.counts_batch(&[1, 2], || true).unwrap(), [100, 0]);
        assert_eq!(index.counts_while(&[1, 2], || true).unwrap(), [100, 0]);
        assert_eq!(BUILDS.get(), 1);
        assert_eq!(PROBES.get(), 2);

        // Empty expansions must be cached too, including misses for every target.
        for test in atlas.tests.iter_mut().flatten() {
            test.entry = Some(vec!["c".into()]);
            test.entry_ctx = Some(vec![atlas_model::schema::TestEntryCtx {
                entry: "c".into(),
                ctx: vec!["one".into(), "two".into()],
            }]);
        }
        let view = crate::Engine::new(&atlas).unwrap().view(0);
        BUILDS.set(0);
        PROBES.set(0);
        let index = StaticTestReach::new(&atlas, &view);
        assert_eq!(index.functions_reached_by_any_test(), [false, false, true]);
        assert_eq!(
            index.counts_batch(&[0, 1, 2], || true).unwrap(),
            [0, 0, 100]
        );
        assert_eq!(index.counts_while(&[0, 1], || true).unwrap(), [0, 0]);
        assert_eq!(BUILDS.get(), 2);
        assert_eq!(PROBES.get(), 4);
    }
}
