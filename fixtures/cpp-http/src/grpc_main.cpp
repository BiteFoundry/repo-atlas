// gRPC front: Inventory on the sync API, Billing on the callback API (proto/shop.proto).
#include <grpcpp/grpcpp.h>

#include <cstdio>
#include <memory>
#include <string>

#include "shop.grpc.pb.h"
#include "store.hpp"

namespace front_grpc {

using shop::v1::ChargeReply;
using shop::v1::ChargeRequest;
using shop::v1::Delivery;
using shop::v1::RestockReply;
using shop::v1::StockReply;
using shop::v1::StockRequest;

class InventoryImpl final : public shop::v1::Inventory::Service {
 public:
  ::grpc::Status GetStock(::grpc::ServerContext *, const StockRequest *request, StockReply *reply) override {
    reply->set_sku(request->sku());
    reply->set_count(lookup(request->sku()));
    return ::grpc::Status::OK;
  }
  ::grpc::Status WatchStock(::grpc::ServerContext *context, const StockRequest *request,
                            ::grpc::ServerWriter<StockReply> *writer) override;
  ::grpc::Status Restock(::grpc::ServerContext *context, ::grpc::ServerReader<Delivery> *reader,
                         RestockReply *reply) override;
  // Track is not overridden: the generated Service answers UNIMPLEMENTED.

  // Not a service method.
  int lookup(const std::string &sku) const { return shop::demo_store().stock(sku); }
};

::grpc::Status InventoryImpl::WatchStock(::grpc::ServerContext *, const StockRequest *request,
                                         ::grpc::ServerWriter<StockReply> *writer) {
  StockReply reply;
  reply.set_sku(request->sku());
  reply.set_count(lookup(request->sku()));
  writer->Write(reply);
  return ::grpc::Status::OK;
}

::grpc::Status InventoryImpl::Restock(::grpc::ServerContext *, ::grpc::ServerReader<Delivery> *reader,
                                      RestockReply *reply) {
  Delivery d;
  int total = 0;
  while (reader->Read(&d)) {
    shop::demo_store().restock(d.sku(), d.count());
    total += d.count();
  }
  reply->set_total(total);
  return ::grpc::Status::OK;
}

class BillingImpl final : public shop::v1::Billing::CallbackService {
 public:
  ::grpc::ServerUnaryReactor *Charge(::grpc::CallbackServerContext *context, const ChargeRequest *request,
                                     ChargeReply *reply) override {
    reply->set_ok(request->cents() > 0);
    auto *reactor = context->DefaultReactor();
    reactor->Finish(::grpc::Status::OK);
    return reactor;
  }
  ::grpc::ServerWriteReactor<ChargeReply> *History(::grpc::CallbackServerContext *context,
                                                  const ChargeRequest *request) override;
  // Refund is not overridden.
};

class HistoryWriter : public ::grpc::ServerWriteReactor<ChargeReply> {
 public:
  explicit HistoryWriter(const std::string &order) {
    reply_.set_ok(!order.empty());
    StartWrite(&reply_);
    Finish(::grpc::Status::OK);
  }

 private:
  ChargeReply reply_;
};

::grpc::ServerWriteReactor<ChargeReply> *BillingImpl::History(::grpc::CallbackServerContext *,
                                                              const ChargeRequest *request) {
  return new HistoryWriter(request->order());
}

// A test double of the client's stub: GetStock here is a client call, not a service method.
class FakeInventoryStub : public shop::v1::Inventory::StubInterface {
 public:
  ::grpc::Status GetStock(::grpc::ClientContext *, const StockRequest &request, StockReply *reply) override {
    reply->set_sku(request.sku());
    reply->set_count(7);
    return ::grpc::Status::OK;
  }
};

// Same method name and shape as a service, but not a generated gRPC service.
class LegacyInventory {
 public:
  virtual ~LegacyInventory() = default;
  virtual ::grpc::Status GetStock(::grpc::ServerContext *context, const StockRequest *request, StockReply *reply) = 0;
};

class LegacyInventoryImpl final : public LegacyInventory {
 public:
  ::grpc::Status GetStock(::grpc::ServerContext *, const StockRequest *, StockReply *reply) override {
    reply->set_count(0);
    return ::grpc::Status::OK;
  }
};

// A client call to the Inventory service from the same program.
int remote_stock(shop::v1::Inventory::StubInterface &stub, const std::string &sku) {
  ::grpc::ClientContext ctx;
  StockRequest req;
  req.set_sku(sku);
  StockReply reply;
  return stub.GetStock(&ctx, req, &reply).ok() ? reply.count() : -1;
}

int self_check() {
  int bad = 0;
  InventoryImpl inventory;
  BillingImpl billing;
  ::grpc::ServerContext ctx;
  StockRequest req;
  req.set_sku("a-1");
  StockReply reply;
  bad += !inventory.GetStock(&ctx, &req, &reply).ok() || reply.count() != 5;
  ::grpc::CallbackServerContext cctx;
  ChargeRequest charge;
  charge.set_cents(100);
  ChargeReply charged;
  bad += billing.Charge(&cctx, &charge, &charged) == nullptr || !charged.ok();
  auto channel = ::grpc::CreateChannel("localhost:50051", ::grpc::InsecureChannelCredentials());
  auto stub = shop::v1::Inventory::NewStub(channel);
  bad += remote_stock(*stub, "a-1") != 0;
  FakeInventoryStub fake;
  bad += remote_stock(fake, "a-1") != 7;
  LegacyInventoryImpl legacy;
  bad += !legacy.GetStock(&ctx, &req, &reply).ok();
  std::printf("grpc: %d bad\n", bad);
  return bad;
}

}  // namespace front_grpc

int main() {
  front_grpc::InventoryImpl inventory;
  front_grpc::BillingImpl billing;
  ::grpc::ServerBuilder builder;
  builder.AddListeningPort("0.0.0.0:50051", ::grpc::InsecureServerCredentials());
  builder.RegisterService(&inventory);
  builder.RegisterService(&billing);
  std::unique_ptr<::grpc::Server> server = builder.BuildAndStart();
  if (!server) return 1;
  server->Shutdown();
  return front_grpc::self_check();
}
