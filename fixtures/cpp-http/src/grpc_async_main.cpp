// gRPC async server (C3-5): the generated Ledger::AsyncService has no methods to override; each
// call object asks for its method with RequestX on a completion queue and answers when the queue
// gives its tag back. An async client asks for Ledger.Total with PrepareAsyncTotal.
#include <grpcpp/grpcpp.h>

#include <cstdio>
#include <memory>

#include "shop.grpc.pb.h"
#include "store.hpp"

namespace ledger_async {

using shop::v1::ChargeReply;
using shop::v1::ChargeRequest;
using shop::v1::Ledger;

class Call {
 public:
  virtual ~Call() = default;
  virtual void Proceed() = 0;
};

class AppendCall final : public Call {
 public:
  AppendCall(Ledger::AsyncService *service, grpc::ServerCompletionQueue *cq)
      : service_(service), cq_(cq), responder_(&ctx_) {
    Proceed();
  }

  // Asks for the next Append, then places the order it carries.
  void Proceed() override {
    if (state_ == kCreate) {
      state_ = kProcess;
      service_->RequestAppend(&ctx_, &request_, &responder_, cq_, cq_, this);
    } else if (state_ == kProcess) {
      reply_.set_ok(shop::demo_store().place(request_.order(), request_.cents()) != 0);
      state_ = kFinish;
      responder_.Finish(reply_, grpc::Status::OK, this);
    }
  }

 private:
  enum State { kCreate, kProcess, kFinish };
  Ledger::AsyncService *service_;
  grpc::ServerCompletionQueue *cq_;
  grpc::ServerContext ctx_;
  ChargeRequest request_;
  ChargeReply reply_;
  grpc::ServerAsyncResponseWriter<ChargeReply> responder_;
  State state_ = kCreate;
};

class TotalCall final : public Call {
 public:
  TotalCall(Ledger::AsyncService *service, grpc::ServerCompletionQueue *cq)
      : service_(service), cq_(cq), responder_(&ctx_) {
    Proceed();
  }

  // Asks for the next Total, then answers with the stock left.
  void Proceed() override {
    if (state_ == kCreate) {
      state_ = kProcess;
      service_->RequestTotal(&ctx_, &request_, &responder_, cq_, cq_, this);
    } else if (state_ == kProcess) {
      reply_.set_ok(shop::demo_store().stock("a-1") > 0);
      state_ = kFinish;
      responder_.Finish(reply_, grpc::Status::OK, this);
    }
  }

 private:
  enum State { kCreate, kProcess, kFinish };
  Ledger::AsyncService *service_;
  grpc::ServerCompletionQueue *cq_;
  grpc::ServerContext ctx_;
  ChargeRequest request_;
  ChargeReply reply_;
  grpc::ServerAsyncResponseWriter<ChargeReply> responder_;
  State state_ = kCreate;
};

// The completion queue loop: every tag is a call object.
int serve(Ledger::AsyncService *service, grpc::ServerCompletionQueue *cq) {
  AppendCall append(service, cq);
  TotalCall total(service, cq);
  void *tag = nullptr;
  bool ok = false;
  int handled = 0;
  while (cq->Next(&tag, &ok)) {
    static_cast<Call *>(tag)->Proceed();
    handled++;
  }
  return handled;
}

// An async client call of Ledger.Total.
bool ask_total(Ledger::StubInterface &stub) {
  grpc::ClientContext ctx;
  grpc::CompletionQueue cq;
  ChargeRequest req;
  ChargeReply reply;
  grpc::Status status;
  auto rpc = stub.PrepareAsyncTotal(&ctx, req, &cq);
  rpc->StartCall();
  rpc->Finish(&reply, &status, &reply);
  void *tag = nullptr;
  bool ok = false;
  return cq.Next(&tag, &ok) && status.ok();
}

}  // namespace ledger_async

int main() {
  ledger_async::Ledger::AsyncService service;
  grpc::ServerBuilder builder;
  builder.AddListeningPort("0.0.0.0:50052", grpc::InsecureServerCredentials());
  builder.RegisterService(&service);
  std::unique_ptr<grpc::ServerCompletionQueue> cq = builder.AddCompletionQueue();
  std::unique_ptr<grpc::Server> server = builder.BuildAndStart();
  int handled = ledger_async::serve(&service, cq.get());
  auto stub = ledger_async::Ledger::NewStub(grpc::CreateChannel("localhost:50052", grpc::InsecureChannelCredentials()));
  bool asked = ledger_async::ask_total(*stub);
  std::printf("grpc async: %d calls, asked %d\n", handled, asked ? 1 : 0);
  return handled == 2 && asked ? 0 : 1;
}
