// Crow front: CROW_ROUTE on the app, CROW_BP_ROUTE on blueprints registered under it.
#include <crow.h>

#include <cstdio>
#include <string>

#include "store.hpp"

namespace front_crow {

crow::response list_orders() { return crow::response(shop::to_json(shop::demo_store().orders())); }

crow::response show_order(int id) {
  const shop::Order *o = shop::demo_store().find(id);
  return o ? crow::response(shop::to_json(*o)) : crow::response(404, "");
}

crow::response place_order(const crow::request &req) {
  int id = shop::demo_store().place(req.body.empty() ? "a-1" : req.body, 1);
  return crow::response(id ? 201 : 409, std::to_string(id));
}

crow::response stock_report() { return crow::response(std::to_string(shop::demo_store().stock("a-1"))); }

crow::response clear_orders() {
  shop::demo_store().clear();
  return crow::response(204, "");
}

crow::Blueprint admin("admin");
crow::Blueprint reports("reports");

void install_routes(crow::SimpleApp &app) {
  CROW_ROUTE(app, "/")([]() { return "shop"; });
  CROW_ROUTE(app, "/orders")(list_orders);
  CROW_ROUTE(app, "/orders").methods("POST"_method, "PUT"_method)([](const crow::request &req) { return place_order(req); });
  CROW_ROUTE(app, "/orders/<int>").methods(crow::HTTPMethod::Get)([](int id) { return show_order(id); });
  CROW_BP_ROUTE(admin, "/orders").methods("DELETE"_method)(clear_orders);
  CROW_BP_ROUTE(reports, "/stock")(stock_report);
  admin.register_blueprint(reports);
  app.register_blueprint(admin);
  CROW_CATCHALL_ROUTE(app)([]() { return crow::response(404, "no such page"); });
}

// Built but never registered with the app: its route is not served.
void unused_blueprint() {
  crow::Blueprint draft("draft");
  CROW_BP_ROUTE(draft, "/orders")(list_orders);
}

int self_check(const crow::SimpleApp &app) {
  int bad = 0;
  bad += app.handle(crow::HTTPMethod::Get, "/").body != "shop";
  bad += app.handle(crow::HTTPMethod::Post, "/orders").code != 201;
  bad += app.handle(crow::HTTPMethod::Get, "/orders/1").code != 200;
  bad += app.handle(crow::HTTPMethod::Get, "/admin/reports/stock").body != "4";
  bad += app.handle(crow::HTTPMethod::Delete, "/admin/orders").code != 204;
  bad += app.handle(crow::HTTPMethod::Get, "/orders").body != "[]";
  bad += app.handle(crow::HTTPMethod::Get, "/nowhere").code != 404;
  std::printf("crow: %d bad\n", bad);
  return bad;
}

}  // namespace front_crow

int main() {
  crow::SimpleApp app;
  front_crow::install_routes(app);
  front_crow::unused_blueprint();
  app.port(8081).run();
  return front_crow::self_check(app);
}
