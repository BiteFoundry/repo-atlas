use shop_core::{Item, MemStore, Store};

#[test]
fn mem_store_round_trip() {
    let mut s = MemStore::default();
    s.put(Item { id: 7, name: "pen".into(), cents: 120 });
    assert_eq!(s.get(7).map(|i| i.cents), Some(120));
}
