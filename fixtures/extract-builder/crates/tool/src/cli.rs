//! The command line: `remote` nested in place, `db` and `user` built and run in their modules.
use crate::{db, ops, plugin, user};
use clap_shim::{ArgMatches, Command};

type Handler = fn(&ArgMatches) -> Result<(), String>;

/// Groups whose subcommands are matched in their own module, by name
const HANDLERS: [(&str, Handler); 1] = [("user", user::run)];

pub fn command() -> Command {
    let mut app = Command::new("tool")
        .about("Keeps a small workspace")
        .subcommand(Command::new("init").about("Create the workspace"))
        .subcommand(
            Command::new("remote")
                .about("Manage remotes")
                .subcommand(Command::new("add").about("Add a remote"))
                .subcommand(Command::new("remove").alias("rm").about("Remove a remote")),
        )
        .subcommand(db::command())
        .subcommands([user::command(), Command::new("status").about("Show the status")]);
    app = app.subcommand(Command::new("listing").name("list").about("List the items"));
    app
}

pub fn run(args: &[String]) -> Result<(), String> {
    let (argv0, words) = args.split_first().ok_or("no program name")?;
    // the same binary installed as `tool-plugin` is the plugin host
    if argv0.ends_with("tool-plugin") {
        return plugin::run(words);
    }
    let matches = command().get_matches_from(words);
    // a match that only reads whether `status` was asked
    let verbose = match matches.subcommand_name() {
        Some("status") => true,
        _ => false,
    };
    match matches.subcommand() {
        Some(("init", _)) => ops::init(),
        Some(("remote", sub)) => match sub.subcommand() {
            Some(("add", m)) => ops::remote_add(m),
            Some(("remove", m)) => ops::remote_remove(m),
            _ => Err("remote: which one?".into()),
        },
        Some(("db", sub)) => db::run(sub),
        Some(("status", m)) => ops::status(m, verbose),
        Some(("list", m)) => ops::list(m),
        Some((name, sub)) => match HANDLERS.iter().find(|(n, _)| *n == name) {
            Some((_, h)) => h(sub),
            None => Err(format!("unknown command {name}")),
        },
        None => Err("no command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_init() {
        let m = command().get_matches_from(&["init".to_string()]);
        match m.subcommand() {
            Some(("init", _)) => {}
            _ => panic!("init"),
        }
    }
}
