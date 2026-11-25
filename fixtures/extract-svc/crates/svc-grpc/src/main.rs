//! The inventory gRPC server.
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use svc_core::Stock;
use svc_proto::inventory_server::{Inventory, InventoryServer};
use svc_proto::{ReserveReply, ReserveRequest, StockReply, StockRequest};
use tonic::codegen::tokio_stream::{self, Stream};
use tonic::{Request, Response, Status, Streaming};

type Replies = Pin<Box<dyn Stream<Item = Result<StockReply, Status>> + Send>>;

#[derive(Default)]
struct InventoryService {
    stock: Arc<Stock>,
}

#[tonic::async_trait]
impl Inventory for InventoryService {
    /// Units on hand for one SKU.
    async fn get_stock(&self, request: Request<StockRequest>) -> Result<Response<StockReply>, Status> {
        let sku = request.into_inner().sku;
        Ok(Response::new(reply(&self.stock, &sku)))
    }

    /// Takes units out of stock for an order.
    async fn reserve(&self, request: Request<ReserveRequest>) -> Result<Response<ReserveReply>, Status> {
        let r = request.into_inner();
        match self.stock.take(&r.sku, r.units) {
            Ok(left) => Ok(Response::new(ReserveReply { left })),
            Err(e) => Err(Status::failed_precondition(e)),
        }
    }

    type WatchStockStream = Replies;

    /// The count now, as a stream of one reply.
    async fn watch_stock(&self, request: Request<StockRequest>) -> Result<Response<Self::WatchStockStream>, Status> {
        let first = reply(&self.stock, &request.into_inner().sku);
        Ok(Response::new(Box::pin(tokio_stream::iter([Ok(first)]))))
    }

    /// Puts back the units of a stream of deliveries.
    async fn restock(&self, request: Request<Streaming<ReserveRequest>>) -> Result<Response<ReserveReply>, Status> {
        let mut deliveries = request.into_inner();
        let mut left = 0;
        while let Some(d) = deliveries.message().await? {
            left = self.stock.add(&d.sku, d.units);
        }
        Ok(Response::new(ReserveReply { left }))
    }

    type TrackStream = Replies;

    /// One count for each SKU asked for.
    async fn track(&self, request: Request<Streaming<StockRequest>>) -> Result<Response<Self::TrackStream>, Status> {
        let mut asks = request.into_inner();
        let mut replies = Vec::new();
        while let Some(a) = asks.message().await? {
            replies.push(Ok(reply(&self.stock, &a.sku)));
        }
        Ok(Response::new(Box::pin(tokio_stream::iter(replies))))
    }
}

fn reply(stock: &Stock, sku: &str) -> StockReply {
    StockReply { sku: sku.to_string(), units: stock.units(sku) }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr = "127.0.0.1:50051".parse()?;
    let service = InventoryService::default();
    tokio::spawn(report_stock(service.stock.clone()));
    tokio::spawn(warn_low_stock(service.stock.clone()));
    tonic::transport::Server::builder()
        .add_service(InventoryServer::new(service))
        .serve(addr)
        .await?;
    Ok(())
}

/// Prints the units on hand every ten minutes.
async fn report_stock(stock: Arc<Stock>) {
    let mut tick = tokio::time::interval(Duration::from_secs(600));
    loop {
        tick.tick().await;
        println!("{} units on hand", stock.total());
    }
}

const LOW_STOCK_EVERY: Duration = Duration::from_secs(90);

/// Warns when the best seller runs low.
async fn warn_low_stock(stock: Arc<Stock>) {
    loop {
        tokio::time::sleep(LOW_STOCK_EVERY).await;
        if stock.units("a-1") < 5 {
            println!("a-1 is running low");
        }
    }
}
