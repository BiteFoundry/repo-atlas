//! fixtures/extract-builder: clap builder subcommands are named by their whole path from the top of
//! the command line (BUILD-GUIDE 2.2). The definition (`Command::new` with `.subcommand`, in place,
//! through a variable or a function that returns the command) and the dispatch (`match
//! m.subcommand()` nested in place or in a function an arm calls, a `match` on what `Some(s)`
//! bound, an `if let … subcommand_matches` chain, a group run through a table) are read together.
use pretty_assertions::assert_eq;

mod builder_input;

fn built() -> (
    Vec<String>,
    atlas_extract::BuildReport,
    atlas_model::schema::Atlas,
) {
    let (index, ws) = builder_input::load();
    let (atlas, report) = builder_input::build(&index, &ws);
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
    let (cli, _, _) = built();
    assert_eq!(
        cli,
        [
            // `db::run`, which the `db` arm calls, matches on what `Some(s)` bound
            "tool db migrate -> ops::migrate @db.rs:23",
            "tool db reset -> ops::reset @db.rs:24",
            // `snapshot` is built by `db::snapshot()` and run by an `if let` chain
            "tool db snapshot create -> ops::snapshot_create @db.rs:33",
            "tool db snapshot restore -> ops::snapshot_restore @db.rs:35",
            "tool init -> ops::init @cli.rs:39",
            // `Command::new("listing").name("list")`
            "tool list -> ops::list @cli.rs:47",
            // a match inside the `remote` arm; the alias `rm` adds nothing
            "tool remote add -> ops::remote_add @cli.rs:41",
            "tool remote remove -> ops::remote_remove @cli.rs:42",
            // the plugin host's command line is also `tool`: both are kept
            "tool status #2 -> plugin::plugin_status @plugin.rs:15",
            "tool status -> ops::status @cli.rs:46",
            "tool sync -> plugin::plugin_sync @plugin.rs:16",
            // no arm calls `user::run` (`cli::HANDLERS`): the command its match is on is the one
            // whose subcommands it picks
            "tool user add -> ops::user_add @user.rs:15",
            "tool user list -> ops::user_list @user.rs:14",
        ]
    );
}

#[test]
fn groups_are_not_commands_and_a_collision_is_reported() {
    let (cli, report, atlas) = built();
    for group in ["remote", "db", "db snapshot", "user"] {
        let id = format!("tool {group} ->");
        assert!(!cli.iter().any(|c| c.starts_with(&id)), "{id}");
    }
    assert_eq!(
        report.adapters.command_collisions,
        ["tool status crates/tool/src/cli.rs:46 crates/tool/src/plugin.rs:15"]
    );
    assert_eq!(report.adapters.inline_handlers, Vec::<String>::new());
    assert_eq!(report.adapters.subcommands, 13);
    // the description is the defined command's `.about`, not another `list`'s
    let desc = |id: &str| {
        atlas
            .base
            .commands
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.desc.clone())
    };
    assert_eq!(desc("tool user list").as_deref(), Some("List the users"));
    assert_eq!(desc("tool list").as_deref(), Some("List the items"));
    assert_eq!(
        desc("tool db snapshot restore").as_deref(),
        Some("Restore a snapshot")
    );
}
