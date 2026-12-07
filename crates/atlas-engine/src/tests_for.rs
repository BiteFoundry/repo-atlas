//! Static + coverage-sidecar test lookup for one or more target function IDs (C7).

use crate::View;
use crate::impact::reverse_reach;
use crate::sidecar::{CoverageSidecar, CoverageTestEntry};
use atlas_model::schema::Atlas;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestMatch {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub krate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    /// `"static"`, `"coverage"`, or `"static+coverage"`.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestsForResult {
    pub tests: Vec<TestMatch>,
    pub static_count: usize,
    pub coverage_count: usize,
    pub has_coverage_sidecar: bool,
}

/// Finds tests reaching `targets` statically (via `Atlas.tests` entries + call graph) and/or via
/// an optional `repo-atlas-coverage/1` sidecar: nearest first, then by name.
pub fn tests_for(
    atlas: &Atlas,
    view: &View<'_>,
    targets: &[&str],
    coverage: Option<&CoverageSidecar>,
) -> TestsForResult {
    let snap = &view.snapshot;
    let reach = reverse_reach(snap, targets, |_| true);
    let mut tests: Vec<TestMatch> = Vec::new();
    for t in atlas.tests.as_deref().unwrap_or_default() {
        let nearest = t
            .entry
            .iter()
            .flatten()
            .filter_map(|e| Some((reach.get(e.as_str())?.dist, e)))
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
    tests.sort_by(|a, b| {
        (a.distance.unwrap_or(usize::MAX), &a.name)
            .cmp(&(b.distance.unwrap_or(usize::MAX), &b.name))
    });
    TestsForResult {
        tests,
        static_count,
        coverage_count,
        has_coverage_sidecar: coverage.is_some(),
    }
}
