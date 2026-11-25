//! The shop's command line client.
use clap::{Parser, Subcommand};
use shop_core::Item;

#[derive(Parser)]
#[command(name = "shop", about = "Talks to the shop API")]
struct Cli {
    #[arg(long, default_value = "http://127.0.0.1:3000")]
    server: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Lists every item
    List,
    /// Adds an item
    Add { id: u64, name: String, cents: u64 },
    /// Shows the price with tax
    Price { id: u64, #[arg(long, default_value_t = 10)] rate: u64 },
}

fn main() {
    let cli = Cli::parse();
    match cli.command {
        Command::List => list(&cli.server),
        Command::Add { id, name, cents } => add(&cli.server, Item { id, name, cents }),
        Command::Price { id, rate } => price(&cli.server, id, rate),
    }
}

fn list(server: &str) {
    for item in fetch_items(server) {
        println!("{}\t{}\t{}", item.id, item.name, item.cents);
    }
}

fn fetch_items(server: &str) -> Vec<Item> {
    let url = format!("{server}/v1/items");
    reqwest::blocking::get(url).and_then(|r| r.json()).expect("list items")
}

fn add(server: &str, item: Item) {
    shop_core::validate(&item).expect("valid item");
    let url = format!("{server}/v1/items");
    reqwest::blocking::Client::new().post(url).json(&item).send().expect("add item");
}

fn price(server: &str, id: u64, rate: u64) {
    let url = format!("{server}/v1/items/{id}");
    let item: Item = reqwest::blocking::get(url).and_then(|r| r.json()).expect("get item");
    println!("{}", shop_core::price_with_tax(&item, rate));
}
