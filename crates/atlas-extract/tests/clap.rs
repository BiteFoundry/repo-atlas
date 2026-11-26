//! fixtures/extract-clap: clap derive subcommands are named by their whole path from the top of
//! the command line (BUILD-GUIDE 2.2). `tool` and `toolx` are two `Parser` structs of one binary
//! (argv[0] picks one); enums hang under `#[command(subcommand)]` fields, tuple variants and an
//! `Args` struct, and `ExtraCommand` is flattened under three parents.
use pretty_assertions::assert_eq;

mod clap_input;

fn built() -> (Vec<String>, atlas_extract::BuildReport) {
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
    (cli, report)
}

#[test]
fn every_subcommand_is_named_by_its_whole_path() {
    let (cli, _) = built();
    assert_eq!(
        cli,
        [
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
            "toolx log-work -> ops::log_work @cli.rs:231",
            "toolx move -> ops::move_item @cli.rs:230",
            "toolx sites add -> sites::add @sites.rs:16",
            "toolx sites list -> sites::list @sites.rs:15",
            "toolx view -> ops::view_page @cli.rs:215",
        ]
    );
}

#[test]
fn groups_are_not_commands_and_a_collision_is_reported() {
    let (cli, report) = built();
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
    assert_eq!(report.adapters.subcommands, 23);
}
