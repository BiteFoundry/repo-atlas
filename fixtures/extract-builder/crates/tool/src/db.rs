//! `db`: its command and its dispatch, a match on what the `Some` arm bound and an `if let` chain.
use crate::ops;
use clap_shim::{ArgMatches, Command};

pub fn command() -> Command {
    Command::new("db")
        .about("Database tasks")
        .subcommand(Command::new("migrate").about("Run the migrations"))
        .subcommand(Command::new("reset").about("Drop and create the database"))
        .subcommand(snapshot())
}

fn snapshot() -> Command {
    Command::new("snapshot")
        .about("Database snapshots")
        .subcommand(Command::new("create").about("Take a snapshot"))
        .subcommand(Command::new("restore").about("Restore a snapshot"))
}

pub fn run(m: &ArgMatches) -> Result<(), String> {
    match m.subcommand() {
        Some(s) => match s {
            ("migrate", m) => ops::migrate(m),
            ("reset", _) => ops::reset(),
            ("snapshot", m) => snapshot_run(m),
            _ => Err("db: unknown".into()),
        },
        None => Err("db: which one?".into()),
    }
}

fn snapshot_run(m: &ArgMatches) -> Result<(), String> {
    if let Some(m) = m.subcommand_matches("create") {
        ops::snapshot_create(m)
    } else if let Some(m) = m.subcommand_matches("restore") {
        ops::snapshot_restore(m)
    } else {
        Err("snapshot: which one?".into())
    }
}
