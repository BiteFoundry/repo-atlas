//! The command lines. `tool` and `toolx` are one binary; argv[0] picks the command line.
use crate::{ops, plugin, sites};
use clap_shim::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tool", about = "Works on items")]
pub struct Cli {
    #[arg(long, global = true)]
    pub site: Option<String>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Parser)]
#[command(name = "toolx", about = "Works on pages")]
pub struct AltCli {
    #[command(subcommand)]
    pub command: Option<AltCommand>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Shows one item.
    #[command(visible_aliases = ["read", "cat"])]
    View { key: String },
    /// Manages sites.
    Sites {
        #[command(subcommand)]
        action: Box<SitesCommand>,
    },
    /// Works on pages.
    #[command(visible_alias = "pg")]
    Page {
        #[command(subcommand)]
        command: PageCommand,
    },
    /// Talks to the store.
    Store(StoreArgs),
    /// Remote helpers.
    #[command(subcommand)]
    Remote(RemoteCommand),
    /// The background service.
    Daemon {
        #[command(subcommand)]
        action: DaemonCommand,
    },
    /// Previews a file.
    #[command(name = "preview-file")]
    PreviewFile { path: String },
    /// Shows the status.
    Status,
    #[command(flatten)]
    Extra(ExtraCommand),
}

#[derive(Subcommand)]
pub enum AltCommand {
    /// Shows one page.
    View { id: String },
    /// Manages sites.
    Sites {
        #[command(subcommand)]
        action: Box<SitesCommand>,
    },
    #[command(flatten)]
    Extra(ExtraCommand),
}

#[derive(Subcommand)]
pub enum SitesCommand {
    /// Lists the sites.
    #[command(visible_alias = "ls")]
    List,
    /// Adds a site.
    Add(SiteAddArgs),
    /// Removes a site.
    Remove { id: String },
}

#[derive(Args)]
pub struct SiteAddArgs {
    pub url: String,
}

#[derive(Subcommand)]
pub enum PageCommand {
    /// Shows one page.
    View { id: String },
    #[command(flatten)]
    Extra(ExtraCommand),
}

#[derive(Args)]
pub struct StoreArgs {
    #[command(subcommand)]
    pub command: StoreCommand,
}

#[derive(Subcommand)]
#[command(rename_all = "snake_case")]
pub enum StoreCommand {
    /// Stores an item.
    PutItem { key: String },
    /// Reads an item.
    GetItem { key: String },
}

#[derive(Subcommand)]
pub enum RemoteCommand {
    /// Sends the items.
    Push,
    /// Fetches the items.
    Pull,
}

#[derive(Subcommand)]
pub enum DaemonCommand {
    /// Starts the service.
    Start,
    /// Runs the service in the foreground.
    Run,
}

#[derive(Subcommand)]
pub enum ExtraCommand {
    /// Moves an item.
    Move { from: String, to: String },
    /// Logs work on an item.
    LogWork { key: String },
}

pub fn run() -> Result<(), String> {
    let argv: Vec<String> = std::env::args().collect();
    let name = argv
        .first()
        .and_then(|a| std::path::Path::new(a).file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("tool")
        .to_string();
    let rest = argv.get(1..).unwrap_or_default();
    if rest.first().is_some_and(|w| w == "plugin") {
        return plugin::run_plugin(plugin::parse(&rest[1..]));
    }
    if name == "toolx" {
        return dispatch_alt(parse_alt(rest).command);
    }
    let cli = parse(rest);
    dispatch(cli.site.as_deref(), cli.command)
}

fn word(args: &[String], i: usize) -> String {
    args.get(i).cloned().unwrap_or_default()
}

pub fn parse(args: &[String]) -> Cli {
    let w: Vec<&str> = args.iter().map(String::as_str).collect();
    let command = match w.as_slice() {
        [] => None,
        ["view" | "read" | "cat", ..] => Some(Command::View { key: word(args, 1) }),
        ["sites", rest @ ..] => Some(Command::Sites {
            action: Box::new(sites::parse(rest)),
        }),
        ["store", "put_item", ..] => Some(Command::Store(StoreArgs {
            command: StoreCommand::PutItem { key: word(args, 2) },
        })),
        ["remote", "pull"] => Some(Command::Remote(RemoteCommand::Pull)),
        ["daemon", "run"] => Some(Command::Daemon {
            action: DaemonCommand::Run,
        }),
        ["preview-file", ..] => Some(Command::PreviewFile { path: word(args, 1) }),
        ["move", ..] => Some(Command::Extra(ExtraCommand::Move {
            from: word(args, 1),
            to: word(args, 2),
        })),
        _ => Some(Command::Status),
    };
    Cli { site: None, command }
}

pub fn parse_alt(args: &[String]) -> AltCli {
    let command = match args.first().map(String::as_str) {
        Some("view") => Some(AltCommand::View { id: word(args, 1) }),
        Some("log-work") => Some(AltCommand::Extra(ExtraCommand::LogWork { key: word(args, 1) })),
        _ => None,
    };
    AltCli { command }
}

fn dispatch(site: Option<&str>, command: Option<Command>) -> Result<(), String> {
    match command {
        None => ops::status(site),
        Some(Command::View { key }) => ops::view_item(&key),
        Some(Command::Sites { action }) => sites::run(*action),
        Some(Command::Page { command }) => dispatch_page(command),
        Some(Command::Store(StoreArgs {
            command: StoreCommand::PutItem { key },
        })) => ops::put_item(&key),
        Some(Command::Store(StoreArgs {
            command: StoreCommand::GetItem { key },
        })) => ops::get_item(&key),
        Some(Command::Remote(remote)) => match remote {
            RemoteCommand::Push => ops::push(),
            RemoteCommand::Pull => ops::pull(),
        },
        Some(Command::Daemon { action }) => run_daemon(action),
        Some(Command::PreviewFile { path }) => ops::preview_file(&path),
        Some(Command::Status) => ops::status(site),
        Some(Command::Extra(extra)) => dispatch_extra(extra),
    }
}

fn dispatch_alt(command: Option<AltCommand>) -> Result<(), String> {
    match command {
        None => Ok(()),
        Some(AltCommand::View { id }) => ops::view_page(&id),
        Some(AltCommand::Sites { action }) => sites::run(*action),
        Some(AltCommand::Extra(extra)) => dispatch_extra(extra),
    }
}

fn dispatch_page(command: PageCommand) -> Result<(), String> {
    match command {
        PageCommand::View { id } => ops::view_page(&id),
        PageCommand::Extra(extra) => dispatch_extra(extra),
    }
}

fn dispatch_extra(command: ExtraCommand) -> Result<(), String> {
    match command {
        ExtraCommand::Move { from, to } => ops::move_item(&from, &to),
        ExtraCommand::LogWork { key } => ops::log_work(&key),
    }
}

fn run_daemon(action: DaemonCommand) -> Result<(), String> {
    match action {
        DaemonCommand::Start => ops::daemon_start(),
        DaemonCommand::Run => ops::daemon_run(),
    }
}

#[derive(Parser)]
#[command(name = "tool-tui")]
pub struct InteractiveCli {
    #[command(subcommand)]
    pub command: Option<InteractiveCommand>,
}

#[derive(Subcommand)]
pub enum InteractiveCommand {
    /// Checks interactive setup.
    Check,
}

pub fn dispatch_interactive(command: Option<InteractiveCommand>) -> Result<(), String> {
    match command {
        None => {
            let site = ops::resolve_site();
            ops::interactive_mode(site)
        }
        Some(InteractiveCommand::Check) => ops::status(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_sites() {
        let args: Vec<String> = ["sites", "add", "x"].map(String::from).to_vec();
        match parse(&args).command {
            Some(Command::Sites { action }) => match *action {
                SitesCommand::Add(a) => assert_eq!(a.url, "x"),
                _ => panic!("not add"),
            },
            _ => panic!("not sites"),
        }
    }
}
