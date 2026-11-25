//! fixtures/extract-svc: a committed index of a small workspace with a tonic gRPC server and an
//! actix-web front, and the data it must give. The expected values below are read from the
//! fixture's sources, not copied from the output.
use pretty_assertions::assert_eq;

mod svc_input;

fn built() -> (atlas_model::Atlas, atlas_extract::BuildReport) {
    let (index, ws) = svc_input::load();
    svc_input::build(&index, &ws)
}

#[test]
fn matches_the_committed_data() {
    let (atlas, _) = built();
    let want =
        std::fs::read_to_string(svc_input::dir().join("atlas-data.json")).expect("atlas-data.json");
    assert_eq!(
        atlas_extract::to_text(&atlas),
        want,
        "cargo run -p atlas-extract --example svc-index 로 다시 만들 수 있음"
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

const GRPC: &str = "crates/svc-grpc/src/main.rs";
const WEB: &str = "crates/svc-web/src/main.rs";
const ADMIN: &str = "crates/svc-web/src/admin.rs";

#[test]
fn routes_and_service_methods_become_commands() {
    let (a, r) = built();
    let c: Vec<(&str, &str, &str, &str, String)> = a
        .base
        .commands
        .iter()
        .map(|c| {
            (
                c.id.as_str(),
                c.group.as_str(),
                c.verb.as_str(),
                c.root.as_str(),
                c.reg.clone().unwrap_or_default(),
            )
        })
        .collect();
    let at = |file: &str, line: u32| format!("{file}:{line}");
    let http = "HTTP API";
    assert_eq!(
        c,
        [
            // admin.rs: scope("/admin") inside scope("/api") of routes() in main.rs, through configure
            (
                "POST /api/admin/stock",
                http,
                "POST",
                "svc_web::admin::restock",
                at(ADMIN, 11)
            ),
            (
                "DELETE /api/admin/stock/{sku}",
                http,
                "DELETE",
                "svc_web::admin::clear_stock",
                at(ADMIN, 12)
            ),
            // main.rs: #[get] registered with service(), route(), a scope, a resource
            ("GET /health", http, "GET", "svc_web::health", at(WEB, 22)),
            ("GET /version", http, "GET", "svc_web::version", at(WEB, 23)),
            (
                "GET /api/orders/{sku}",
                http,
                "GET",
                "svc_web::get_order",
                at(WEB, 26)
            ),
            (
                "GET /api/orders",
                http,
                "GET",
                "svc_web::list_orders",
                at(WEB, 29)
            ),
            (
                "POST /api/orders",
                http,
                "POST",
                "svc_web::create_order",
                at(WEB, 30)
            ),
            ("ANY /ping", http, "ANY", "svc_web::ping", at(WEB, 34)),
            // the impl of the generated inventory_server::Inventory trait
            (
                "gRPC Inventory.GetStock",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::get_stock",
                at(GRPC, 18)
            ),
            (
                "gRPC Inventory.Reserve",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::reserve",
                at(GRPC, 24)
            ),
            (
                "gRPC Inventory.WatchStock",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::watch_stock",
                at(GRPC, 35)
            ),
            (
                "bin:svc-grpc",
                "실행 파일",
                "BIN",
                "svc_grpc::main",
                at(GRPC, 45)
            ),
            (
                "bin:svc-web",
                "실행 파일",
                "BIN",
                "svc_web::main",
                at(WEB, 13)
            ),
        ]
    );
    let labels: Vec<&str> = a.base.commands.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels[8..11],
        [
            "Inventory.GetStock",
            "Inventory.Reserve",
            "Inventory.WatchStock"
        ]
    );
    assert_eq!(labels[0], "/api/admin/stock");
    let desc = |id: &str| {
        a.base
            .commands
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.desc.clone())
    };
    assert_eq!(desc("GET /health").as_deref(), Some("Liveness check."));
    assert_eq!(
        desc("gRPC Inventory.Reserve").as_deref(),
        Some("Takes units out of stock for an order.")
    );
    assert_eq!(desc("ANY /ping"), None);
    assert_eq!((r.adapters.routes, r.adapters.rpcs), (8, 3));
    assert!(
        r.adapters.inline_handlers.is_empty(),
        "{:?}",
        r.adapters.inline_handlers
    );
    assert!(
        r.adapters.unmatched_requests.is_empty(),
        "{:?}",
        r.adapters.unmatched_requests
    );
}

#[test]
fn handlers_keep_their_own_code() {
    let (a, r) = built();
    let f = |id: &str| {
        a.base
            .functions
            .iter()
            .find(|f| f.id == id)
            .unwrap_or_else(|| panic!("{id}"))
    };
    // #[get] turns the function into a type; it stays a function of the map, with its body
    let h = f("svc_web::get_order");
    assert_eq!(
        (h.name.as_str(), h.file.as_str(), h.line),
        ("get_order", WEB, 53)
    );
    assert!(
        h.code
            .starts_with("#[get(\"/orders/{sku}\")]\nasync fn get_order("),
        "{}",
        h.code
    );
    // #[tonic::async_trait] methods: the index gives the whole impl block; each keeps its own item
    let g = f("svc_grpc::<InventoryService as Inventory>::get_stock");
    assert_eq!(
        (g.name.as_str(), g.line),
        ("InventoryService::get_stock", 18)
    );
    assert!(g.code.starts_with("async fn get_stock("), "{}", g.code);
    assert_eq!(g.code.lines().count(), 4);
    assert_eq!(
        f("svc_grpc::<InventoryService as Inventory>::reserve")
            .code
            .lines()
            .count(),
        7
    );
    // the generated code in svc-proto is excluded by atlas.toml
    assert!(a.base.functions.iter().all(|f| f.krate != "svc-proto"));
    let ids: Vec<&str> = a.base.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids.len(), 23, "{ids:?}");
    assert_eq!(r.functions, 23);
    assert_eq!(r.tests, 1);
}

#[test]
fn registrations_middleware_and_calls_between_services() {
    let (a, r) = built();
    let e = |from: &str, to: &str| {
        a.base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
            .map(|e| (e.kind.as_str(), e.conf.is_some(), e.via.as_deref()))
    };
    // registering a handler is not a call; configure(f) runs f, so it is one
    assert_eq!(e("svc_web::routes", "svc_web::health"), None);
    assert_eq!(e("svc_web::routes", "svc_web::list_orders"), None);
    assert_eq!(e("svc_web::admin::routes", "svc_web::admin::restock"), None);
    assert_eq!(
        e("svc_web::admin::routes", "svc_web::admin::require_staff"),
        None
    );
    assert_eq!(
        e("svc_web::routes", "svc_web::admin::routes"),
        Some(("call", false, None))
    );
    assert_eq!(
        e("svc_web::main", "svc_web::routes"),
        Some(("call", false, None))
    );
    // wrap() on scope("/admin") runs before both handlers registered on it
    for h in ["restock", "clear_stock"] {
        assert_eq!(
            e(
                &format!("svc_web::admin::{h}"),
                "svc_web::admin::require_staff"
            ),
            Some(("mw", false, None))
        );
    }
    assert_eq!(
        e("svc_web::get_order", "svc_web::admin::require_staff"),
        None
    );
    // the generated client's calls reach the service methods
    assert_eq!(
        e(
            "svc_web::stock_of",
            "svc_grpc::<InventoryService as Inventory>::get_stock"
        ),
        Some(("net", true, Some("gRPC Inventory.GetStock ⇢")))
    );
    assert_eq!(
        e(
            "svc_web::reserve",
            "svc_grpc::<InventoryService as Inventory>::reserve"
        ),
        Some(("net", true, Some("gRPC Inventory.Reserve ⇢")))
    );
    // calls inside a #[get] handler and an async_trait method
    assert_eq!(
        e("svc_web::get_order", "svc_web::stock_of"),
        Some(("call", false, None))
    );
    assert_eq!(
        e(
            "svc_grpc::<InventoryService as Inventory>::reserve",
            "svc_core::Stock::take"
        ),
        Some(("call", false, None))
    );
    let kinds: Vec<(&str, usize)> = r.edges.iter().map(|(k, n)| (k.as_str(), *n)).collect();
    assert_eq!(kinds, [("call", 13), ("mw", 2), ("net", 2)]);
    assert_eq!(r.inferred_edges, 2);
}
