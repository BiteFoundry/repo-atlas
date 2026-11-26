// Stand-in for gRPC C++ (grpcpp) written for the repo-atlas fixture (not the library's code). It
// keeps only the names the generated code and the servers use: grpc::Service, Status, the sync
// ServerContext, ServerReader, ServerWriter, ServerReaderWriter, the callback
// CallbackServerContext and reactors, ServerBuilder, and the client's ClientContext and Channel.
// For the async API (C3-5): CompletionQueue, ServerCompletionQueue, ServerAsyncResponseWriter and
// ClientAsyncResponseReader. Nothing is sent over a network.
#pragma once

#include <memory>
#include <string>
#include <utility>
#include <vector>

namespace grpc {

enum StatusCode { OK = 0, NOT_FOUND = 5, UNIMPLEMENTED = 12 };

class Status {
 public:
  Status() = default;
  Status(StatusCode code, std::string message) : code_(code), message_(std::move(message)) {}
  bool ok() const { return code_ == StatusCode::OK; }
  StatusCode error_code() const { return code_; }
  static const Status OK;

 private:
  StatusCode code_ = StatusCode::OK;
  std::string message_;
};
inline const Status Status::OK{};

class ServerContext {};
class ClientContext {};

template <class R>
class ServerReader {
 public:
  explicit ServerReader(std::vector<R> items) : items_(std::move(items)) {}
  bool Read(R *msg) {
    if (next_ == items_.size()) return false;
    *msg = items_[next_++];
    return true;
  }

 private:
  std::vector<R> items_;
  std::size_t next_ = 0;
};

template <class W>
class ServerWriter {
 public:
  bool Write(const W &msg) {
    written.push_back(msg);
    return true;
  }
  std::vector<W> written;
};

template <class W, class R>
class ServerReaderWriter : public ServerReader<R>, public ServerWriter<W> {
 public:
  explicit ServerReaderWriter(std::vector<R> items) : ServerReader<R>(std::move(items)) {}
};

class ServerUnaryReactor {
 public:
  void Finish(Status s) { status = std::move(s); }
  Status status;
};

template <class W>
class ServerWriteReactor {
 public:
  virtual ~ServerWriteReactor() = default;
  void StartWrite(const W *msg) { written.push_back(*msg); }
  void Finish(Status s) { status = std::move(s); }
  std::vector<W> written;
  Status status;
};

class CallbackServerContext {
 public:
  ServerUnaryReactor *DefaultReactor() { return &reactor_; }

 private:
  ServerUnaryReactor reactor_;
};

class Service {
 public:
  virtual ~Service() = default;
};

// Tags come back from Next in the order they were queued (here, at once).
class CompletionQueue {
 public:
  bool Next(void **tag, bool *ok) {
    if (pending_.empty()) return false;
    *tag = pending_.front();
    pending_.erase(pending_.begin());
    *ok = true;
    return true;
  }
  void Queue(void *tag) { pending_.push_back(tag); }
  void Shutdown() {}

 private:
  std::vector<void *> pending_;
};

class ServerCompletionQueue : public CompletionQueue {};

template <class W>
class ServerAsyncResponseWriter {
 public:
  explicit ServerAsyncResponseWriter(ServerContext *) {}
  void Finish(const W &msg, const Status &s, void *) {
    reply = msg;
    status = s;
  }
  W reply;
  Status status;
};

template <class R>
class ClientAsyncResponseReader {
 public:
  explicit ClientAsyncResponseReader(CompletionQueue *cq) : cq_(cq) {}
  void StartCall() {}
  void Finish(R *, Status *status, void *tag) {
    *status = Status::OK;
    cq_->Queue(tag);
  }

 private:
  CompletionQueue *cq_;
};

class ServerCredentials {};
inline std::shared_ptr<ServerCredentials> InsecureServerCredentials() { return std::make_shared<ServerCredentials>(); }

class Server {
 public:
  void Wait() {}
  void Shutdown() {}
};

class ServerBuilder {
 public:
  ServerBuilder &AddListeningPort(const std::string &addr, std::shared_ptr<ServerCredentials> creds) {
    (void)creds;
    addr_ = addr;
    return *this;
  }
  ServerBuilder &RegisterService(Service *service) {
    services_.push_back(service);
    return *this;
  }
  std::unique_ptr<ServerCompletionQueue> AddCompletionQueue() { return std::make_unique<ServerCompletionQueue>(); }
  std::unique_ptr<Server> BuildAndStart() { return services_.empty() ? nullptr : std::make_unique<Server>(); }

 private:
  std::string addr_;
  std::vector<Service *> services_;
};

class Channel {};
class ChannelCredentials {};
inline std::shared_ptr<ChannelCredentials> InsecureChannelCredentials() { return std::make_shared<ChannelCredentials>(); }
inline std::shared_ptr<Channel> CreateChannel(const std::string &target, std::shared_ptr<ChannelCredentials> creds) {
  (void)target;
  (void)creds;
  return std::make_shared<Channel>();
}

}  // namespace grpc
