//! fixtures/extract-mini: a committed index of a small workspace, and the data it must give.
use pretty_assertions::assert_eq;

mod mini_input;

fn built() -> (atlas_model::Atlas, atlas_extract::BuildReport) {
    let (index, ws) = mini_input::load();
    mini_input::build(&index, &ws)
}

#[test]
fn matches_the_committed_data() {
    let (atlas, _) = built();
    let want = std::fs::read_to_string(mini_input::dir().join("atlas-data.json"))
        .expect("atlas-data.json");
    assert_eq!(
        atlas_extract::to_text(&atlas),
        want,
        "cargo run -p atlas-extract --example mini-index 로 다시 만들 수 있음"
    );
}

#[test]
fn the_data_passes_validation() {
    let (atlas, _) = built();
    let report = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(report.ok(), "{:?}", report.errors);
    let codes: std::collections::BTreeSet<String> =
        report.warnings.iter().map(|w| w.code.to_string()).collect();
    assert_eq!(
        codes,
        ["fn_summary_missing".to_string()].into(),
        "{:?}",
        report.warnings
    );
}

fn edge(a: &atlas_model::Atlas, from: &str, to: &str) -> Option<String> {
    let f = |s: &str| {
        if s.contains("::") {
            s.to_string()
        } else {
            format!("shop_api::{s}")
        }
    };
    a.base
        .edges
        .iter()
        .find(|e| e.from == f(from) && e.to == f(to))
        .map(|e| {
            let conf = if e.conf.is_some() { "?" } else { "" };
            format!("{}{conf}", e.kind.as_str())
        })
}

#[test]
fn calls_and_trait_dispatch() {
    let (a, r) = built();
    // a plain call across crates, and one inside a generic method chain
    assert_eq!(
        edge(&a, "add_item", "shop_core::validate").as_deref(),
        Some("call")
    );
    assert_eq!(
        edge(&a, "shop_cli::price", "shop_core::price_with_tax").as_deref(),
        Some("call")
    );
    // a call on Box<dyn Store> reaches every implementation, marked inferred
    for imp in ["MemStore", "FileStore"] {
        assert_eq!(
            edge(&a, "get_item", &format!("shop_core::<{imp} as Store>::get")).as_deref(),
            Some("dyn?")
        );
    }
    // a function passed as a value is a call (filter_map(parse_line))
    assert_eq!(
        edge(
            &a,
            "shop_core::FileStore::read_all",
            "shop_core::parse_line"
        )
        .as_deref(),
        Some("call")
    );
    // test code is not part of the graph
    assert!(
        a.base
            .functions
            .iter()
            .all(|f| !f.id.contains("tests::") && !f.file.contains("/tests/"))
    );
    assert_eq!(r.inferred_edges, 6);
    assert_eq!(r.trait_declarations, 3);
}

#[test]
fn functions_carry_their_code_and_place() {
    let (a, _) = built();
    let put = a
        .base
        .functions
        .iter()
        .find(|f| f.id == "shop_core::<MemStore as Store>::put")
        .expect("MemStore::put");
    assert_eq!(
        (put.name.as_str(), put.file.as_str(), put.line),
        ("MemStore::put", "crates/shop-core/src/lib.rs", 35)
    );
    assert!(
        put.code
            .starts_with("fn put(&mut self, item: Item) {\n    log::event"),
        "{}",
        put.code
    );
    assert_eq!(put.summary.as_deref(), Some("Adds or replaces an item."));
    let v = a
        .base
        .functions
        .iter()
        .find(|f| f.id == "shop_core::validate")
        .expect("validate");
    assert_eq!(
        v.summary.as_deref(),
        Some("Checks an item before it is stored.")
    );
    let hubs: Vec<(&str, u64)> = a
        .base
        .functions
        .iter()
        .filter_map(|f| f.hub.as_ref().map(|h| (f.id.as_str(), h.callers)))
        .collect();
    assert_eq!(hubs, [("shop_core::log::event", 6)]);
}

#[test]
fn tests_and_their_entry_functions() {
    let (a, _) = built();
    let t: Vec<(String, String, Vec<String>)> = a
        .tests
        .unwrap_or_default()
        .into_iter()
        .map(|t| {
            (
                t.name,
                t.kind.unwrap_or_default(),
                t.entry.unwrap_or_default(),
            )
        })
        .collect();
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        t,
        [
            (
                "tests::validate_rejects_empty_name".into(),
                "단위".into(),
                s(&["shop_core::validate"])
            ),
            (
                "tests::tax_is_added".into(),
                "단위".into(),
                s(&["shop_core::price_with_tax"])
            ),
            (
                "mem_store_round_trip".into(),
                "통합".into(),
                s(&[
                    "shop_core::<MemStore as Store>::put",
                    "shop_core::<MemStore as Store>::get"
                ])
            ),
        ]
    );
}

#[test]
fn every_binary_is_a_command() {
    let (a, _) = built();
    let c: Vec<(&str, &str, Option<&str>)> = a
        .base
        .commands
        .iter()
        .map(|c| (c.id.as_str(), c.root.as_str(), c.reg.as_deref()))
        .collect();
    assert_eq!(
        c,
        [
            (
                "bin:shop-api",
                "shop_api::main",
                Some("crates/shop-api/src/main.rs:23")
            ),
            (
                "bin:shop",
                "shop_cli::main",
                Some("crates/shop-cli/src/main.rs:24")
            ),
        ]
    );
}
