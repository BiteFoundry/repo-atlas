//! Run the integration inputs against the test build, where extraction also compares
//! intermediate summaries, process bodies, test rows and counters with their serial versions.
#[path = "../callable_refs.rs"]
mod callable_refs;
#[path = "../generic.rs"]
mod generic;
#[path = "../process_test.rs"]
mod process_test;
#[path = "../runtime_logger.rs"]
mod runtime_logger;
#[path = "../test_deps.rs"]
mod test_deps;

mod serial_tests;

pub(crate) fn compare_tests(
    input: &crate::test_rows::TestInputs,
    tests: &[atlas_model::schema::Test],
    report: &crate::BuildReport,
    mut serial_report: crate::BuildReport,
) {
    let crate::test_rows::TestInputs {
        ctx,
        out,
        processes,
        prod_non_fn_symbols,
        members,
        skip_doc,
        test_entry_ctxs,
    } = *input;
    let expected = serial_tests::build_tests_serial(
        ctx,
        out,
        processes,
        prod_non_fn_symbols,
        members,
        skip_doc,
        test_entry_ctxs,
        &processes.unresolved_tests,
        &mut serial_report,
    );
    assert_eq!(tests, expected);
    assert_eq!(
        (report.tests_without_entry, report.tests_const_only),
        (
            serial_report.tests_without_entry,
            serial_report.tests_const_only
        )
    );
}
