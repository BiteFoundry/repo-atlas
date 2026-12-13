use super::fixture::{
    ALPHA_LIB, ALPHA_MAIN, ALPHA_TESTS, BETA_MAIN, BETA_TESTS, build_fixture, call_ref, fn_def, sym,
};
use atlas_common::config::Config;
use atlas_engine::Engine;
use atlas_extract::Input;
use atlas_extract::index::{Document, Index, Info, Kind};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Commit, Delta, FunctionDelta, Repo};
use std::collections::HashMap;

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
            library: None,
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
                test_coverage: None,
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

#[test]
fn unknown_executable() {
    let exe = std::env::var("APP_UNDER_TEST").unwrap();
    std::process::Command::new(exe).status().unwrap();
}
"#;

#[test]
fn process_entries_follow_all_main_branches_regardless_of_argv() {
    let lib_fns = ["parse_flags", "help_text", "print_keys", "run_loop"];
    let test_fns = [
        "run_cli",
        "version_flag_exits_early",
        "help_loop_exits_early",
        "keys_via_helper_exits_early",
        "dynamic_arg_stays_conservative",
        "normal_flag_reaches_loop",
        "unknown_executable",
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
                Target {
                    name: "cli".into(),
                    kind: vec!["test".into()],
                    src_path: "cliapp/tests/cli.rs".into(),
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
            library: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });

    let opaque = atlas
        .tests
        .as_ref()
        .unwrap()
        .iter()
        .find(|t| t.name == "unknown_executable")
        .unwrap();
    assert!(opaque.entry.as_ref().unwrap().is_empty());
    assert_eq!(
        opaque.unresolved.as_deref().unwrap(),
        ["unresolved child-process target"]
    );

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
                test_coverage: None,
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

    let all_tests = vec![
        "dynamic_arg_stays_conservative",
        "help_loop_exits_early",
        "keys_via_helper_exits_early",
        "normal_flag_reaches_loop",
        "unknown_executable",
        "version_flag_exits_early",
    ];
    for f in ["run_loop", "parse_flags", "help_text", "print_keys"] {
        let (selected, impact) = diff_for(&format!("cliapp::{f}"));
        assert_eq!(impact, vec!["bin:app"]);
        assert_eq!(selected, all_tests, "{f}");
    }
}
