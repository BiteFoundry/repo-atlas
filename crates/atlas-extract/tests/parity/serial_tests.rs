use crate::{BuildReport, Ctx, Role, Site, process, test_deps};
use atlas_model::schema::{Test, TestEntryCtx};
use std::collections::{HashMap, HashSet};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_tests_serial(
    ctx: &Ctx,
    out: &[Vec<Site>],
    processes: &process::ProcessResult,
    prod_non_fn_symbols: &HashSet<&str>,
    members: &HashSet<&str>,
    skip_doc: &[bool],
    test_entry_ctxs: &HashMap<(usize, usize), Vec<String>>,
    process_gaps: &HashSet<usize>,
    report: &mut BuildReport,
) -> Vec<Test> {
    let (ix, defs, ids) = (ctx.ix, ctx.defs, ctx.ids);
    let dep_index = test_deps::TestDepIndex::build(ctx, defs, members, skip_doc);
    let mut tests = Vec::new();
    let mut seen_test_ids: HashMap<String, usize> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role != Role::Test {
            continue;
        }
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
                        if let Some(ctxs) = test_entry_ctxs.get(&(i, to))
                            && !ctxs.is_empty()
                        {
                            entry_ctx.push(TestEntryCtx {
                                entry: ids[to].clone(),
                                ctx: ctxs.clone(),
                            });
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
        if entry.is_empty() {
            report.tests_without_entry += 1;
            let refs_const_or_type = seen.iter().any(|&f| {
                let doc = defs[f].doc;
                let range = defs[f].range;
                let refs = &ix.documents[doc].refs;
                let start = refs.partition_point(|r| r.at < range.start);
                refs[start..]
                    .iter()
                    .take_while(|r| range.contains(r.at))
                    .any(|r| prod_non_fn_symbols.contains(&*r.symbol))
            });
            if refs_const_or_type {
                report.tests_const_only += 1;
            }
        }
        let mut id = test_deps::test_id(ctx, d);
        let n = seen_test_ids.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            id = format!("{id}#{n}");
        }
        let deps = dep_index.deps_for_test(ctx, defs, &helper_defs, &seen, &entry_defs);
        let mut unresolved = Vec::new();
        if process_gaps.contains(&i) {
            unresolved.push("unresolved child-process target".into());
        }
        let input_files = test_deps::test_input_files(
            ctx,
            std::iter::once(i).chain(helper_defs),
            &mut unresolved,
        );
        unresolved.sort_unstable();
        unresolved.dedup();
        tests.push(Test {
            id: Some(id),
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
        });
    }
    tests
}
