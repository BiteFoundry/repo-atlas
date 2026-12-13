use super::fixture::{
    ALPHA_LIB, ALPHA_TESTS, BETA_MAIN, BETA_TESTS, at, build_fixture, fn_def, sym,
};
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::Ref;
use atlas_model::schema::{BaseCommit, Repo};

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
            library: None,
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
