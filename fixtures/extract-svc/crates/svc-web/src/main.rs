//! The shop's web front: orders over HTTP, stock through the inventory service.
use actix_web::{App, HttpResponse, HttpServer, Responder, get, web};
use serde::Deserialize;
use std::time::{Duration, Instant};
use svc_core::check_sku;
use svc_proto::inventory_client::InventoryClient;
use svc_proto::{ReserveRequest, StockRequest};
use tonic::codegen::tokio_stream;
use tonic::transport::Channel;

mod admin;

const INVENTORY: &str = "http://127.0.0.1:50051";
/// The SKUs in the shop window.
const WINDOW: [&str; 2] = ["a-1", "b-2"];

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let started = Instant::now();
    std::thread::spawn(move || log_uptime(started));
    actix_web::rt::spawn(follow_window());
    HttpServer::new(|| App::new().configure(routes))
        .bind(("127.0.0.1", 8080))?
        .run()
        .await
}

fn routes(cfg: &mut web::ServiceConfig) {
    cfg.service(health)
        .route("/version", web::get().to(version))
        .service(
            web::scope("/api")
                .service(get_order)
                .service(
                    web::resource("/orders")
                        .route(web::get().to(list_orders))
                        .route(web::post().to(create_order)),
                )
                .configure(admin::routes),
        )
        .service(web::resource("/ping").to(ping));
}

/// Liveness check.
#[get("/health")]
async fn health() -> impl Responder {
    "ok"
}

/// The build's version.
async fn version() -> impl Responder {
    env!("CARGO_PKG_VERSION")
}

async fn ping() -> HttpResponse {
    HttpResponse::NoContent().finish()
}

/// Units on hand for one SKU.
#[get("/orders/{sku}")]
async fn get_order(sku: web::Path<String>) -> HttpResponse {
    match stock_of(&sku).await {
        Ok(n) => HttpResponse::Ok().body(format!("{sku}: {n}")),
        Err(e) => HttpResponse::BadGateway().body(e),
    }
}

/// Every order (none are kept yet).
async fn list_orders() -> HttpResponse {
    HttpResponse::Ok().body("[]")
}

#[derive(Deserialize)]
struct NewOrder {
    sku: String,
    units: u32,
}

/// Reserves stock for a new order.
async fn create_order(order: web::Json<NewOrder>) -> HttpResponse {
    if let Err(e) = check_sku(&order.sku) {
        return HttpResponse::BadRequest().body(e);
    }
    match reserve(&order.sku, order.units).await {
        Ok(left) => HttpResponse::Created().body(format!("{left} left")),
        Err(e) => HttpResponse::Conflict().body(e),
    }
}

async fn inventory() -> Result<InventoryClient<Channel>, String> {
    let channel = Channel::from_static(INVENTORY).connect().await.map_err(|e| e.to_string())?;
    Ok(InventoryClient::new(channel))
}

async fn stock_of(sku: &str) -> Result<u32, String> {
    let mut client = inventory().await?;
    let reply = client
        .get_stock(StockRequest { sku: sku.to_string() })
        .await
        .map_err(|s| s.message().to_string())?;
    Ok(reply.into_inner().units)
}

async fn reserve(sku: &str, units: u32) -> Result<u32, String> {
    let mut client = inventory().await?;
    let reply = client
        .reserve(ReserveRequest { sku: sku.to_string(), units })
        .await
        .map_err(|s| s.message().to_string())?;
    Ok(reply.into_inner().left)
}

/// Puts units of a SKU back through the inventory service.
async fn send_restock(sku: &str, units: u32) -> Result<u32, String> {
    let mut client = inventory().await?;
    let deliveries = [ReserveRequest { sku: sku.to_string(), units }];
    let reply = client
        .restock(tokio_stream::iter(deliveries))
        .await
        .map_err(|s| s.message().to_string())?;
    Ok(reply.into_inner().left)
}

async fn track(skus: &[&str]) -> Result<Vec<u32>, String> {
    let mut client = inventory().await?;
    let asks: Vec<StockRequest> = skus.iter().map(|s| StockRequest { sku: s.to_string() }).collect();
    let mut replies = client
        .track(tokio_stream::iter(asks))
        .await
        .map_err(|s| s.message().to_string())?
        .into_inner();
    let mut units = Vec::new();
    while let Some(r) = replies.message().await.map_err(|s| s.message().to_string())? {
        units.push(r.units);
    }
    Ok(units)
}

async fn first_count(sku: &str) -> Result<u32, String> {
    let mut client = inventory().await?;
    let mut replies = client
        .watch_stock(StockRequest { sku: sku.to_string() })
        .await
        .map_err(|s| s.message().to_string())?
        .into_inner();
    match replies.message().await.map_err(|s| s.message().to_string())? {
        Some(r) => Ok(r.units),
        None => Err(format!("{sku}: no count")),
    }
}

/// Prints the shop window's counts every five minutes.
async fn follow_window() {
    let mut tick = actix_web::rt::time::interval(Duration::from_secs(300));
    loop {
        tick.tick().await;
        println!("window {:?}, best seller {:?}", track(&WINDOW).await, first_count(WINDOW[0]).await);
    }
}

/// Prints how long the front has been up, every 30 seconds.
fn log_uptime(started: Instant) {
    loop {
        std::thread::sleep(Duration::from_secs(30));
        println!("up {}s", started.elapsed().as_secs());
    }
}
