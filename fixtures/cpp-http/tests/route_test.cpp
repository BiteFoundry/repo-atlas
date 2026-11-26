// A test that builds its own server: its route is not an entry point of the program.
#include <httplib.h>

#include <cstdio>

#include "store.hpp"

namespace {

void echo_body(const httplib::Request &req, httplib::Response &res) { res.set_content(req.body, "text/plain"); }

}  // namespace

int main() {
  httplib::Server svr;
  svr.Post("/test/echo", echo_body);
  int bad = svr.handle("POST", "/test/echo", "x").body != "x";
  bad += shop::demo_store().stock("a-1") != 5;
  std::printf("route test: %d bad\n", bad);
  return bad;
}
