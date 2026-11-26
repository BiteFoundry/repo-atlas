//! A plugin's own subcommands: no `Parser` holds them, so their path is not known.
use clap_shim::Subcommand;

#[derive(Subcommand)]
pub enum PluginCommand {
    /// Shows the plugin status.
    Status,
    /// Syncs the plugin.
    Sync,
}

pub fn parse(args: &[String]) -> PluginCommand {
    match args.first().map(String::as_str) {
        Some("sync") => PluginCommand::Sync,
        _ => PluginCommand::Status,
    }
}

pub fn run_plugin(command: PluginCommand) -> Result<(), String> {
    match command {
        PluginCommand::Status => plugin_status(),
        PluginCommand::Sync => plugin_sync(),
    }
}

fn plugin_status() -> Result<(), String> {
    println!("plugin ok");
    Ok(())
}

fn plugin_sync() -> Result<(), String> {
    println!("plugin synced");
    Ok(())
}
