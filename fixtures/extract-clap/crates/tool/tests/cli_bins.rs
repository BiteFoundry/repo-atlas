#[test]
fn invokes_main_binary() {
    let bin = env!("CARGO_BIN_EXE_tool");
    assert!(!bin.is_empty());
}

#[cfg(feature = "test-fixture")]
#[test]
fn invokes_test_fixture_binary() {
    let bin = env!("CARGO_BIN_EXE_tool-fixture");
    assert!(!bin.is_empty());
}
