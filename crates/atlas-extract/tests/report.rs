//! End-to-end tests for 15-4 report fields and dev-only / outside-workspace crate handling
//! (N1, N3~N5, reached/reachedRatio). The SCIP index is written here by hand.
use atlas_extract::{ExcludedCrateReason, ReachScope};
use input::run;

#[path = "report/examples.rs"]
mod examples;
#[path = "report/excluded.rs"]
mod excluded;
#[path = "report/input.rs"]
mod input;
#[path = "report/nowhere.rs"]
mod nowhere;

#[test]
fn report_splits_dev_crates_requests_const_tests_derived_calls_and_reach() {
    let (atlas, report) = run(true);

    // N1 + D4: testkit and test-base become Role::TestOnly and leave the graph; tests calling
    // through testkit still reach core_lib::work as their entry function, and report.excludedCrates
    // explains why both crates are absent from the public graph.
    let crates: Vec<&str> = atlas.crates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(crates, ["app", "core-lib", "ext-lib"]);
    assert_eq!(report.workspace_crates, 5);
    assert_eq!(report.graph_crates, 3);
    assert_eq!(
        report.workspace_crates,
        report.graph_crates + report.excluded_crates.len()
    );
    let excluded: Vec<(&str, ExcludedCrateReason, usize, usize, usize)> = report
        .excluded_crates
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.reason,
                c.tests,
                c.tests_with_entry,
                c.test_only_functions,
            )
        })
        .collect();
    assert_eq!(
        excluded,
        [
            ("test-base", ExcludedCrateReason::DevOnly, 0, 0, 1),
            ("testkit", ExcludedCrateReason::DevOnly, 0, 0, 1),
        ]
    );
    let fn_ids: Vec<&str> = atlas.base.functions.iter().map(|f| f.id.as_str()).collect();
    assert!(
        fn_ids
            .iter()
            .all(|id| !id.starts_with("testkit::") && !id.starts_with("test_base::"))
    );
    let via = atlas
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|t| t.name == "tests::via_testkit")
        .expect("via_testkit");
    assert_eq!(
        via.entry.as_deref(),
        Some(&["core_lib::work".to_string()][..])
    );

    // N1: ext-lib stays in the graph, and its 2 unreached functions are counted in outsideWorkspace.
    // Graph has 8 functions: app(4) + core-lib(2) + ext-lib(2).
    // Reached from bin:app: app(4) + core_lib::work(1) = 5. Unreached: unused_core(1) + ext-lib(2) = 3.
    assert_eq!(report.functions, 8);
    assert_eq!(report.reached, 5);
    assert_eq!(report.reached_ratio, 0.625);
    assert_eq!(report.unreached.total, 3);
    assert_eq!(report.unreached.nowhere, 3);
    assert_eq!(report.unreached.outside_workspace, 2);
    assert_eq!(report.unreached.outside_workspace_crates, ["ext-lib"]);
    assert_eq!(
        report.unreached.nowhere_breakdown.scope,
        ReachScope::Complete
    );
    assert_eq!(report.unreached.nowhere_breakdown.test_only, Some(0));
    assert_eq!(report.unreached.nowhere_breakdown.example_only, Some(0));
    assert_eq!(report.unreached.nowhere_breakdown.test_and_example, Some(0));
    assert_eq!(report.unreached.nowhere_breakdown.unreached, Some(3));

    // N3: HTTP client requests split into externalRequests, unknownUrlRequests, unmatchedRequests.
    assert_eq!(
        report.adapters.external_requests,
        ["GET https://api.github.com/repos/a/b (crates/app/src/main.rs:10)"]
    );
    assert_eq!(
        report.adapters.unknown_url_requests,
        ["GET (crates/app/src/main.rs:14)"]
    );
    assert_eq!(
        report.adapters.unmatched_requests,
        ["GET /v1/missing (crates/app/src/main.rs:19)"]
    );

    // N4: 3 tests have empty entry (tests_const_only, tests_static_only, tests_local_only);
    // only the 2 referencing production workspace const/static count in testsConstOnly.
    assert_eq!(report.tests, 5);
    assert_eq!(report.tests_without_entry, 3);
    assert_eq!(report.tests_const_only, 2);

    // N5: 4 noDefinition calls in graph functions:
    // - app::main: Cfg::default() (derived)
    // - core_lib::work: Cfg::default() (derived), Cfg::clone() (derived), Manual::custom() (not derived)
    // unresolvedCalls and unresolvedCallRatio stay unchanged.
    assert_eq!(report.call_sites.no_definition, 4);
    assert_eq!(report.call_sites.no_definition_derived, 3);
    assert_eq!(report.unresolved_calls, 4);
    assert_eq!(report.derived_calls.total, 3);
    // This build uses an external SCIP index. The source diagnosis stays visible
    // alongside the absence of the generated MIR bodies.
    assert_eq!(report.derived_calls.resolved, 0);
    assert_eq!(report.derived_calls.partial, 0);
    assert_eq!(report.derived_calls.unresolved, 3);
    assert_eq!(report.derived_calls.linked, 0);
    assert_eq!(
        report.derived_calls.unresolved_reasons["missing_mir_body"],
        3
    );
    assert_eq!(report.derived_calls.unresolved_sites.len(), 3);
}

#[test]
fn old_workspace_without_dev_deps_keeps_previous_behavior() {
    let (atlas, report) = run(false);
    let crates: Vec<&str> = atlas.crates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        crates,
        ["app", "core-lib", "ext-lib", "test-base", "testkit"]
    );
    assert_eq!(report.unreached.outside_workspace, 0);
    assert!(report.unreached.outside_workspace_crates.is_empty());
    assert_eq!(report.workspace_crates, 5);
    assert_eq!(report.graph_crates, 5);
    assert!(report.excluded_crates.is_empty());
}
