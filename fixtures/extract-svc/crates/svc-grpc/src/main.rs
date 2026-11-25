//! The inventory gRPC server.
use std::pin::Pin;
use std::sync::Arc;
use svc_core::Stock;
use svc_proto::inventory_server::{Inventory, InventoryServer};
use svc_proto::{ReserveReply, ReserveRequest, StockReply, StockRequest};
use tonic::codegen::tokio_stream::{self, Stream};
use tonic::{Request, Response, Status};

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

    type WatchStockStream = Pin<Box<dyn Stream<Item = Result<StockReply, Status>> + Send>>;

    /// The count now, as a stream of one reply.
    async fn watch_stock(&self, request: Request<StockRequest>) -> Result<Response<Self::WatchStockStream>, Status> {
        let first = reply(&self.stock, &request.into_inner().sku);
        Ok(Response::new(Box::pin(tokio_stream::iter([Ok(first)]))))
    }
}

fn reply(stock: &Stock, sku: &str) -> StockReply {
    StockReply { sku: sku.to_string(), units: stock.units(sku) }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr = "127.0.0.1:50051".parse()?;
    tonic::transport::Server::builder()
        .add_service(InventoryServer::new(InventoryService::default()))
        .serve(addr)
        .await?;
    Ok(())
}
