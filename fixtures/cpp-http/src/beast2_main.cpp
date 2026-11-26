// Boost.Beast front, the shapes C2-4 left: paths joined with ||, early returns on the method and
// the path, route tables (a std::map looked up with find, an array walked with a for loop).
#include <boost/beast/http.hpp>

#include <cstdio>
#include <map>
#include <string>

#include "store.hpp"

namespace front_beast2 {

namespace http = boost::beast::http;
using Request = http::request<http::string_body>;
using Response = http::response<http::string_body>;
using Handler = Response (*)(const Request &);

Response text(const Request &req, http::status s, const std::string &body) {
  Response res{s, req.version()};
  res.body() = body;
  return res;
}

Response health(const Request &req) { return text(req, http::status::ok, "ok"); }

Response stock_page(const Request &req) { return text(req, http::status::ok, std::to_string(shop::demo_store().stock("a-1"))); }

Response orders_page(const Request &req) { return text(req, http::status::ok, shop::to_json(shop::demo_store().orders())); }

Response restock(const Request &req) {
  shop::demo_store().restock("a-1", 1);
  return text(req, http::status::ok, "restocked");
}

Response ping(const Request &req) { return text(req, http::status::ok, "pong"); }

Response purge_orders(const Request &req) {
  shop::demo_store().clear();
  return text(req, http::status::ok, "");
}

Response bad_method(const Request &req) { return text(req, http::status::method_not_allowed, ""); }

Response not_found(const Request &req) { return text(req, http::status::not_found, ""); }

// GET routes in a std::map, looked up with the request's path
const std::map<std::string, Handler> kGetRoutes = {
    {"/stock", stock_page},
    {"/orders", &orders_page},
};

struct Route {
  const char *path;
  Handler run;
};

// POST routes in an array, walked by a loop that compares the path
const Route kPostRoutes[] = {
    {"/restock", restock},
    {"/ping", ping},
};

Response route_get(const Request &req) {
  if (req.method() != http::verb::get) return bad_method(req);
  auto it = kGetRoutes.find(std::string(req.target()));
  if (it == kGetRoutes.end()) return not_found(req);
  return it->second(req);
}

Response route_post(const Request &req) {
  if (req.method() != http::verb::post) return bad_method(req);
  for (const Route &r : kPostRoutes) {
    if (req.target() == r.path) return r.run(req);
  }
  return not_found(req);
}

// early returns: what follows the two checks handles DELETE /admin/orders
Response handle_admin(const Request &req) {
  if (req.method() != http::verb::delete_) return bad_method(req);
  if (req.target() != "/admin/orders") return not_found(req);
  return purge_orders(req);
}

Response handle_request(const Request &req) {
  if (req.target() == "/health" || req.target() == "/healthz") return health(req);
  if (req.method() == http::verb::get) return route_get(req);
  if (req.method() == http::verb::post) return route_post(req);
  return handle_admin(req);
}

int self_check() {
  int bad = 0;
  bad += handle_request(Request{http::verb::get, "/healthz", 11}).body() != "ok";
  bad += handle_request(Request{http::verb::get, "/stock", 11}).body() != "5";
  bad += handle_request(Request{http::verb::get, "/orders", 11}).body() != "[]";
  bad += handle_request(Request{http::verb::post, "/restock", 11}).body() != "restocked";
  bad += handle_request(Request{http::verb::post, "/ping", 11}).body() != "pong";
  bad += handle_request(Request{http::verb::delete_, "/admin/orders", 11}).result() != http::status::ok;
  bad += handle_request(Request{http::verb::put, "/admin/orders", 11}).result() != http::status::method_not_allowed;
  bad += handle_request(Request{http::verb::get, "/nowhere", 11}).result() != http::status::not_found;
  std::printf("beast2: %d bad\n", bad);
  return bad;
}

}  // namespace front_beast2

int main() { return front_beast2::self_check(); }
