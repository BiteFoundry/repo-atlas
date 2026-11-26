//! `user`: run through `cli::HANDLERS`, so no arm calls `run`.
use crate::ops;
use clap_shim::{ArgMatches, Command};

pub fn command() -> Command {
    Command::new("user")
        .about("Manage users")
        .subcommand(Command::new("list").about("List the users"))
        .subcommand(Command::new("add").about("Add a user"))
}

pub fn run(m: &ArgMatches) -> Result<(), String> {
    match m.subcommand() {
        Some(("list", _)) => ops::user_list(),
        Some(("add", m)) => ops::user_add(m),
        _ => Err("user: which one?".into()),
    }
}
