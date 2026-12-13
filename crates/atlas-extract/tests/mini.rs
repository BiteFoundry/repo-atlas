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
    // 6 trait edges, 1 channel, 3 HTTP requests
    assert_eq!(r.inferred_edges, 10);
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
fn commands_from_routes_subcommands_and_binaries() {
    let (a, r) = built();
    let c: Vec<(&str, &str, Option<&str>)> = a
        .base
        .commands
        .iter()
        .map(|c| (c.id.as_str(), c.root.as_str(), c.reg.as_deref()))
        .collect();
    let api = Some("crates/shop-api/src/main.rs:38");
    let items = Some("crates/shop-api/src/main.rs:45");
    assert_eq!(
        c,
        [
            ("GET /health", "shop_api::health", api),
            ("GET /v1/items", "shop_api::list_items", items),
            ("POST /v1/items", "shop_api::add_item", items),
            (
                "GET /v1/items/{id}",
                "shop_api::get_item",
                Some("crates/shop-api/src/main.rs:46")
            ),
            (
                "shop list",
                "shop_cli::list",
                Some("crates/shop-cli/src/main.rs:27")
            ),
            (
                "shop add",
                "shop_cli::add",
                Some("crates/shop-cli/src/main.rs:28")
            ),
            (
                "shop price",
                "shop_cli::price",
                Some("crates/shop-cli/src/main.rs:29")
            ),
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
            ("audit", "shop_api::audit_loop", Some("atlas.toml")),
        ]
    );
    let shop_add = a
        .base
        .commands
        .iter()
        .find(|c| c.id == "shop add")
        .expect("shop add");
    assert_eq!(shop_add.desc.as_deref(), Some("Adds an item"));
    assert_eq!((r.adapters.routes, r.adapters.subcommands), (4, 3));
    assert!(r.adapters.inline_handlers.is_empty() && r.adapters.unmatched_requests.is_empty());
}

#[test]
fn boundary_edges_and_conditions() {
    let (a, _) = built();
    let e = |from: &str, to: &str| {
        a.base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
            .map(|e| {
                (
                    e.kind.as_str(),
                    e.conf.is_some(),
                    e.cond.as_deref(),
                    e.via.as_deref(),
                )
            })
    };
    // registering a handler is not a call; the middleware runs before each handler under it
    assert_eq!(e("shop_api::router", "shop_api::health"), None);
    assert_eq!(e("shop_api::items_router", "shop_api::list_items"), None);
    for h in ["list_items", "add_item", "get_item"] {
        assert_eq!(
            e(&format!("shop_api::{h}"), "shop_api::require_key"),
            Some(("mw", false, None, None))
        );
    }
    assert_eq!(e("shop_api::health", "shop_api::require_key"), None);
    assert_eq!(
        e("shop_api::main", "shop_api::audit_loop"),
        Some(("spawn", false, None, None))
    );
    assert_eq!(
        e("shop_api::notify_big_item", "shop_api::audit_loop"),
        Some(("chan", true, None, Some("AuditEvent 채널 ⇢")))
    );
    assert_eq!(
        e("shop_cli::price", "shop_api::get_item"),
        Some(("net", true, None, Some("GET /v1/items/{id} ⇢")))
    );
    assert_eq!(
        e("shop_cli::add", "shop_api::add_item"),
        Some(("net", true, None, Some("POST /v1/items ⇢")))
    );
    assert_eq!(
        e("shop_api::add_item", "shop_api::notify_big_item"),
        Some(("call", false, Some("[item.cents > 1_000_000]"), None))
    );
    assert_eq!(
        e("shop_cli::main", "shop_cli::list"),
        Some(("call", false, Some("[cli.command = Command::List]"), None))
    );
}

#[test]
fn the_config_adds_couplings_commands_and_screen_text() {
    let (a, r) = built();
    let c = a.couplings.as_deref().unwrap_or_default();
    assert_eq!(c.len(), 1);
    assert_eq!(
        c[0].functions,
        [
            "shop_core::<FileStore as Store>::put",
            "shop_core::parse_line"
        ]
    );
    let ui = a.ui.as_ref().expect("ui");
    assert_eq!(
        ui.start.as_ref().and_then(|s| s.command.as_deref()),
        Some("POST /v1/items")
    );
    assert_eq!(ui.samples.as_ref().map(Vec::len), Some(3));
    assert!(r.config_missing_roots.is_empty());
    // the default policy stays when the config has none
    assert_eq!(a.policy.as_ref().map(|p| p.full_run_paths.len()), Some(3));
}

#[test]
fn windows_backslash_scip_paths_give_the_same_data() {
    use protobuf::Message;
    let d = mini_input::dir();
    let raw = std::fs::read(d.join("index.scip")).expect("index.scip");
    let mut scip = scip::types::Index::parse_from_bytes(&raw).expect("parse scip");
    assert!(!scip.documents.is_empty());
    for doc in &mut scip.documents {
        doc.relative_path = doc.relative_path.replace('/', "\\");
    }
    let win_bytes = scip.write_to_bytes().expect("write scip");
    let index = atlas_extract::index::Index::from_bytes(&win_bytes).expect("Index::from_bytes");
    let (_, ws) = mini_input::load();
    let (atlas, report) = mini_input::build(&index, &ws);
    let want = std::fs::read_to_string(d.join("atlas-data.json")).expect("atlas-data.json");
    assert_eq!(atlas_extract::to_text(&atlas), want);
    assert_eq!(report.index_documents, index.documents.len());
    assert_eq!(report.matched_documents, index.documents.len());
}

#[test]
fn examples_files_are_excluded_from_graph() {
    let (index, ws) = mini_input::load();
    assert!(
        index
            .documents
            .iter()
            .any(|d| d.path == "crates/shop-core/examples/demo.rs"),
        "extract-mini index must contain the example file"
    );
    let (atlas, report) = mini_input::build(&index, &ws);
    assert!(report.matched_documents > report.files);
    assert!(
        atlas
            .base
            .functions
            .iter()
            .all(|f| !f.file.contains("/examples/"))
    );
    assert!(atlas.base.commands.iter().all(|c| c.id != "bin:demo"));
    assert_eq!(report.workspace_crates, 3);
    assert_eq!(report.graph_crates, 3);
    assert!(report.excluded_crates.is_empty());
    let nb = &report.unreached.nowhere_breakdown;
    assert_eq!(nb.scope, atlas_extract::ReachScope::Complete);
    assert_eq!(nb.example_targets, 1);
    assert!(
        nb.example_roots.unwrap_or(0) >= 3,
        "demo.rs (via demo_helper) should collect at least validate, price_with_tax, MemStore::put: {nb:?}"
    );
    assert_eq!(
        nb.test_only.unwrap()
            + nb.example_only.unwrap()
            + nb.test_and_example.unwrap()
            + nb.unreached.unwrap(),
        report.unreached.nowhere
    );
    assert_eq!(nb.test_only_functions.as_ref().map(Vec::len), nb.test_only);
    assert_eq!(
        nb.example_only_functions.as_ref().map(Vec::len),
        nb.example_only
    );
    assert_eq!(
        nb.test_and_example_functions.as_ref().map(Vec::len),
        nb.test_and_example
    );
    assert_eq!(nb.unreached_functions.as_ref().map(Vec::len), nb.unreached);
}

#[test]
fn unmatched_index_paths_fail_early_with_samples() {
    let (mut index, ws) = mini_input::load();
    for doc in &mut index.documents {
        doc.path = format!("outside/{}", doc.path);
    }
    let root = mini_input::dir();
    let config = atlas_common::config::Config::default();
    let read = move |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    let err = atlas_extract::try_extract(&atlas_extract::Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: atlas_model::schema::Repo {
            name: "extract-mini".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: atlas_model::schema::BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &config,
    })
    .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("0개"), "{msg}");
    assert!(msg.contains(&index.documents[0].path), "{msg}");
    assert!(msg.contains(&index.documents[1].path), "{msg}");
    assert!(msg.contains(&index.documents[2].path), "{msg}");
}
