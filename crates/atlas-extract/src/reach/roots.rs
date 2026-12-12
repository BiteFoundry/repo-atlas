use super::{ExampleRoots, NowhereBreakdown, ReachScope};
use crate::{Input, in_test_dir};
use atlas_engine::{NowhereReach, View};
use atlas_model::schema::Atlas;
use std::collections::HashSet;

fn missing_test_targets(input: &Input, skip_doc: &[bool], texts: &[Option<String>]) -> Vec<String> {
    let doc_by_path = super::document_paths(input);
    let ws = input.workspace;

    let mut missing = Vec::new();
    for pkg in &ws.packages {
        for t in pkg
            .targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "test"))
        {
            let doc_opt = doc_by_path.get(t.src_path.as_str()).copied();
            if input.config.excluded(&t.src_path) {
                if !t.optional_feature || doc_opt.is_some() {
                    missing.push(format!("test:{} (atlas.toml exclude로 제외됨)", t.src_path));
                }
                continue;
            }
            match doc_opt {
                None => {
                    if !t.optional_feature {
                        missing.push(format!("test:{} (SCIP 색인에 없음)", t.src_path));
                    }
                }
                Some(di) if skip_doc[di] || texts[di].is_none() => {
                    missing.push(format!("test:{} (소스를 읽지 못함)", t.src_path));
                }
                Some(_) => {}
            }
        }
    }
    missing
}

/// Collects distinct graph function entry IDs from `atlas.tests` and checks whether any active
/// integration test target or out-of-line test module was missing, unreadable, or excluded.
fn collect_test_roots(
    input: &Input,
    atlas: &Atlas,
    skip_doc: &[bool],
    texts: &[Option<String>],
    test_dirs: &[String],
) -> (Option<Vec<String>>, Vec<String>) {
    let ix = input.index;
    let mut missing = missing_test_targets(input, skip_doc, texts);

    for (di, d) in ix.documents.iter().enumerate() {
        if in_test_dir(test_dirs, &d.path) && (skip_doc[di] || texts[di].is_none()) {
            let why = if input.config.excluded(&d.path) {
                "atlas.toml exclude로 제외됨"
            } else {
                "소스를 읽지 못함"
            };
            let msg = format!("test:{} ({why})", d.path);
            if !missing.contains(&msg) {
                missing.push(msg);
            }
        }
    }

    let mut seen: HashSet<&str> = HashSet::new();
    let mut roots: Vec<String> = Vec::new();
    for t in atlas.tests.iter().flatten() {
        let Some(entries) = t.entry.as_deref() else {
            missing.push(format!("test:{} (entry 미기재)", t.name));
            continue;
        };
        for id in entries {
            if seen.insert(id.as_str()) {
                roots.push(id.clone());
            }
        }
    }

    if !missing.is_empty() {
        return (None, missing);
    }
    (Some(roots), missing)
}

/// Computes `NowhereBreakdown` using `atlas_engine::View::nowhere_reach` (backed by
/// `Graph::reached_from`).
pub(crate) fn nowhere_breakdown(
    input: &Input,
    atlas: &Atlas,
    view: &View<'_>,
    skip_doc: &[bool],
    texts: &[Option<String>],
    test_dirs: &[String],
    example_roots: &ExampleRoots,
) -> NowhereBreakdown {
    let (test_roots, mut missing_roots) =
        collect_test_roots(input, atlas, skip_doc, texts, test_dirs);
    for m in &example_roots.missing {
        if !missing_roots.contains(m) {
            missing_roots.push(m.clone());
        }
    }

    let test_root_refs: Option<Vec<&str>> = test_roots
        .as_deref()
        .map(|v| v.iter().map(String::as_str).collect());
    let example_root_refs: Option<Vec<&str>> = example_roots
        .roots
        .as_deref()
        .map(|v| v.iter().map(String::as_str).collect());

    let sorted = |list: Vec<&str>| {
        let mut out: Vec<String> = list.into_iter().map(String::from).collect();
        out.sort();
        out
    };

    match view.nowhere_reach(test_root_refs.as_deref(), example_root_refs.as_deref()) {
        NowhereReach::Complete {
            test_only,
            example_only,
            test_and_example,
            unreached,
        } => {
            let test_only_functions = sorted(test_only);
            let example_only_functions = sorted(example_only);
            let test_and_example_functions = sorted(test_and_example);
            let unreached_functions = sorted(unreached);
            NowhereBreakdown {
                scope: ReachScope::Complete,
                test_roots: test_roots.as_ref().map(Vec::len),
                example_targets: example_roots.example_targets,
                example_roots: example_roots.roots.as_ref().map(Vec::len),
                test_only: Some(test_only_functions.len()),
                example_only: Some(example_only_functions.len()),
                test_and_example: Some(test_and_example_functions.len()),
                unreached: Some(unreached_functions.len()),
                test_only_functions: Some(test_only_functions),
                example_only_functions: Some(example_only_functions),
                test_and_example_functions: Some(test_and_example_functions),
                unreached_functions: Some(unreached_functions),
                missing_roots: Vec::new(),
            }
        }
        NowhereReach::Unknown => NowhereBreakdown {
            scope: ReachScope::Unknown,
            test_roots: test_roots.as_ref().map(Vec::len),
            example_targets: example_roots.example_targets,
            example_roots: example_roots.roots.as_ref().map(Vec::len),
            test_only: None,
            example_only: None,
            test_and_example: None,
            unreached: None,
            test_only_functions: None,
            example_only_functions: None,
            test_and_example_functions: None,
            unreached_functions: None,
            missing_roots,
        },
    }
}
