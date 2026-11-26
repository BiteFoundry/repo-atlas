// Boost.Beast front: Beast has no router, so handle_request reads req.method() and req.target()
// itself, the way Beast's examples do.
#include <boost/beast/http.hpp>

#include <cstdio>
#include <string>

#include "store.hpp"

namespace front_beast {

namespace http = boost::beast::http;
using Request = http::request<http::string_body>;
using Response = http::response<http::string_body>;

Response text(const Request &req, http::status s, const std::string &body) {
  Response res{s, req.version()};
  res.body() = body;
  return res;
}

Response status_page(const Request &req) { return text(req, http::status::ok, "up"); }

Response list_orders(const Request &req) { return text(req, http::status::ok, shop::to_json(shop::demo_store().orders())); }

Response create_order(const Request &req) {
  int id = shop::demo_store().place(req.body(), 1);
  return text(req, id ? http::status::ok : http::status::bad_request, std::to_string(id));
}

Response clear_orders(const Request &req) {
  shop::demo_store().clear();
  return text(req, http::status::ok, "");
}

Response metrics(const Request &req) { return text(req, http::status::ok, std::to_string(shop::demo_store().stock("a-1"))); }

Response version(const Request &req) { return text(req, http::status::ok, "1.0"); }

Response serve_file(const Request &req, const std::string &name) { return text(req, http::status::ok, "file " + name); }

Response not_found(const Request &req) { return text(req, http::status::not_found, ""); }

// Compares a path, but not one taken from a request: not a route.
bool is_root(const std::string &dir) { return dir == "/"; }

Response handle_request(const Request &req) {
  if (req.method() == http::verb::get && req.target() == "/status") return status_page(req);
  if (req.target() == "/orders" && req.method() == http::verb::post) return create_order(req);
  if (req.target() == "/metrics") return metrics(req);
  switch (req.method()) {
    case http::verb::get:
      if (req.target() == "/orders") return list_orders(req);
      break;
    case http::verb::delete_:
      if (req.target() == "/orders") return clear_orders(req);
      break;
    default:
      break;
  }
  const auto target = req.target();
  if (target == "/version") return version(req);
  if (target.rfind("/files/", 0) == 0) return serve_file(req, std::string(target.substr(7)));
  if (target == "/teapot") {
    Response res{http::status::ok, req.version()};
    res.body() = "short and stout";
    return res;
  }
  return not_found(req);
}

int self_check() {
  int bad = 0;
  bad += handle_request(Request{http::verb::get, "/status", 11}).body() != "up";
  bad += handle_request(Request{http::verb::post, "/orders", 11}).body() != "0";
  bad += handle_request(Request{http::verb::get, "/orders", 11}).body() != "[]";
  bad += handle_request(Request{http::verb::delete_, "/orders", 11}).result() != http::status::ok;
  bad += handle_request(Request{http::verb::get, "/metrics", 11}).body() != "5";
  bad += handle_request(Request{http::verb::put, "/version", 11}).body() != "1.0";
  bad += handle_request(Request{http::verb::get, "/files/a.txt", 11}).body() != "file a.txt";
  bad += handle_request(Request{http::verb::get, "/teapot", 11}).body() != "short and stout";
  bad += handle_request(Request{http::verb::get, "/nowhere", 11}).result() != http::status::not_found;
  bad += !is_root("/");
  std::printf("beast: %d bad\n", bad);
  return bad;
}

}  // namespace front_beast

int main() { return front_beast::self_check(); }
