use super::*;
use crate::syntax::parse;

#[test]
fn scip_symbol_predicates_accept_only_evidenced_symbols() {
    let parsed = |raw: &'static str| ProcessSymbol::parse(raw).unwrap();
    let is_current_exe_sym = |raw| parsed(raw).current_exe();
    let is_command_method_sym = |raw, name: &str| parsed(raw).command_method(name);
    let is_command_stdio_sym = |raw, name: &str| parsed(raw).command_stdio(name);
    let is_command_exec_sym = |raw, name: &str| parsed(raw).command_exec(name);
    let is_wrapper_call_sym = |raw| parsed(raw).wrapper_call();
    let is_passthrough_method_sym = |raw, name: &str| parsed(raw).passthrough_method(name);

    assert!(is_current_exe_sym(
        "rust-analyzer cargo std 1.99.1 env/current_exe()."
    ));
    assert!(!is_current_exe_sym(
        "rust-analyzer cargo fake 0.1.0 env/current_exe()."
    ));

    assert!(is_command_method_sym(
        "rust-analyzer cargo std 1.99.1 process/impl#[Command]new().",
        "new"
    ));
    assert!(is_command_stdio_sym(
        "rust-analyzer cargo std 1.99.1 process/impl#[Command]stdin().",
        "stdin"
    ));
    assert!(!is_command_stdio_sym(
        "rust-analyzer cargo std 1.99.1 process/impl#[Command]arg().",
        "arg"
    ));
    assert!(is_command_exec_sym(
        "rust-analyzer cargo std 1.99.1 process/impl#[Command]spawn().",
        "spawn"
    ));
    assert!(!is_command_method_sym(
        "rust-analyzer cargo fake 0.1.0 process/impl#[Command]new().",
        "new"
    ));
    assert!(!is_command_exec_sym(
        "rust-analyzer cargo std 1.99.1 thread/impl#[Scope]spawn().",
        "spawn"
    ));

    assert!(is_wrapper_call_sym(
        "rust-analyzer cargo core 1.99.1 option/Option#Some#"
    ));
    assert!(!is_wrapper_call_sym(
        "rust-analyzer cargo fake 0.1.0 Option#Some#"
    ));
    assert!(!is_wrapper_call_sym(
        "rust-analyzer cargo core 1.99.1 result/Result#Ok#"
    ));

    assert!(is_passthrough_method_sym(
        "rust-analyzer cargo core 1.99.1 option/impl#[`Option<T>`]filter().",
        "filter"
    ));
    assert!(is_passthrough_method_sym(
        "rust-analyzer cargo anyhow 1.0.104 context/impl#[`Result<T, E>`][`Context<T, E>`]context().",
        "context"
    ));
    assert!(is_passthrough_method_sym(
        "rust-analyzer cargo anyhow 1.0.104 context/impl#[`Result<T, E>`][`Context<T, E>`]with_context().",
        "with_context"
    ));
    assert!(!is_passthrough_method_sym(
        "rust-analyzer cargo anyhow 1.0.104 error/impl#[Error]context().",
        "context"
    ));
    assert!(!is_passthrough_method_sym(
        "rust-analyzer cargo core 1.99.1 clone/Clone#clone().",
        "clone"
    ));
    assert!(!is_passthrough_method_sym(
        "rust-analyzer cargo core 1.99.1 convert/Into#into().",
        "into"
    ));
    assert!(!is_passthrough_method_sym(
        "rust-analyzer cargo fake 0.1.0 impl#[FakeOpt]filter().",
        "filter"
    ));
    assert!(!is_passthrough_method_sym(
        "rust-analyzer cargo fake 0.1.0 Context#context().",
        "context"
    ));
}

#[test]
fn cmd_factory_and_mut_binding_parser() {
    let ok = parse(
        r#"fn f(exe: &std::path::Path) {
            let w = move || {
                let mut c = std::process::Command::new(exe);
                c.arg("worker");
                c
            };
            let _ = w;
        }"#,
    )
    .unwrap();
    assert_eq!(ok.cmd_factories.len(), 1);
    assert_eq!(ok.cmd_factories[0].args, vec!["worker"]);
    assert_eq!(ok.mut_bindings.len(), 1); // only `let mut c` inside factory

    let unknown_leading = parse(
        r#"fn f(exe: &std::path::Path) {
            let w = move || {
                let mut c = std::process::Command::new(exe);
                let _setup = c.arg("other-sub");
                c.arg("worker");
                c
            };
            let _ = w;
        }"#,
    )
    .unwrap();
    assert!(unknown_leading.cmd_factories.is_empty());

    let dynamic_arg = parse(
        r#"fn f(exe: &std::path::Path, x: &str) {
            let w = move || {
                let mut c = std::process::Command::new(exe);
                c.arg(x);
                c
            };
            let _ = w;
        }"#,
    )
    .unwrap();
    assert!(dynamic_arg.cmd_factories.is_empty());

    let spawns_inside = parse(
        r#"fn f(exe: &std::path::Path) {
            let w = move || {
                let mut c = std::process::Command::new(exe);
                c.arg("worker");
                let _ = c.spawn();
                c
            };
            let _ = w;
        }"#,
    )
    .unwrap();
    assert!(spawns_inside.cmd_factories.is_empty());
}
