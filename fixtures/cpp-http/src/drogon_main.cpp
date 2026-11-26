// Drogon front: an HttpController with a method list, and handlers registered on app().
#include <drogon/drogon.h>

#include <cstdio>
#include <functional>
#include <string>

#include "store.hpp"

using namespace drogon;
using Callback = std::function<void(const HttpResponsePtr &)>;

namespace api {
namespace v1 {

class Orders : public drogon::HttpController<Orders> {
 public:
  METHOD_LIST_BEGIN
  ADD_METHOD_TO(Orders::list, "/orders", Get);
  ADD_METHOD_TO(Orders::create, "/orders", Post, "AuthFilter");
  ADD_METHOD_TO(Orders::show, "/orders/{id}", Get, Head);
  METHOD_ADD(Orders::stats, "/stats", Get);
  METHOD_LIST_END

  void list(const HttpRequestPtr &req, Callback &&callback);
  void create(const HttpRequestPtr &req, Callback &&callback);
  void show(const HttpRequestPtr &req, Callback &&callback, const std::string &id);
  void stats(const HttpRequestPtr &req, Callback &&callback);
  // Not in the method list: not a route.
  void archive(const HttpRequestPtr &req, Callback &&callback);
};

void Orders::list(const HttpRequestPtr &, Callback &&callback) {
  auto res = HttpResponse::newHttpResponse();
  res->setBody(shop::to_json(shop::demo_store().orders()));
  callback(res);
}

void Orders::create(const HttpRequestPtr &, Callback &&callback) {
  auto res = HttpResponse::newHttpResponse();
  res->setBody(std::to_string(shop::demo_store().place("b-2", 1)));
  callback(res);
}

void Orders::show(const HttpRequestPtr &, Callback &&callback, const std::string &id) {
  const shop::Order *o = shop::demo_store().find(std::stoi(id));
  auto res = HttpResponse::newHttpResponse();
  res->setBody(o ? shop::to_json(*o) : "404");
  callback(res);
}

void Orders::stats(const HttpRequestPtr &, Callback &&callback) {
  auto res = HttpResponse::newHttpResponse();
  res->setBody(std::to_string(shop::demo_store().orders().size()));
  callback(res);
}

void Orders::archive(const HttpRequestPtr &, Callback &&callback) {
  shop::demo_store().clear();
  callback(HttpResponse::newHttpResponse());
}

}  // namespace v1
}  // namespace api

namespace front_drogon {

void metrics(const HttpRequestPtr &, Callback &&callback) {
  auto res = HttpResponse::newHttpResponse();
  res->setBody("stock " + std::to_string(shop::demo_store().stock("b-2")));
  callback(res);
}

void echo(const HttpRequestPtr &req, Callback &&callback) {
  auto res = HttpResponse::newHttpResponse();
  res->setBody(req->path());
  callback(res);
}

// Its registerHandler is not Drogon's: not a route.
class Hooks {
 public:
  void registerHandler(const std::string &path, int priority) {
    path_ = path;
    priority_ = priority;
  }
  int priority() const { return priority_; }

 private:
  std::string path_;
  int priority_ = 0;
};

void install_handlers(Hooks &hooks) {
  app().registerHandler("/health", [](const HttpRequestPtr &, Callback &&callback) {
    auto res = HttpResponse::newHttpResponse();
    res->setBody("ok");
    callback(res);
  }, {Get});
  app().registerHandler("/metrics", &metrics, {Get, "LocalOnly"});
  app().registerHandler("/echo", [](const HttpRequestPtr &req, Callback &&callback) { echo(req, std::move(callback)); });
  hooks.registerHandler("/reset", 1);
}

int self_check() {
  int bad = 0;
  bad += app().handle(Post, "/orders") != "1";
  bad += app().handle(Get, "/orders/1") != shop::to_json(*shop::demo_store().find(1));
  bad += app().handle(Get, "/api/v1/Orders/stats") != "1";
  bad += app().handle(Get, "/health") != "ok";
  bad += app().handle(Get, "/metrics") != "stock 1";
  bad += app().handle(Put, "/echo") != "/echo";
  std::printf("drogon: %d bad\n", bad);
  return bad;
}

}  // namespace front_drogon

int main() {
  front_drogon::Hooks hooks;
  front_drogon::install_handlers(hooks);
  app().run();
  return front_drogon::self_check() + (hooks.priority() != 1);
}
