//! Child-process test entries via `CARGO_BIN_EXE_<name>` (RCA 5): positive and negative cases,
//! including local variables, helpers, constants, non-executing negative cases, and same-named
//! binaries in different Cargo packages.
use atlas_engine::Engine;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_extract::{Input, config::Config};
use atlas_model::schema::{BaseCommit, Commit, Delta, FunctionDelta, Repo};
use std::collections::HashMap;

const ALPHA_LIB: &str = r#"pub fn parse_args() -> &'static str {
    "ok"
}

pub fn help_msg() -> &'static str {
    "usage: tool"
}
"#;

const ALPHA_MAIN: &str = r#"fn main() {
    let _ = alpha::parse_args();
}
"#;

const BETA_MAIN: &str = r#"fn main() {
    let _ = beta_work();
}

fn beta_work() -> u32 {
    7
}
"#;

const ALPHA_TESTS: &str = r#"use std::process::{Command, Command as ChildProcess};

const BIN_PATH: &str = env!("CARGO_BIN_EXE_tool");

fn bin_helper() -> &'static str {
    env!("CARGO_BIN_EXE_tool")
}

fn make_cmd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tool"))
}

fn run_directly() {
    let _ = Command::new(env!("CARGO_BIN_EXE_tool")).arg("--v").output();
}

fn exec_bin_param(bin: &str) {
    let mut cmd = Command::new(bin);
    cmd.arg("--flag");
    let _ = cmd.status();
}

fn exec_cmd_param(cmd: &mut Command) {
    let _ = cmd.spawn();
}

#[test]
fn inline_output() {
    let _ = ChildProcess::new(env!("CARGO_BIN_EXE_tool"))
        .arg("--version")
        .output();
}

#[test]
fn local_var_and_parent_call() {
    let bin = env!("CARGO_BIN_EXE_tool");
    let expected = alpha::help_msg();
    for flag in ["--help", "-h"] {
        let _ = Command::new(bin).arg(flag).output();
    }
    assert!(!expected.is_empty());
}

#[test]
fn local_cmd_spawn() {
    let mut bin = "alternate";
    if std::env::var_os("USE_TOOL").is_some() {
        bin = env!("CARGO_BIN_EXE_tool");
    }
    let mut cmd = Command::new(bin);
    cmd.arg("run");
    let _ = cmd.spawn();
}

#[test]
fn via_helper_direct() {
    run_directly();
}

#[test]
fn via_helper_bin_return() {
    let _ = Command::new(bin_helper()).status();
}

#[test]
fn via_helper_cmd_return() {
    let _ = make_cmd().arg("--check").output();
}

#[test]
fn via_helper_bin_param() {
    exec_bin_param(env!("CARGO_BIN_EXE_tool"));
}

#[test]
fn via_helper_cmd_param() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tool"));
    exec_cmd_param(&mut c);
}

#[test]
fn via_const_and_assert_macro() {
    assert!(Command::new(BIN_PATH).status().unwrap().success());
}

#[test]
fn neg_env_only() {
    let bin = env!("CARGO_BIN_EXE_tool");
    assert!(!bin.is_empty());
}

#[test]
fn neg_command_constructed_not_executed() {
    let mut replaced = Command::new(env!("CARGO_BIN_EXE_tool"));
    replaced = Command::new("different");
    let _ = replaced.status();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tool"));
    cmd.arg("--help");
    assert_eq!(cmd.get_program(), env!("CARGO_BIN_EXE_tool"));
}

#[test]
fn neg_helper_cmd_not_executed() {
    let mut cmd = make_cmd();
    cmd.arg("--dry");
    assert!(!cmd.get_program().is_empty());
}

#[test]
fn neg_bin_passed_as_arg_to_other_command() {
    let _ = Command::new("echo")
        .arg(env!("CARGO_BIN_EXE_tool"))
        .output();
}
"#;

#[test]
fn declared_process_command_links_both_origins_and_reports_dynamic_binary() {
    const MAIN: &str = r#"fn main() {
    let exe = std::env::current_exe().unwrap();
    let _ = std::process::Command::new(exe).args(["--version"]).status();
    let other = std::env::var_os("OTHER_COMMAND").unwrap();
    let _ = std::process::Command::new(other).status();
}
"#;
    let (mut index, ws) = build_fixture();
    let main = index
        .documents
        .iter_mut()
        .find(|d| d.path == "alpha/src/main.rs")
        .unwrap();
    main.defs = vec![fn_def(MAIN, "alpha", "main")];
    main.refs = [
        ("current_exe()", 0, "env/current_exe()."),
        ("unwrap()", 0, "result/impl#[`Result<T, E>`]unwrap()."),
        ("new(", 0, "process/impl#[Command]new()."),
        ("args(", 0, "process/impl#[Command]args()."),
        ("status()", 0, "process/impl#[Command]status()."),
        ("new(", 1, "process/impl#[Command]new()."),
        ("status()", 1, "process/impl#[Command]status()."),
    ]
    .map(|(needle, n, desc)| Ref {
        at: at(MAIN, needle, n, 0),
        symbol: sym("std", desc).into(),
    })
    .into();
    let config = Config::from_toml(
        r#"[[commands]]
id = "manual-version"
group = "tool"
verb = "VERSION"
label = "tool --version"
root = "alpha::help_msg"
bin = "tool"
argv = ["--version"]
"#,
    )
    .unwrap();
    let read = |p: &str| match p {
        "alpha/src/lib.rs" => Some(ALPHA_LIB.into()),
        "alpha/src/main.rs" => Some(MAIN.into()),
        "alpha/tests/cli.rs" => Some(ALPHA_TESTS.into()),
        "beta/src/main.rs" => Some(BETA_MAIN.into()),
        "beta/tests/cli.rs" => Some(BETA_TESTS.into()),
        _ => None,
    };
    let (atlas, report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &config,
    });
    assert!(atlas.base.edges.iter().any(|e| e.from == "alpha::main"
        && e.to == "alpha::help_msg"
        && e.kind == atlas_model::schema::EdgeKind::Spawn));
    let tests = atlas.tests.unwrap();
    let entry = |name: &str| {
        tests
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .entry
            .as_deref()
            .unwrap()
    };
    assert_eq!(entry("inline_output"), ["alpha::help_msg"]);
    assert_eq!(entry("beta_runs_its_own_tool"), ["beta::main"]);
    assert!(
        report
            .unresolved_process_sites
            .iter()
            .any(|s| s.starts_with("alpha/src/main.rs:5:"))
    );
}

const BETA_TESTS: &str = r#"use std::process::Command;

#[test]
fn beta_runs_its_own_tool() {
    let _ = Command::new(env!("CARGO_BIN_EXE_tool")).output();
}
"#;

fn at(src: &str, needle: &str, n: usize, skip: u32) -> Pos {
    let i = src.match_indices(needle).nth(n).expect(needle).0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> String {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}")
}

fn fn_def(src: &str, pkg: &str, name: &str) -> Def {
    let pat = format!("fn {name}(");
    let from = src.match_indices(&pat).next().expect(name).0;
    // include preceding `#[test]` if right above
    let mut item_start = from;
    if let Some(prev_nl) = src[..from].rfind('\n') {
        let prev_line_start = src[..prev_nl].rfind('\n').map_or(0, |j| j + 1);
        if src[prev_line_start..prev_nl].trim() == "#[test]" {
            item_start = prev_line_start;
        }
    }
    let start_line = src[..item_start].matches('\n').count() as u32;
    let name_pos = at(src, &pat, 0, 3);
    let close = from + src[from..].find("\n}\n").expect("end") + 1;
    let end_line = src[..close].matches('\n').count() as u32;
    Def {
        symbol: sym(pkg, &format!("{name}().")).into(),
        at: name_pos,
        range: Range {
            start: Pos {
                line: start_line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: 1,
            },
        },
    }
}

fn call_ref(src: &str, needle: &str, n: usize, skip: u32, pkg: &str, name: &str) -> Ref {
    Ref {
        symbol: sym(pkg, &format!("{name}().")).into(),
        at: at(src, needle, n, skip),
    }
}

fn build_fixture() -> (Index, Workspace) {
    let alpha_lib_fns = ["parse_args", "help_msg"];
    let alpha_test_fns = [
        "bin_helper",
        "make_cmd",
        "run_directly",
        "exec_bin_param",
        "exec_cmd_param",
        "inline_output",
        "local_var_and_parent_call",
        "local_cmd_spawn",
        "via_helper_direct",
        "via_helper_bin_return",
        "via_helper_cmd_return",
        "via_helper_bin_param",
        "via_helper_cmd_param",
        "via_const_and_assert_macro",
        "neg_env_only",
        "neg_command_constructed_not_executed",
        "neg_helper_cmd_not_executed",
        "neg_bin_passed_as_arg_to_other_command",
    ];

    let mut alpha_main_refs = vec![call_ref(
        ALPHA_MAIN,
        "parse_args()",
        0,
        0,
        "alpha",
        "parse_args",
    )];
    alpha_main_refs.sort_by_key(|r| r.at);

    let mut beta_main_refs = vec![call_ref(
        BETA_MAIN,
        "beta_work()",
        0,
        0,
        "beta",
        "beta_work",
    )];
    beta_main_refs.sort_by_key(|r| r.at);

    let mut alpha_test_refs = vec![
        Ref {
            symbol: sym("std", "process/impl#[Command]new().").into(),
            at: at(ALPHA_TESTS, "ChildProcess::new(", 0, 14),
        },
        call_ref(ALPHA_TESTS, "help_msg()", 0, 0, "alpha", "help_msg"),
        call_ref(
            ALPHA_TESTS,
            "run_directly();",
            0,
            0,
            "alpha",
            "run_directly",
        ),
        call_ref(ALPHA_TESTS, "bin_helper())", 0, 0, "alpha", "bin_helper"),
        call_ref(ALPHA_TESTS, "make_cmd().arg", 0, 0, "alpha", "make_cmd"),
        call_ref(ALPHA_TESTS, "make_cmd();", 0, 0, "alpha", "make_cmd"),
        call_ref(
            ALPHA_TESTS,
            "exec_bin_param(env!",
            0,
            0,
            "alpha",
            "exec_bin_param",
        ),
        call_ref(
            ALPHA_TESTS,
            "exec_cmd_param(&mut",
            0,
            0,
            "alpha",
            "exec_cmd_param",
        ),
        Ref {
            symbol: sym("alpha", "BIN_PATH.").into(),
            at: at(ALPHA_TESTS, "Command::new(BIN_PATH)", 0, 13),
        },
    ];
    alpha_test_refs.sort_by_key(|r| r.at);

    let mut alpha_test_defs: Vec<Def> = alpha_test_fns
        .iter()
        .map(|n| fn_def(ALPHA_TESTS, "alpha", n))
        .collect();
    alpha_test_defs.push(Def {
        symbol: sym("alpha", "BIN_PATH.").into(),
        at: at(ALPHA_TESTS, "const BIN_PATH:", 0, 6),
        range: Range {
            start: at(ALPHA_TESTS, "const BIN_PATH:", 0, 0),
            end: at(ALPHA_TESTS, "const BIN_PATH:", 0, 50),
        },
    });
    alpha_test_defs.sort_by_key(|d| (d.range.start, d.at));

    let documents = vec![
        Document {
            path: "alpha/src/lib.rs".into(),
            defs: alpha_lib_fns
                .iter()
                .map(|n| fn_def(ALPHA_LIB, "alpha", n))
                .collect(),
            refs: Vec::new(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "alpha/src/main.rs".into(),
            defs: vec![fn_def(ALPHA_MAIN, "alpha", "main")],
            refs: alpha_main_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "alpha/tests/cli.rs".into(),
            defs: alpha_test_defs,
            refs: alpha_test_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "beta/src/main.rs".into(),
            defs: vec![
                fn_def(BETA_MAIN, "beta", "main"),
                fn_def(BETA_MAIN, "beta", "beta_work"),
            ],
            refs: beta_main_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "beta/tests/cli.rs".into(),
            defs: vec![fn_def(BETA_TESTS, "beta", "beta_runs_its_own_tool")],
            refs: Vec::new(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
    ];

    let mut symbols = HashMap::new();
    for n in alpha_lib_fns
        .iter()
        .chain(&["main"])
        .chain(alpha_test_fns.iter())
    {
        symbols.insert(
            sym("alpha", &format!("{n}().")).into(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }
    symbols.insert(
        sym("alpha", "BIN_PATH.").into(),
        Info {
            kind: Kind::Constant,
            doc: None,
            sig: Some("const BIN_PATH: &str".into()),
        },
    );
    for n in ["main", "beta_work", "beta_runs_its_own_tool"] {
        symbols.insert(
            sym("beta", &format!("{n}().")).into(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }

    let target = |name: &str, kind: &str, src: &str| Target {
        name: name.into(),
        kind: vec![kind.into()],
        src_path: src.into(),
        optional_feature: false,
        ..Default::default()
    };
    let ws = Workspace {
        packages: vec![
            Package {
                name: "alpha".into(),
                dir: "alpha".into(),
                targets: vec![
                    target("alpha", "lib", "alpha/src/lib.rs"),
                    target("tool", "bin", "alpha/src/main.rs"),
                ],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
            Package {
                name: "beta".into(),
                dir: "beta".into(),
                targets: vec![target("tool", "bin", "beta/src/main.rs")],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                ..Default::default()
            },
        ],
    };
    (Index { documents, symbols }, ws)
}

#[test]
fn cargo_bin_exe_process_entries_positive_negative_and_diff() {
    let (index, ws) = build_fixture();
    let read = |p: &str| {
        Some(
            match p {
                "alpha/src/lib.rs" => ALPHA_LIB,
                "alpha/src/main.rs" => ALPHA_MAIN,
                "alpha/tests/cli.rs" => ALPHA_TESTS,
                "beta/src/main.rs" => BETA_MAIN,
                "beta/tests/cli.rs" => BETA_TESTS,
                _ => return None,
            }
            .to_string(),
        )
    };
    let (atlas, _report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });

    let entry_of = |krate: &str, name: &str| -> Vec<String> {
        let mut e = atlas
            .tests
            .as_ref()
            .expect("tests")
            .iter()
            .find(|t| t.krate.as_deref() == Some(krate) && t.name == name)
            .unwrap_or_else(|| panic!("missing test {krate}::{name}"))
            .entry
            .clone()
            .unwrap_or_default();
        e.sort();
        e
    };

    // Positive cases in package `alpha`: all resolve ONLY to `alpha::main`, never `beta::main`.
    for name in [
        "inline_output",
        "local_cmd_spawn",
        "via_helper_direct",
        "via_helper_bin_return",
        "via_helper_cmd_return",
        "via_helper_bin_param",
        "via_helper_cmd_param",
        "via_const_and_assert_macro",
    ] {
        assert_eq!(entry_of("alpha", name), vec!["alpha::main"], "test {name}");
    }
    // Parent direct calls are preserved alongside the spawned binary entry.
    assert_eq!(
        entry_of("alpha", "local_var_and_parent_call"),
        vec!["alpha::help_msg", "alpha::main"]
    );

    // Same-named binary `tool` in `beta` resolves ONLY to `beta::main`, never `alpha::main`.
    assert_eq!(
        entry_of("beta", "beta_runs_its_own_tool"),
        vec!["beta::main"]
    );

    // Negative cases: env-only, unexecuted Command, unexecuted helper Command, or bin as arg to another command.
    for name in [
        "neg_env_only",
        "neg_command_constructed_not_executed",
        "neg_helper_cmd_not_executed",
        "neg_bin_passed_as_arg_to_other_command",
    ] {
        assert!(
            entry_of("alpha", name).is_empty(),
            "negative test {name} unexpectedly had entries: {:?}",
            entry_of("alpha", name)
        );
    }

    // Product edges are untouched (no edges from test functions).
    assert!(
        atlas
            .base
            .edges
            .iter()
            .all(|e| !e.from.contains("inline_output") && !e.from.contains("run_directly"))
    );

    // Verify `atlas_engine::diff` selects all 9 positive alpha tests when either `alpha::main` or
    // `alpha::parse_args` changes, and selects neither beta's test nor any negative test.
    for target_fn in ["alpha::main", "alpha::parse_args"] {
        let mut modified_atlas = atlas.clone();
        let mut f = modified_atlas
            .base
            .functions
            .iter()
            .find(|f| f.id == target_fn)
            .expect(target_fn)
            .clone();
        f.code = f.code.replace('}', "    let _ = 1;\n}");
        let old_hash = f.hash.clone();
        f.hash = atlas_model::hash::body_hash(&f.code);
        assert_ne!(f.hash, old_hash, "synthetic edit must change body hash");
        modified_atlas.commits = Some(vec![Commit {
            sha: "1111111".into(),
            title: Some(format!("change {target_fn}")),
            pr: None,
            merged_at: None,
            files: None,
            delta: Some(Delta {
                functions: Some(FunctionDelta {
                    added: None,
                    modified: Some(vec![f]),
                    removed: None,
                }),
                edges: None,
                commands: None,
                tests: None,
            }),
        }]);
        let engine = Engine::new(&modified_atlas).expect("engine");
        let diff = engine.diff(0, 1);
        let mut selected: Vec<&str> = diff.tests.iter().map(|t| t.name.as_str()).collect();
        selected.sort();
        assert_eq!(
            selected,
            vec![
                "inline_output",
                "local_cmd_spawn",
                "local_var_and_parent_call",
                "via_const_and_assert_macro",
                "via_helper_bin_param",
                "via_helper_bin_return",
                "via_helper_cmd_param",
                "via_helper_cmd_return",
                "via_helper_direct",
            ],
            "diff for {target_fn}"
        );
    }
}

const GUARD_CLI_LIB: &str = r#"#[derive(Default)]
pub struct ParsedArgs {
    pub show_version: bool,
    pub show_help: bool,
    pub show_keys: bool,
    pub mode: Option<String>,
}

pub fn parse_flags(args: &[String]) -> Result<ParsedArgs, String> {
    if args.iter().any(|a| a == "--version" || a == "-V") {
        return Ok(ParsedArgs { show_version: true, ..Default::default() });
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(ParsedArgs { show_help: true, ..Default::default() });
    }
    let mut out = ParsedArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--keys" => out.show_keys = true,
            "--mode" => {
                i += 1;
                if i >= args.len() {
                    return Err("missing mode".into());
                }
                out.mode = Some(args[i].clone());
            }
            other => return Err(format!("unknown flag: {other}")),
        }
        i += 1;
    }
    Ok(out)
}

pub fn help_text() -> &'static str {
    "usage: app [--version|--help|--keys]"
}

pub fn print_keys() -> &'static str {
    "keys: a, b, c"
}

pub fn run_loop() -> u32 {
    42
}
"#;

const GUARD_CLI_MAIN: &str = r#"fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let parsed = match cliapp::parse_flags(&raw) {
        Ok(p) => p,
        Err(_) => std::process::exit(1),
    };
    if parsed.show_version {
        println!("1.0.0");
        return;
    }
    if parsed.show_help {
        println!("{}", cliapp::help_text());
        return;
    }
    if parsed.show_keys {
        println!("{}", cliapp::print_keys());
        return;
    }
    let _ = cliapp::run_loop();
}
"#;

const GUARD_CLI_TESTS: &str = r#"use std::process::Command;

fn run_cli(args: &[&str]) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_app"));
    cmd.args(args);
    let _ = cmd.output();
}

#[test]
fn version_flag_exits_early() {
    let _ = Command::new(env!("CARGO_BIN_EXE_app"))
        .arg("--version")
        .output();
}

#[test]
fn help_loop_exits_early() {
    for flag in ["--help", "-h"] {
        let _ = Command::new(env!("CARGO_BIN_EXE_app")).arg(flag).output();
    }
}

#[test]
fn keys_via_helper_exits_early() {
    run_cli(&["--keys"]);
}

#[test]
fn dynamic_arg_stays_conservative() {
    let flag = std::env::var("TEST_FLAG").unwrap_or_default();
    let _ = Command::new(env!("CARGO_BIN_EXE_app")).arg(flag).output();
}

#[test]
fn normal_flag_reaches_loop() {
    run_cli(&["--mode", "fast"]);
}
"#;

#[test]
fn cli_argv_early_return_guard_filters_flag_tests_and_keeps_unknown_conservative() {
    let lib_fns = ["parse_flags", "help_text", "print_keys", "run_loop"];
    let test_fns = [
        "run_cli",
        "version_flag_exits_early",
        "help_loop_exits_early",
        "keys_via_helper_exits_early",
        "dynamic_arg_stays_conservative",
        "normal_flag_reaches_loop",
    ];
    let mut main_refs = vec![
        call_ref(
            GUARD_CLI_MAIN,
            "parse_flags(",
            0,
            0,
            "cliapp",
            "parse_flags",
        ),
        call_ref(GUARD_CLI_MAIN, "help_text()", 0, 0, "cliapp", "help_text"),
        call_ref(GUARD_CLI_MAIN, "print_keys()", 0, 0, "cliapp", "print_keys"),
        call_ref(GUARD_CLI_MAIN, "run_loop()", 0, 0, "cliapp", "run_loop"),
    ];
    main_refs.sort_by_key(|r| r.at);
    let mut test_refs = vec![
        call_ref(
            GUARD_CLI_TESTS,
            "run_cli(&[\"--keys\"])",
            0,
            0,
            "cliapp",
            "run_cli",
        ),
        call_ref(
            GUARD_CLI_TESTS,
            "run_cli(&[\"--mode\"",
            0,
            0,
            "cliapp",
            "run_cli",
        ),
    ];
    test_refs.sort_by_key(|r| r.at);

    let documents = vec![
        Document {
            path: "cliapp/src/lib.rs".into(),
            defs: lib_fns
                .iter()
                .map(|n| fn_def(GUARD_CLI_LIB, "cliapp", n))
                .collect(),
            refs: Vec::new(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "cliapp/src/main.rs".into(),
            defs: vec![fn_def(GUARD_CLI_MAIN, "cliapp", "main")],
            refs: main_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "cliapp/tests/cli.rs".into(),
            defs: test_fns
                .iter()
                .map(|n| fn_def(GUARD_CLI_TESTS, "cliapp", n))
                .collect(),
            refs: test_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
    ];
    let mut symbols = HashMap::new();
    for n in lib_fns.iter().chain(&["main"]).chain(test_fns.iter()) {
        symbols.insert(
            sym("cliapp", &format!("{n}().")).into(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }
    let ws = Workspace {
        packages: vec![Package {
            name: "cliapp".into(),
            dir: "cliapp".into(),
            targets: vec![
                Target {
                    name: "cliapp".into(),
                    kind: vec!["lib".into()],
                    src_path: "cliapp/src/lib.rs".into(),
                    optional_feature: false,
                    ..Default::default()
                },
                Target {
                    name: "app".into(),
                    kind: vec!["bin".into()],
                    src_path: "cliapp/src/main.rs".into(),
                    optional_feature: false,
                    ..Default::default()
                },
            ],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    let read = |p: &str| {
        Some(
            match p {
                "cliapp/src/lib.rs" => GUARD_CLI_LIB,
                "cliapp/src/main.rs" => GUARD_CLI_MAIN,
                "cliapp/tests/cli.rs" => GUARD_CLI_TESTS,
                _ => return None,
            }
            .to_string(),
        )
    };
    let (atlas, _) = atlas_extract::extract(&Input {
        index: &Index { documents, symbols },
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "cliapp-demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });

    // Validate JSON and packed round-trip.
    let json = serde_json::to_string(&atlas).expect("serialize");
    let val: serde_json::Value = serde_json::from_str(&json).expect("value");
    let vrep = atlas_model::validate(&val);
    assert!(vrep.ok(), "validate failed: {:?}", vrep.errors);
    let (blob, code) = atlas_model::packed::encode(&atlas);
    let decoded = atlas_model::packed::decode_with_code(&blob, &code).expect("decode");

    let diff_for = |target_fn: &str| -> (Vec<String>, Vec<String>) {
        let mut modified = decoded.clone();
        let mut f = modified
            .base
            .functions
            .iter()
            .find(|f| f.id == target_fn)
            .expect(target_fn)
            .clone();
        f.code = format!("fn {}() {{ let _ = 99; }}", f.name);
        f.hash = atlas_model::hash::body_hash(&f.code);
        modified.commits = Some(vec![Commit {
            sha: "1111111".into(),
            title: Some(format!("modify {target_fn}")),
            pr: None,
            merged_at: None,
            files: None,
            delta: Some(Delta {
                tests: None,
                functions: Some(FunctionDelta {
                    added: None,
                    modified: Some(vec![f]),
                    removed: None,
                }),
                edges: None,
                commands: None,
            }),
        }]);
        let eng = Engine::new(&modified).expect("engine");
        let d = eng.diff(0, 1);
        let mut tests: Vec<String> = d.tests.into_iter().map(|t| t.name).collect();
        tests.sort();
        let impact: Vec<String> = d.impact.into_iter().map(|i| i.command).collect();
        (tests, impact)
    };

    // Post-guard `run_loop`: all 3 early-exit flag tests are skipped; dynamic and normal flag
    // tests remain conservatively selected; `bin:app` impact is preserved.
    let (sel_loop, imp_loop) = diff_for("cliapp::run_loop");
    assert_eq!(imp_loop, vec!["bin:app"]);
    assert_eq!(
        sel_loop,
        vec!["dynamic_arg_stays_conservative", "normal_flag_reaches_loop"]
    );

    // Pre-guard `parse_flags`: ALL 5 tests selected (including `--version`).
    let (sel_parse, _) = diff_for("cliapp::parse_flags");
    assert_eq!(
        sel_parse,
        vec![
            "dynamic_arg_stays_conservative",
            "help_loop_exits_early",
            "keys_via_helper_exits_early",
            "normal_flag_reaches_loop",
            "version_flag_exits_early",
        ]
    );

    // Guarded `help_text`: `--help` loop + conservative fallback tests selected; `--version` & `--keys` skipped.
    let (sel_help, _) = diff_for("cliapp::help_text");
    assert_eq!(
        sel_help,
        vec![
            "dynamic_arg_stays_conservative",
            "help_loop_exits_early",
            "normal_flag_reaches_loop",
        ]
    );

    // Guarded `print_keys`: `--keys` helper + conservative fallback tests selected; `--version` & `--help` skipped.
    let (sel_keys, _) = diff_for("cliapp::print_keys");
    assert_eq!(
        sel_keys,
        vec![
            "dynamic_arg_stays_conservative",
            "keys_via_helper_exits_early",
            "normal_flag_reaches_loop",
        ]
    );
}
