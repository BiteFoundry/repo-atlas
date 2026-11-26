use crate::cli::{SiteAddArgs, SitesCommand};

pub fn parse(rest: &[&str]) -> SitesCommand {
    match rest {
        ["add", url, ..] => SitesCommand::Add(SiteAddArgs {
            url: url.to_string(),
        }),
        ["remove", id, ..] => SitesCommand::Remove { id: id.to_string() },
        _ => SitesCommand::List,
    }
}

pub fn run(action: SitesCommand) -> Result<(), String> {
    match action {
        SitesCommand::List => list(),
        SitesCommand::Add(args) => add(&args.url),
        SitesCommand::Remove { id } => {
            println!("removed {id}");
            Ok(())
        }
    }
}

fn list() -> Result<(), String> {
    println!("sites");
    Ok(())
}

fn add(url: &str) -> Result<(), String> {
    println!("added {url}");
    Ok(())
}
