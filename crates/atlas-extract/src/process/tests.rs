use super::*;
use crate::syntax::parse;

/// What the bodies lowered on demand give is what all of them give.
pub(super) fn assert_same(got: &ProcessResult, all: &ProcessResult) {
    let edges = |r: &ProcessResult| format!("{:?} {:?}", r.test_edges, r.product_edges);
    assert_eq!(edges(got), edges(all));
    assert_eq!(got.exec_sites, all.exec_sites);
    assert_eq!(got.test_dispatch, all.test_dispatch);
    assert_eq!(got.unresolved, all.unresolved);
    assert_eq!(got.unresolved_tests, all.unresolved_tests);
}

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

#[test]
fn text_without_items_keeps_lines_and_columns() {
    let text = "/// 가\nfn a() {\n    x\n} fn b() { fn c() {} } /* 나 */ fn d() {} fn e() {}\nmod m {\n    fn f() {\n        fn g() {}\n    }\n    fn h() {}\n}\n";
    let without = |wanted: &[&str]| {
        let syntax = parse(text).expect("parses");
        let lines: Vec<_> = text.lines().collect();
        let name = |at: Pos| &lines[at.line as usize][at.col as usize..][..1];
        let items = syntax.fn_items.iter();
        let items = items.map(|&(at, range)| (range, wanted.contains(&name(at))));
        let offset = |at: Pos| {
            let before = text.split_inclusive('\n').take(at.line as usize);
            before.map(str::len).sum::<usize>() + at.col as usize
        };
        lower::without_items(text, items.collect(), offset)
    };
    assert_eq!(without(&["a", "b", "d", "e", "f", "h"]), text);
    assert_eq!(
        without(&["b", "e"]),
        "\n\n\n  fn b() { fn c() {} } /* 나 */           fn e() {}\nmod m {\n    \n\n     \n             \n}\n"
    );
    // an item around a wanted one stays, the others in it go
    assert_eq!(
        without(&["g"]),
        "\n\n\n                       /* 나 */                    \nmod m {\n    fn f() {\n        fn g() {}\n    }\n             \n}\n"
    );
    // the places of what stays are the same
    let kept = parse(&without(&["d", "g"])).expect("parses");
    let whole = parse(text).expect("parses");
    assert_eq!(kept.fn_items.len(), 3);
    assert!(kept.fn_items.iter().all(|i| whole.fn_items.contains(i)));
}

#[test]
fn names_of_methods_that_run_are_whole_words() {
    let at = |line, col| Pos { line, col };
    assert_eq!(
        lower::exec_names("가.output().status;\nrespawn(); outputs; spawn"),
        [
            (at(0, 4), "output"),
            (at(0, 13), "status"),
            (at(1, 20), "spawn")
        ]
    );
}
