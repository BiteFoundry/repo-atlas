//! The messages and service code of proto/inventory.proto, checked in so that building needs no
//! protoc. The messages are written as prost-build writes them; inventory.rs is the output of
//! tonic-build 0.14.9's manual builder (`tonic_build::manual`) for the Inventory service.

mod inventory;

pub use inventory::{inventory_client, inventory_server};

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct StockRequest {
    #[prost(string, tag = "1")]
    pub sku: ::prost::alloc::string::String,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct StockReply {
    #[prost(string, tag = "1")]
    pub sku: ::prost::alloc::string::String,
    #[prost(uint32, tag = "2")]
    pub units: u32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ReserveRequest {
    #[prost(string, tag = "1")]
    pub sku: ::prost::alloc::string::String,
    #[prost(uint32, tag = "2")]
    pub units: u32,
}

#[derive(Clone, Copy, PartialEq, ::prost::Message)]
pub struct ReserveReply {
    #[prost(uint32, tag = "1")]
    pub left: u32,
}
