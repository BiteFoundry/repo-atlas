//! Example binary kept out of the extracted call graph.
use shop_core::{Item, MemStore, Store, price_with_tax, validate};

fn demo_helper(item: &Item) -> u64 {
    price_with_tax(item, 10)
}

fn main() {
    let mut store = MemStore::default();
    let item = Item {
        id: 1,
        name: "demo".into(),
        cents: 100,
    };
    if validate(&item).is_ok() {
        let _ = demo_helper(&item);
        store.put(item);
    }
}
