//! fixtures/extract-svc: a committed index of a small workspace with a tonic gRPC server (unary
//! and streaming methods, periodic jobs) and an actix-web front, and the data it must give. The expected values below are read from the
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
    let timer = "내부 트리거";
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
            ("GET /health", http, "GET", "svc_web::health", at(WEB, 29)),
            ("GET /version", http, "GET", "svc_web::version", at(WEB, 30)),
            (
                "GET /api/orders/{sku}",
                http,
                "GET",
                "svc_web::get_order",
                at(WEB, 33)
            ),
            (
                "GET /api/orders",
                http,
                "GET",
                "svc_web::list_orders",
                at(WEB, 36)
            ),
            (
                "POST /api/orders",
                http,
                "POST",
                "svc_web::create_order",
                at(WEB, 37)
            ),
            ("ANY /ping", http, "ANY", "svc_web::ping", at(WEB, 41)),
            // the impl of the generated inventory_server::Inventory trait: unary, server streaming,
            // client streaming (Request<Streaming<_>>) and bidirectional methods alike
            (
                "gRPC Inventory.GetStock",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::get_stock",
                at(GRPC, 21)
            ),
            (
                "gRPC Inventory.Reserve",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::reserve",
                at(GRPC, 27)
            ),
            (
                "gRPC Inventory.WatchStock",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::watch_stock",
                at(GRPC, 38)
            ),
            (
                "gRPC Inventory.Restock",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::restock",
                at(GRPC, 44)
            ),
            (
                "gRPC Inventory.Track",
                "gRPC",
                "gRPC",
                "svc_grpc::<InventoryService as Inventory>::track",
                at(GRPC, 56)
            ),
            // spawned functions that loop on a timer; reg is where they are spawned
            (
                "TIMER svc_grpc::report_stock",
                timer,
                "TIMER",
                "svc_grpc::report_stock",
                at(GRPC, 74)
            ),
            (
                "TIMER svc_grpc::warn_low_stock",
                timer,
                "TIMER",
                "svc_grpc::warn_low_stock",
                at(GRPC, 75)
            ),
            (
                "TIMER svc_web::log_uptime",
                timer,
                "TIMER",
                "svc_web::log_uptime",
                at(WEB, 20)
            ),
            (
                "TIMER svc_web::follow_window",
                timer,
                "TIMER",
                "svc_web::follow_window",
                at(WEB, 21)
            ),
            (
                "bin:svc-grpc",
                "실행 파일",
                "BIN",
                "svc_grpc::main",
                at(GRPC, 70)
            ),
            (
                "bin:svc-web",
                "실행 파일",
                "BIN",
                "svc_web::main",
                at(WEB, 17)
            ),
        ]
    );
    let labels: Vec<&str> = a.base.commands.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels[8..17],
        [
            "Inventory.GetStock",
            "Inventory.Reserve",
            "Inventory.WatchStock",
            "Inventory.Restock",
            "Inventory.Track",
            // interval(Duration::from_secs(600)), tokio::time::sleep(LOW_STOCK_EVERY) (a constant,
            // so no period), std::thread::sleep(Duration::from_secs(30)),
            // actix_web::rt::time::interval(Duration::from_secs(300))
            "report_stock (10분)",
            "warn_low_stock",
            "log_uptime (30초)",
            "follow_window (5분)"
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
    assert_eq!(
        desc("TIMER svc_grpc::report_stock").as_deref(),
        Some("Prints the units on hand every ten minutes.")
    );
    assert_eq!(
        (r.adapters.routes, r.adapters.rpcs, r.adapters.timers),
        (8, 5, 4)
    );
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
        ("get_order", WEB, 60)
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
        ("InventoryService::get_stock", 21)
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
    for m in ["restock", "track"] {
        let g = f(&format!("svc_grpc::<InventoryService as Inventory>::{m}"));
        assert!(g.code.starts_with(&format!("async fn {m}(")), "{}", g.code);
        assert_eq!(g.code.lines().count(), 8, "{m}");
    }
    // the generated code in svc-proto is excluded by atlas.toml
    assert!(a.base.functions.iter().all(|f| f.krate != "svc-proto"));
    let ids: Vec<&str> = a.base.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids.len(), 34, "{ids:?}");
    assert_eq!(r.functions, 34);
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
    // streaming methods: server (watch_stock), client (restock) and bidirectional (track)
    for (from, method, label) in [
        ("first_count", "watch_stock", "WatchStock"),
        ("send_restock", "restock", "Restock"),
        ("track", "track", "Track"),
    ] {
        let via = format!("gRPC Inventory.{label} ⇢");
        assert_eq!(
            e(
                &format!("svc_web::{from}"),
                &format!("svc_grpc::<InventoryService as Inventory>::{method}")
            ),
            Some(("net", true, Some(via.as_str())))
        );
    }
    // the timers are spawned; what they run is called as usual
    for (from, to) in [
        ("svc_grpc::main", "svc_grpc::report_stock"),
        ("svc_grpc::main", "svc_grpc::warn_low_stock"),
        ("svc_web::main", "svc_web::log_uptime"),
        ("svc_web::main", "svc_web::follow_window"),
    ] {
        assert_eq!(e(from, to), Some(("spawn", false, None)), "{from} → {to}");
    }
    assert_eq!(
        e("svc_web::follow_window", "svc_web::track"),
        Some(("call", false, None))
    );
    assert_eq!(
        e("svc_web::admin::restock", "svc_web::send_restock"),
        Some(("call", false, None))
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
    assert_eq!(kinds, [("call", 23), ("spawn", 4), ("mw", 2), ("net", 5)]);
    assert_eq!(r.inferred_edges, 5);
}
