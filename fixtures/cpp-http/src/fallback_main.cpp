// Fallbacks given a repository function: httplib's set_error_handler and Crow's catch-all route.
#include <crow.h>
#include <httplib.h>

#include <cstdio>
#include <string>

#include "store.hpp"

namespace front_fallback {

void stock(const httplib::Request &, httplib::Response &res) {
  res.set_content(std::to_string(shop::demo_store().stock("a-1")), "text/plain");
}

// Answers every request no route takes.
void not_found_page(const httplib::Request &req, httplib::Response &res) {
  res.status = 404;
  res.set_content("no route for " + req.path, "text/plain");
}

// Crow's answer for a path no rule takes.
crow::response missing_page() { return crow::response(404, "missing"); }

void install(httplib::Server &svr, crow::SimpleApp &app) {
  svr.Get("/stock", stock);
  svr.set_error_handler(not_found_page);
  CROW_CATCHALL_ROUTE(app)(missing_page);
}

int self_check() {
  httplib::Server svr;
  crow::SimpleApp app;
  install(svr, app);
  int bad = 0;
  bad += svr.handle("GET", "/stock").body != "5";
  bad += svr.handle("GET", "/nowhere").status != 404;
  bad += app.handle(crow::HTTPMethod::Get, "/nowhere").code != 404;
  std::printf("fallback: %d bad\n", bad);
  return bad;
}

}  // namespace front_fallback

int main() { return front_fallback::self_check(); }
