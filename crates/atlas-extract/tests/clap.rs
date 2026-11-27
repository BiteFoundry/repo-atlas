//! fixtures/extract-clap: clap derive subcommands are named by their whole path from the top of
//! the command line (BUILD-GUIDE 2.2). `tool` and `toolx` are two `Parser` structs of one binary
//! (argv[0] picks one); enums hang under `#[command(subcommand)]` fields, tuple variants and an
//! `Args` struct, and `ExtraCommand` is flattened under three parents.
use pretty_assertions::assert_eq;

mod clap_input;

fn built() -> (
    Vec<String>,
    atlas_extract::BuildReport,
    atlas_model::schema::Atlas,
) {
    let (index, ws) = clap_input::load();
    let (atlas, report) = clap_input::build(&index, &ws);
    let mut cli: Vec<String> = atlas
        .base
        .commands
        .iter()
        .filter(|c| c.group == "CLI")
        .map(|c| {
            format!(
                "{} -> {} @{}",
                c.id,
                c.root.trim_start_matches("tool::"),
                c.reg
                    .as_deref()
                    .unwrap_or("")
                    .trim_start_matches("crates/tool/src/")
            )
        })
        .collect();
    cli.sort();
    (cli, report, atlas)
}

#[test]
fn every_subcommand_is_named_by_its_whole_path() {
    let (cli, _, atlas) = built();
    assert_eq!(
        cli,
        [
            // `Option<Command>` None arm: uses the Parser's name and `about`
            "tool -> ops::status @cli.rs:191",
            // flattened (`#[command(flatten)] Extra(ExtraCommand)`): no name of its own
            "tool daemon run -> ops::daemon_run @cli.rs:238",
            "tool daemon start -> ops::daemon_start @cli.rs:237",
            "tool log-work -> ops::log_work @cli.rs:231",
            "tool move -> ops::move_item @cli.rs:230",
            // the same arm under `Command::Page`, a parent in another function
            "tool page log-work -> ops::log_work @cli.rs:231",
            "tool page move -> ops::move_item @cli.rs:230",
            "tool page view -> ops::view_page @cli.rs:223",
            "tool preview-file -> ops::preview_file @cli.rs:206",
            // a match inside the arm that picked `Command::Remote`
            "tool remote pull -> ops::pull @cli.rs:203",
            "tool remote push -> ops::push @cli.rs:202",
            // the `SitesCommand` arms are in sites.rs and serve both command lines
            "tool sites add -> sites::add @sites.rs:16",
            "tool sites list -> sites::list @sites.rs:15",
            // no `Parser` holds `PluginCommand`: the binary and the variant name, which collides
            // with `Command::Status`; both are kept
            "tool status #2 -> plugin::plugin_status @plugin.rs:21",
            "tool status -> ops::status @cli.rs:207",
            // `Store(StoreArgs)` with `#[command(subcommand)]` in StoreArgs, `rename_all = "snake_case"`
            "tool store get_item -> ops::get_item @cli.rs:198",
            "tool store put_item -> ops::put_item @cli.rs:195",
            "tool sync -> plugin::plugin_sync @plugin.rs:22",
            // `visible_aliases` do not change the name
            "tool view -> ops::view_item @cli.rs:192",
            // multi-statement `None` arm whose Parser has no `about`: falls back to handler doc
            "tool-tui -> ops::interactive_mode @cli.rs:257",
            "tool-tui check -> ops::status @cli.rs:261",
            "toolx log-work -> ops::log_work @cli.rs:231",
            "toolx move -> ops::move_item @cli.rs:230",
            "toolx sites add -> sites::add @sites.rs:16",
            "toolx sites list -> sites::list @sites.rs:15",
            "toolx view -> ops::view_page @cli.rs:215",
        ]
    );
    let desc = |id: &str| {
        atlas
            .base
            .commands
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.desc.as_deref())
    };
    assert_eq!(desc("tool"), Some("Works on items"));
    assert_eq!(desc("tool-tui"), Some("Runs the interactive mode."));
    // `toolx` has `None => Ok(())` with no workspace calls: skipped, not a command
    assert!(!cli.iter().any(|c| c.starts_with("toolx ->")));
}

#[test]
fn groups_are_not_commands_and_a_collision_is_reported() {
    let (cli, report, atlas) = built();
    // `sites`, `page`, `store`, `remote`, `daemon` hold subcommands; the test module's match runs
    // nothing
    for group in ["sites", "page", "store", "remote", "daemon"] {
        for top in ["tool", "toolx"] {
            let id = format!("{top} {group} ->");
            assert!(!cli.iter().any(|c| c.starts_with(&id)), "{id}");
        }
    }
    assert_eq!(
        report.adapters.inline_handlers,
        [
            "toolx sites remove crates/tool/src/sites.rs:17",
            "tool sites remove crates/tool/src/sites.rs:17",
        ]
    );
    assert_eq!(
        report.adapters.command_collisions,
        ["tool status crates/tool/src/cli.rs:207 crates/tool/src/plugin.rs:21"]
    );
    assert_eq!(report.adapters.subcommands, 26);
    let valid = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(valid.ok(), "{:?}", valid.errors);
}

#[test]
fn optional_test_fixture_binary_is_grouped_as_test_tool() {
    let (_, _, atlas) = built();
    let mut bins: Vec<(&str, &str, &str)> = atlas
        .base
        .commands
        .iter()
        .filter(|c| c.verb == "BIN")
        .map(|c| (c.id.as_str(), c.group.as_str(), c.root.as_str()))
        .collect();
    bins.sort();
    assert_eq!(
        bins,
        [
            (
                "bin:tool",
                "실행 파일",
                "tool::main@crates/tool/src/main.rs"
            ),
            (
                "bin:tool-fixture",
                "시험 도구",
                "tool::main@crates/tool/src/bin/tool-fixture.rs",
            ),
        ]
    );
    // the fixture binary's functions remain in the graph
    assert!(
        atlas
            .base
            .functions
            .iter()
            .any(|f| f.id == "tool::main@crates/tool/src/bin/tool-fixture.rs")
    );
}
