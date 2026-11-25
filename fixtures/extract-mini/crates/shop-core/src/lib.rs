//! Items, stores and prices for the example shop.
use serde::{Deserialize, Serialize};

pub mod log;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    pub name: String,
    pub cents: u64,
}

/// Where items are kept. The API picks one at start.
pub trait Store: Send {
    /// The item with this id, if any.
    fn get(&self, id: u64) -> Option<Item>;
    /// Adds or replaces an item.
    fn put(&mut self, item: Item);
    /// Every item, by id.
    fn list(&self) -> Vec<Item>;
}

/// Keeps items in memory.
#[derive(Default)]
pub struct MemStore {
    items: Vec<Item>,
}

impl Store for MemStore {
    fn get(&self, id: u64) -> Option<Item> {
        log::event("mem.get");
        self.items.iter().find(|i| i.id == id).cloned()
    }

    fn put(&mut self, item: Item) {
        log::event("mem.put");
        self.items.retain(|i| i.id != item.id);
        self.items.push(item);
    }

    fn list(&self) -> Vec<Item> {
        let mut v = self.items.clone();
        v.sort_by_key(|i| i.id);
        v
    }
}

/// Keeps items in a text file, one per line.
pub struct FileStore {
    pub path: std::path::PathBuf,
}

impl FileStore {
    fn read_all(&self) -> Vec<Item> {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        text.lines().filter_map(parse_line).collect()
    }
}

impl Store for FileStore {
    fn get(&self, id: u64) -> Option<Item> {
        log::event("file.get");
        self.read_all().into_iter().find(|i| i.id == id)
    }

    fn put(&mut self, item: Item) {
        log::event("file.put");
        let mut all = self.read_all();
        all.retain(|i| i.id != item.id);
        all.push(item);
        let text: String = all.iter().map(|i| format!("{}\t{}\t{}\n", i.id, i.name, i.cents)).collect();
        std::fs::write(&self.path, text).expect("write store file");
    }

    fn list(&self) -> Vec<Item> {
        self.read_all()
    }
}

fn parse_line(line: &str) -> Option<Item> {
    let mut p = line.split('\t');
    Some(Item { id: p.next()?.parse().ok()?, name: p.next()?.to_string(), cents: p.next()?.parse().ok()? })
}

/// Checks an item before it is stored. Names must not be empty.
pub fn validate(item: &Item) -> Result<(), String> {
    if item.name.trim().is_empty() {
        log::event("validate.empty");
        return Err("empty name".into());
    }
    Ok(())
}

/// Price with tax, rounded down to a cent.
pub fn price_with_tax(item: &Item, rate_percent: u64) -> u64 {
    item.cents + item.cents * rate_percent / 100
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_empty_name() {
        let it = Item { id: 1, name: " ".into(), cents: 5 };
        assert!(validate(&it).is_err());
    }

    #[test]
    fn tax_is_added() {
        let it = Item { id: 1, name: "a".into(), cents: 100 };
        assert_eq!(price_with_tax(&it, 10), 110);
    }
}
