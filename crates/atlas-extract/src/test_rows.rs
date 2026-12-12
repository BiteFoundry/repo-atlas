use crate::ctx::{Ctx, Site};
use crate::defs::Role;
use crate::report::BuildReport;
use crate::{process, test_deps};
use atlas_common::par;
use atlas_model::schema::{Test, TestEntryCtx};
use std::collections::{HashMap, HashSet};

pub(super) struct TestInputs<'s, 'a> {
    pub(super) ctx: &'s Ctx<'a>,
    pub(super) out: &'s [Vec<Site>],
    pub(super) processes: &'s process::ProcessResult,
    pub(super) prod_non_fn_symbols: &'s HashSet<&'s str>,
    pub(super) members: &'s HashSet<&'s str>,
    pub(super) skip_doc: &'s [bool],
    pub(super) test_entry_ctxs: &'s HashMap<(usize, usize), Vec<String>>,
}

impl TestInputs<'_, '_> {
    fn entry_context(&self, test: usize, to: usize) -> Option<TestEntryCtx> {
        let ctx = self
            .test_entry_ctxs
            .get(&(test, to))
            .filter(|c| !c.is_empty())?;
        Some(TestEntryCtx {
            entry: self.ctx.ids[to].clone(),
            ctx: ctx.clone(),
        })
    }
}

fn test_ids(ctx: &Ctx) -> Vec<(usize, String)> {
    let defs = ctx.defs;
    let mut test_ids = Vec::new();
    let mut seen_test_ids: HashMap<String, usize> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role != Role::Test {
            continue;
        }
        let mut id = test_deps::test_id(ctx, d);
        let n = seen_test_ids.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            id = format!("{id}#{n}");
        }
        test_ids.push((i, id));
    }
    test_ids
}

/// Builds the test records: what each test reaches through test-only helpers is its entry,
/// alongside compact non-graph dependency fingerprints (`const`/`static`, serde types, helpers)
/// and target-scoped stable test IDs.
pub(super) fn build_tests(input: &TestInputs, report: &mut BuildReport) -> Vec<Test> {
    let TestInputs {
        ctx,
        out,
        members,
        skip_doc,
        ..
    } = *input;
    let defs = ctx.defs;
    let dep_index = test_deps::TestDepIndex::build(ctx, defs, members, skip_doc);

    let test_ids = test_ids(ctx);
    let rows = par::map(
        test_ids.len(),
        |k| out[test_ids[k].0].len(),
        |k| build_row(input, &dep_index, test_ids[k].0),
    );
    #[cfg(test)]
    let serial_report = report.clone();
    let tests: Vec<_> = rows
        .into_iter()
        .zip(test_ids)
        .map(|((mut test, without_entry, const_only), (_, id))| {
            test.id = Some(id);
            report.tests_without_entry += usize::from(without_entry);
            report.tests_const_only += usize::from(const_only);
            test
        })
        .collect();
    #[cfg(test)]
    crate::parity::compare_tests(input, &tests, report, serial_report);
    tests
}

fn build_row(
    input: &TestInputs,
    dep_index: &test_deps::TestDepIndex,
    i: usize,
) -> (Test, bool, bool) {
    let TestInputs {
        ctx,
        out,
        processes,
        prod_non_fn_symbols,
        ..
    } = *input;
    let process_gaps = &processes.unresolved_tests;
    let (ix, defs, ids) = (ctx.ix, ctx.defs, ctx.ids);
    let d = &defs[i];
    // what the test reaches through test-only helpers
    let mut entry_ctx = Vec::new();
    let (mut entry, mut entry_defs, mut helper_defs, mut seen, mut stack) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        HashSet::from([i]),
        vec![i],
    );
    while let Some(f) = stack.pop() {
        for to in out[f].iter().flat_map(|site| processes.entries(i, site)) {
            if !seen.insert(to) {
                continue;
            }
            match defs[to].role {
                Role::Graph => {
                    entry.push(ids[to].clone());
                    entry_defs.push(to);
                    if let Some(context) = input.entry_context(i, to) {
                        entry_ctx.push(context);
                    }
                }
                Role::TestOnly => {
                    helper_defs.push(to);
                    stack.push(to);
                }
                Role::Test => {}
            }
        }
    }
    let without_entry = entry.is_empty();
    let const_only = without_entry
        && seen.iter().any(|&f| {
            let doc = defs[f].doc;
            let range = defs[f].range;
            let refs = &ix.documents[doc].refs;
            let start = refs.partition_point(|r| r.at < range.start);
            refs[start..]
                .iter()
                .take_while(|r| range.contains(r.at))
                .any(|r| prod_non_fn_symbols.contains(&*r.symbol))
        });
    let deps = dep_index.deps_for_test(ctx, defs, &helper_defs, &seen, &entry_defs);
    let mut unresolved = Vec::new();
    if process_gaps.contains(&i) {
        unresolved.push("unresolved child-process target".into());
    }
    let input_files =
        test_deps::test_input_files(ctx, std::iter::once(i).chain(helper_defs), &mut unresolved);
    unresolved.sort_unstable();
    unresolved.dedup();
    let test = Test {
        id: None,
        name: d.sym.crate_path(),
        krate: Some(d.sym.package.clone()),
        kind: Some(if d.integration { "통합" } else { "단위" }.into()),
        framework: None,
        entry: Some(entry),
        deps: Some(deps),
        entry_ctx: (!entry_ctx.is_empty()).then_some(entry_ctx),
        input_files: Some(input_files),
        unresolved: (!unresolved.is_empty()).then_some(unresolved),
        since: None,
    };
    (test, without_entry, const_only)
}
