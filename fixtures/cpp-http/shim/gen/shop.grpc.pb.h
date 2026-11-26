// Written by hand in the shape grpc_cpp_plugin gives for proto/shop.proto, for the repo-atlas
// fixture (method bodies that the plugin puts in shop.grpc.pb.cc are inline here). Real projects
// generate this into the build folder. Per service: the client's StubInterface and Stub, the sync
// Service, WithCallbackMethod_<Method> templates and the CallbackService typedef over them, and
// (Ledger, C3-5) WithAsyncMethod_<Method> templates with RequestX and the AsyncService typedef.
#pragma once

#include <grpcpp/grpcpp.h>

#include <memory>

#include "shop.pb.h"

namespace shop {
namespace v1 {

class Inventory final {
 public:
  static constexpr char const *service_full_name() { return "shop.v1.Inventory"; }
  class StubInterface {
   public:
    virtual ~StubInterface() {}
    virtual ::grpc::Status GetStock(::grpc::ClientContext *context, const ::shop::v1::StockRequest &request,
                                    ::shop::v1::StockReply *response) = 0;
  };
  class Stub final : public StubInterface {
   public:
    explicit Stub(const std::shared_ptr<::grpc::Channel> &channel) : channel_(channel) {}
    ::grpc::Status GetStock(::grpc::ClientContext *, const ::shop::v1::StockRequest &request,
                            ::shop::v1::StockReply *response) override {
      response->set_sku(request.sku());
      return ::grpc::Status::OK;
    }

   private:
    std::shared_ptr<::grpc::Channel> channel_;
  };
  static std::unique_ptr<Stub> NewStub(const std::shared_ptr<::grpc::Channel> &channel) {
    return std::make_unique<Stub>(channel);
  }

  class Service : public ::grpc::Service {
   public:
    Service() {}
    virtual ~Service() {}
    virtual ::grpc::Status GetStock(::grpc::ServerContext *, const ::shop::v1::StockRequest *,
                                    ::shop::v1::StockReply *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::Status WatchStock(::grpc::ServerContext *, const ::shop::v1::StockRequest *,
                                      ::grpc::ServerWriter<::shop::v1::StockReply> *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::Status Restock(::grpc::ServerContext *, ::grpc::ServerReader<::shop::v1::Delivery> *,
                                   ::shop::v1::RestockReply *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::Status Track(::grpc::ServerContext *,
                                 ::grpc::ServerReaderWriter<::shop::v1::StockReply, ::shop::v1::StockRequest> *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
  };
};

class Billing final {
 public:
  static constexpr char const *service_full_name() { return "shop.v1.Billing"; }
  class Service : public ::grpc::Service {
   public:
    Service() {}
    virtual ~Service() {}
    virtual ::grpc::Status Charge(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                                  ::shop::v1::ChargeReply *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::Status Refund(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                                  ::shop::v1::ChargeReply *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::Status History(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                                   ::grpc::ServerWriter<::shop::v1::ChargeReply> *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
  };
  template <class BaseClass>
  class WithCallbackMethod_Charge : public BaseClass {
   public:
    // disable synchronous version of this method
    ::grpc::Status Charge(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                          ::shop::v1::ChargeReply *) override {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::ServerUnaryReactor *Charge(::grpc::CallbackServerContext *, const ::shop::v1::ChargeRequest *,
                                               ::shop::v1::ChargeReply *) {
      return nullptr;
    }
  };
  template <class BaseClass>
  class WithCallbackMethod_Refund : public BaseClass {
   public:
    ::grpc::Status Refund(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                          ::shop::v1::ChargeReply *) override {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::ServerUnaryReactor *Refund(::grpc::CallbackServerContext *, const ::shop::v1::ChargeRequest *,
                                               ::shop::v1::ChargeReply *) {
      return nullptr;
    }
  };
  template <class BaseClass>
  class WithCallbackMethod_History : public BaseClass {
   public:
    ::grpc::Status History(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                           ::grpc::ServerWriter<::shop::v1::ChargeReply> *) override {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::ServerWriteReactor<::shop::v1::ChargeReply> *History(::grpc::CallbackServerContext *,
                                                                         const ::shop::v1::ChargeRequest *) {
      return nullptr;
    }
  };
  typedef WithCallbackMethod_Charge<WithCallbackMethod_Refund<WithCallbackMethod_History<Service>>> CallbackService;
};

class Ledger final {
 public:
  static constexpr char const *service_full_name() { return "shop.v1.Ledger"; }
  class StubInterface {
   public:
    virtual ~StubInterface() {}
    virtual std::unique_ptr<::grpc::ClientAsyncResponseReader<::shop::v1::ChargeReply>> PrepareAsyncTotal(
        ::grpc::ClientContext *context, const ::shop::v1::ChargeRequest &request, ::grpc::CompletionQueue *cq) = 0;
  };
  class Stub final : public StubInterface {
   public:
    explicit Stub(const std::shared_ptr<::grpc::Channel> &channel) : channel_(channel) {}
    std::unique_ptr<::grpc::ClientAsyncResponseReader<::shop::v1::ChargeReply>> PrepareAsyncTotal(
        ::grpc::ClientContext *, const ::shop::v1::ChargeRequest &, ::grpc::CompletionQueue *cq) override {
      return std::make_unique<::grpc::ClientAsyncResponseReader<::shop::v1::ChargeReply>>(cq);
    }

   private:
    std::shared_ptr<::grpc::Channel> channel_;
  };
  static std::unique_ptr<Stub> NewStub(const std::shared_ptr<::grpc::Channel> &channel) {
    return std::make_unique<Stub>(channel);
  }

  class Service : public ::grpc::Service {
   public:
    Service() {}
    virtual ~Service() {}
    virtual ::grpc::Status Append(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                                  ::shop::v1::ChargeReply *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    virtual ::grpc::Status Total(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                                 ::shop::v1::ChargeReply *) {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
  };
  template <class BaseClass>
  class WithAsyncMethod_Append : public BaseClass {
   public:
    // disable synchronous version of this method
    ::grpc::Status Append(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                          ::shop::v1::ChargeReply *) override {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    void RequestAppend(::grpc::ServerContext *, ::shop::v1::ChargeRequest *,
                       ::grpc::ServerAsyncResponseWriter<::shop::v1::ChargeReply> *, ::grpc::CompletionQueue *,
                       ::grpc::ServerCompletionQueue *notification_cq, void *tag) {
      notification_cq->Queue(tag);
    }
  };
  template <class BaseClass>
  class WithAsyncMethod_Total : public BaseClass {
   public:
    ::grpc::Status Total(::grpc::ServerContext *, const ::shop::v1::ChargeRequest *,
                         ::shop::v1::ChargeReply *) override {
      return ::grpc::Status(::grpc::StatusCode::UNIMPLEMENTED, "");
    }
    void RequestTotal(::grpc::ServerContext *, ::shop::v1::ChargeRequest *,
                      ::grpc::ServerAsyncResponseWriter<::shop::v1::ChargeReply> *, ::grpc::CompletionQueue *,
                      ::grpc::ServerCompletionQueue *notification_cq, void *tag) {
      notification_cq->Queue(tag);
    }
  };
  typedef WithAsyncMethod_Append<WithAsyncMethod_Total<Service>> AsyncService;
};

}  // namespace v1
}  // namespace shop
