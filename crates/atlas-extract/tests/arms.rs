//! fixtures/extract-arms: the handler of a clap match arm whose body has several statements
//! (BUILD-GUIDE 2.2). The arms imitate what real CLIs write: a save or a cache refresh after the
//! call, `let` lines before it, a value built in place, a choice between two calls.
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

mod arms_input;

/// subcommand → its handler, or `inline` for an arm that does the work in place
fn handlers() -> BTreeMap<String, String> {
    let (index, ws) = arms_input::load();
    let (atlas, report) = arms_input::build(&index, &ws);
    let mut out = BTreeMap::new();
    for c in atlas.base.commands.iter().filter(|c| c.group == "CLI") {
        let root = c.root.trim_start_matches("arms_demo::").to_string();
        out.insert(c.id.clone(), root);
    }
    for l in &report.adapters.inline_handlers {
        let (label, _) = l.rsplit_once(' ').expect("label and place");
        out.insert(label.to_string(), "inline".into());
    }
    out
}

#[test]
fn each_arm_hands_its_work_to_the_call_it_is_about() {
    let expected = [
        // `config::add_site(cfg, &url)?; cfg.save()?;`: every site arm saves
        ("add", "config::add_site"),
        // `let removed = cfg.remove_site(&id)?;` and nothing else but the save
        ("remove", "config::Config::remove_site"),
        // a field set in place; the record and the save are what disable does too
        ("enable", "inline"),
        ("disable", "inline"),
        // the value comes from the `let`, the refresh after it is shared
        ("parent", "client::Client::set_parent"),
        // `read_arg` prepares the argument; the value is `n`
        ("fields", "client::Client::edit_fields"),
        // the value comes from an `if` between two calls
        ("labels", "inline"),
        // `let pid = client::daemon_start(cfg)?;` then printing it
        ("start", "client::daemon_start"),
        // the last expression picks one of two calls
        ("find", "inline"),
        // a request built from the `let` lines; the filter is read by count too
        ("search", "inline"),
        ("count", "inline"),
        // the last expression calls it: `Ok(Out::Text(config::build(&s, &cache)?))`
        ("build", "config::build"),
        // two calls that both take `id`: no guess
        ("sync", "inline"),
        // one expression
        ("show", "client::Client::show"),
        // the value is shown from `moved` through two `let` lines (14-1)
        ("transition", "client::Client::transition"),
        // `let made = match client.create(&key) { … }`: the call the `match` hangs on
        ("create", "client::Client::create"),
        // the value is prepared in place; the work is the call in `if let Err(e) = …`
        ("assign", "client::Client::assign"),
        // the value only uses what a shared step holds; the dropped call does the work
        ("delete", "client::Client::delete"),
        // `normalize(&file)` formats what `download` returned
        ("download", "client::Client::download"),
        // a preview returned early: the arm chooses between two calls
        ("edit", "inline"),
        // the value comes from an `if` between the cache and the service
        ("get", "inline"),
        // two different calls feed the value
        ("report", "inline"),
    ];
    let expected: BTreeMap<String, String> = expected
        .iter()
        .map(|(c, h)| (format!("arms-demo {c}"), h.to_string()))
        .collect();
    assert_eq!(handlers(), expected);
}
