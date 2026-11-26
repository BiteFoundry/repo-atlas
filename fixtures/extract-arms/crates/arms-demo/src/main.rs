//! Subcommands whose match arms do several things: the handler is the call the arm hands its
//! work to, not the save or cache refresh after it (BUILD-GUIDE 2.2).
mod client;
mod config;

use arms_derive::Subcommand;
use client::Client;
use config::{Config, FindArgs, QueryArgs};

#[derive(Subcommand)]
enum Cmd {
    /// Adds a site.
    Add { url: String },
    /// Removes a site.
    Remove { id: String, json: bool },
    /// Enables a site.
    Enable { id: String },
    /// Disables a site.
    Disable { id: String },
    /// Sets the parent of an issue.
    Parent { key: String, parent: String },
    /// Edits fields from a file.
    Fields { key: String, file: String },
    /// Adds or removes a label.
    Labels { id: String, add: Vec<String>, remove: Option<String> },
    /// Starts the daemon.
    Start { json: bool },
    /// Finds an interpreter.
    Find(FindArgs),
    /// Builds a search request.
    Search(QueryArgs),
    /// Builds a count request.
    Count(QueryArgs),
    /// Builds the project.
    Build(FindArgs),
    /// Checks and pushes a site.
    Sync { id: String },
    /// Shows an issue.
    Show { key: String },
    /// Moves an issue to another status.
    Transition { key: String, to: String },
    /// Creates an issue.
    Create { key: String },
    /// Assigns an issue.
    Assign { key: String, who: String },
    /// Deletes an issue.
    Delete { key: String },
    /// Downloads an attachment.
    Download { key: String },
    /// Edits an issue, or previews the edit.
    Edit { key: String, dry_run: bool },
    /// Gets an issue from the cache or the service.
    Get { key: String, offline: bool },
    /// Reports the status and usage of a site.
    Report { id: String },
}

enum Out {
    Text(String),
    Search(config::Search),
    Count(Option<String>),
}

fn run(cmd: Cmd, cfg: &mut Config, client: &Client) -> Result<Out, String> {
    match cmd {
        Cmd::Add { url } => {
            config::add_site(cfg, &url)?;
            cfg.save()?;
            Ok(Out::Text(String::new()))
        }
        Cmd::Remove { id, json } => {
            let removed = cfg.remove_site(&id)?;
            cfg.save()?;
            if json {
                println!("{{\"removed\": \"{removed}\"}}");
            }
            Ok(Out::Text(String::new()))
        }
        Cmd::Enable { id } => {
            if let Some(s) = cfg.sites.iter_mut().find(|s| s.id == id) {
                s.enabled = true;
            }
            let _ = client.upsert(&id);
            cfg.save()?;
            Ok(Out::Text(String::new()))
        }
        Cmd::Disable { id } => {
            if let Some(s) = cfg.sites.iter_mut().find(|s| s.id == id) {
                s.enabled = false;
            }
            let _ = client.upsert(&id);
            cfg.save()?;
            Ok(Out::Text(String::new()))
        }
        Cmd::Parent { key, parent } => {
            let set = client.set_parent(&key, &parent)?;
            client::refresh(client, &key);
            Ok(Out::Text(format!("{key}: parent {set}")))
        }
        Cmd::Fields { key, file } => {
            let text = config::read_arg(&file)?;
            let n = client.edit_fields(&key, &text)?;
            client::refresh(client, &key);
            Ok(Out::Text(format!("{key}: {n} field(s)")))
        }
        Cmd::Labels { id, add, remove } => {
            let done = if let Some(l) = remove {
                client.remove_label(&id, &l)?
            } else {
                client.add_labels(&id, &add)?
            };
            client::refresh(client, &id);
            Ok(Out::Text(done))
        }
        Cmd::Start { json } => {
            let pid = client::daemon_start(cfg)?;
            if json {
                println!("{{\"pid\": {pid}}}");
            } else {
                println!("started {pid}");
            }
            Ok(Out::Text(String::new()))
        }
        Cmd::Find(args) => {
            let s = config::FindSettings::resolve(args);
            let cache = cfg.cache();
            if s.script {
                Ok(Out::Text(config::find_script(&s, &cache)))
            } else {
                Ok(Out::Text(config::find(&s, &cache)))
            }
        }
        Cmd::Search(args) => {
            let filter = args.resolve_filter();
            let vector = config::parse_vector(&args.raw)?;
            let query = config::Query::Nearest(vector);
            Ok(Out::Search(config::Search { query, filter }))
        }
        Cmd::Count(args) => {
            let filter = args.resolve_filter();
            Ok(Out::Count(filter))
        }
        Cmd::Build(args) => {
            let s = config::FindSettings::resolve(args);
            let cache = cfg.cache();
            Ok(Out::Text(config::build(&s, &cache)?))
        }
        Cmd::Sync { id } => {
            client.check(&id)?;
            client.push(&id)?;
            Ok(Out::Text(String::new()))
        }
        Cmd::Show { key } => client.show(&key).map(Out::Text),
        Cmd::Transition { key, to } => {
            let moved = client.transition(&key, &to)?;
            client::refresh(client, &key);
            let id = moved.as_deref().unwrap_or(to.as_str());
            let line = format!("{key}: {id}");
            Ok(Out::Text(line))
        }
        Cmd::Create { key } => {
            let made = match client.create(&key) {
                Ok(m) => m,
                Err(e) => return Err(format!("create {key}: {e}")),
            };
            client::refresh(client, &key);
            let line = format!("{key}: {made}");
            Ok(Out::Text(line))
        }
        Cmd::Assign { key, who } => {
            let shown = if who.is_empty() {
                "nobody".to_string()
            } else {
                who.clone()
            };
            if let Err(e) = client.assign(&key, &who) {
                return Err(e);
            }
            client::refresh(client, &key);
            Ok(Out::Text(shown))
        }
        Cmd::Delete { key } => {
            let cache = cfg.cache();
            client.delete(&key)?;
            Ok(Out::Text(format!("{key} {cache}")))
        }
        Cmd::Download { key } => {
            let file = client.download(&key)?;
            let path = config::normalize(&file);
            Ok(Out::Text(format!("{path} {file}")))
        }
        Cmd::Edit { key, dry_run } => {
            if dry_run {
                let preview = client.preview(&key)?;
                return Ok(Out::Text(preview));
            }
            let edited = client.edit(&key)?;
            client::refresh(client, &key);
            let line = format!("{key}: {edited}");
            Ok(Out::Text(line))
        }
        Cmd::Get { key, offline } => {
            let text = if offline {
                client.cached(&key)
            } else {
                client.fetch(&key)?
            };
            let line = format!("{key}: {text}");
            Ok(Out::Text(line))
        }
        Cmd::Report { id } => {
            let status = client.status(&id)?;
            let usage = client.usage(&id)?;
            let line = format!("{status} {usage}");
            Ok(Out::Text(line))
        }
    }
}

fn main() {
    let mut cfg = Config::default();
    let client = Client::default();
    let cmd = Cmd::Show { key: "A-1".into() };
    match run(cmd, &mut cfg, &client) {
        Ok(Out::Text(t)) => println!("{t}"),
        Ok(Out::Search(s)) => println!("{} {:?}", s.query.len(), s.filter),
        Ok(Out::Count(f)) => println!("{f:?}"),
        Err(e) => eprintln!("{e}"),
    }
}
