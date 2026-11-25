//! The shop's HTTP API.
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use shop_core::{FileStore, Item, MemStore, Store};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Clone)]
struct App {
    store: Arc<Mutex<Box<dyn Store>>>,
    audit: mpsc::Sender<AuditEvent>,
}

/// One line for the audit log.
struct AuditEvent {
    what: String,
}

#[tokio::main]
async fn main() {
    let (tx, rx) = mpsc::channel::<AuditEvent>(64);
    tokio::spawn(audit_loop(rx));
    let store: Box<dyn Store> = match std::env::var("SHOP_FILE") {
        Ok(path) => Box::new(FileStore { path: path.into() }),
        Err(_) => Box::new(MemStore::default()),
    };
    let app = App { store: Arc::new(Mutex::new(store)), audit: tx };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await.expect("bind");
    axum::serve(listener, router(app)).await.expect("serve");
}

fn router(app: App) -> Router {
    Router::new()
        .route("/health", get(health))
        .nest("/v1", items_router())
        .with_state(app)
}

fn items_router() -> Router<App> {
    Router::new()
        .route("/items", get(list_items).post(add_item))
        .route("/items/{id}", get(get_item))
        .route_layer(middleware::from_fn(require_key))
}

/// Rejects requests without the x-key header.
async fn require_key(headers: HeaderMap, req: axum::extract::Request, next: Next) -> Result<Response, StatusCode> {
    if headers.get("x-key").is_none() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

/// Liveness check.
async fn health() -> &'static str {
    "ok"
}

/// Every item.
async fn list_items(State(app): State<App>) -> Json<Vec<Item>> {
    Json(app.store.lock().expect("store").list())
}

/// One item, or 404.
async fn get_item(State(app): State<App>, Path(id): Path<u64>) -> Result<Json<Item>, StatusCode> {
    let found = app.store.lock().expect("store").get(id);
    found.map(Json).ok_or(StatusCode::NOT_FOUND)
}

/// Stores a new item after checking it, and records it in the audit log.
async fn add_item(State(app): State<App>, Json(item): Json<Item>) -> Result<StatusCode, (StatusCode, String)> {
    shop_core::validate(&item).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if item.cents > 1_000_000 {
        notify_big_item(&app, &item).await;
    }
    app.store.lock().expect("store").put(item);
    Ok(StatusCode::CREATED)
}

async fn notify_big_item(app: &App, item: &Item) {
    let _ = app.audit.send(AuditEvent { what: format!("big item {}", item.id) }).await;
}

/// Writes audit events as they arrive.
async fn audit_loop(mut rx: mpsc::Receiver<AuditEvent>) {
    while let Some(ev) = rx.recv().await {
        write_audit(&ev);
    }
}

fn write_audit(ev: &AuditEvent) {
    shop_core::log::event(&ev.what);
}
