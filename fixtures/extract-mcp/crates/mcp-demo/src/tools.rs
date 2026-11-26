//! The functions the tools hand the work to.

/// Lists the items.
pub fn list_items() -> String {
    String::from("[]")
}

/// Reads one item.
pub fn get_item(id: &str) -> String {
    format!("item {id}")
}

/// Saves an item, new or renamed.
pub fn save_item(args: &str) -> String {
    format!("saved {args}")
}

/// Removes an item by id.
pub fn remove_item(id: &str) -> String {
    format!("removed {id}")
}

pub mod routes;
pub mod sdk;
pub mod tagged;
