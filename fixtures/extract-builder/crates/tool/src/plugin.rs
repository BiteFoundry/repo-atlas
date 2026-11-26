//! A second command line in the same binary, picked by argv[0]; its `status` gets the same name as
//! the main one.
use clap_shim::Command;

pub fn command() -> Command {
    Command::new("tool")
        .about("The plugin host")
        .subcommand(Command::new("status").about("Show the plugins"))
        .subcommand(Command::new("sync").about("Fetch the plugins"))
}

pub fn run(words: &[String]) -> Result<(), String> {
    let m = command().get_matches_from(words);
    match m.subcommand() {
        Some(("status", _)) => plugin_status(),
        Some(("sync", _)) => plugin_sync(),
        _ => Err("plugin: which one?".into()),
    }
}

/// Print the plugins.
pub fn plugin_status() -> Result<(), String> {
    println!("no plugins");
    Ok(())
}

/// Fetch the plugins.
pub fn plugin_sync() -> Result<(), String> {
    Ok(())
}
