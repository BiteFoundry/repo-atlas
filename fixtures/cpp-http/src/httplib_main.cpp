// cpp-httplib front: routes registered on an httplib::Server.
#include <httplib.h>

#include <cstdio>
#include <functional>
#include <string>

#include "store.hpp"

namespace front_httplib {

using httplib::Request;
using httplib::Response;
using namespace std::placeholders;

void list_orders(const Request &, Response &res) {
  res.set_content(shop::to_json(shop::demo_store().orders()), "application/json");
}

void show_order(const Request &req, Response &res) {
  const shop::Order *o = shop::demo_store().find(std::stoi(req.matches.at(0)));
  if (!o) {
    res.status = 404;
    return;
  }
  res.set_content(shop::to_json(*o), "application/json");
}

void stock_of(const std::string &sku, Response &res) {
  res.set_content(std::to_string(shop::demo_store().stock(sku)), "text/plain");
}

void restock_one(const std::string &sku, Response &res) {
  shop::demo_store().restock(sku, 1);
  res.status = 204;
}

void cors_preflight(const Request &, Response &res) { res.status = 204; }

void audit(const Request &req) { std::fprintf(stderr, "%s %s\n", req.method.c_str(), req.path.c_str()); }

class OrderApi {
 public:
  void create(const Request &req, Response &res);
  void clear(const Request &req, Response &res);
};

void OrderApi::create(const Request &req, Response &res) {
  int id = shop::demo_store().place(req.body, 1);
  res.status = id ? 201 : 409;
  res.set_content(std::to_string(id), "text/plain");
}

void OrderApi::clear(const Request &, Response &res) {
  shop::demo_store().clear();
  res.status = 204;
}

// Get and Put here are a cache's, not routes.
class Cache {
 public:
  std::string Get(const std::string &key) const { return key == key_ ? value_ : ""; }
  void Put(const std::string &key, const std::string &value) {
    key_ = key;
    value_ = value;
  }

 private:
  std::string key_;
  std::string value_;
};

void install_routes(httplib::Server &svr, OrderApi &api) {
  svr.Get("/api/orders", list_orders).Get(R"(/api/orders/(\d+))", show_order);
  svr.Post("/api/orders", [&api](const Request &req, Response &res) { api.create(req, res); });
  svr.Delete("/api/orders", std::bind(&OrderApi::clear, &api, _1, _2));
  svr.Options("/api/orders", cors_preflight);
  svr.Get("/api/stock/:sku", [](const Request &req, Response &res) { stock_of(req.path_params.at("sku"), res); });
  const auto restock = [](const Request &req, Response &res) { restock_one(req.path_params.at("sku"), res); };
  svr.Put("/api/stock/:sku", restock);
  svr.Get("/health", [](const Request &, Response &res) { res.set_content("ok", "text/plain"); });
  svr.Patch("/api/orders/:id", [](const Request &req, Response &res) {
    audit(req);
    show_order(req, res);
  });
  svr.set_error_handler([](const Request &, Response &res) { res.set_content("not found", "text/plain"); });
  svr.set_mount_point("/static", "./www");
  const std::string v2 = "/api/v2";
  svr.Get(v2 + "/orders", list_orders);
}

// A client request in the same program: not a route.
std::string probe(const std::string &host) {
  httplib::Client cli(host);
  return cli.Get("/api/orders").body;
}

int self_check(const httplib::Server &svr) {
  Cache cache;
  cache.Put("/api/orders", "[]");
  int bad = 0;
  bad += svr.handle("POST", "/api/orders", "a-1").status != 201;
  bad += svr.handle("GET", "/api/orders").body != shop::to_json(shop::demo_store().orders());
  bad += svr.handle("GET", "/api/orders/1").status != 200;
  bad += svr.handle("PUT", "/api/stock/a-1").status != 204;
  bad += svr.handle("GET", "/api/stock/a-1").body != "5";
  bad += svr.handle("GET", "/nowhere").body != "not found";
  bad += cache.Get("/api/orders") != "[]";
  bad += probe("http://localhost:8080").empty();
  std::printf("httplib: %d bad\n", bad);
  return bad;
}

}  // namespace front_httplib

int main() {
  httplib::Server svr;
  front_httplib::OrderApi api;
  front_httplib::install_routes(svr, api);
  return front_httplib::self_check(svr);
}
