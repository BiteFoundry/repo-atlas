// A Crow blueprint written as a class (C3-5): the constructor gives crow::Blueprint its prefix and
// adds the rules on *this; self_check registers a variable of the class with the app.
#include <crow.h>

#include <cstdio>
#include <string>

#include "store.hpp"

namespace front_crowbp {

crow::response stock_page() { return crow::response(200, std::to_string(shop::demo_store().stock("a-1"))); }

crow::response restock_page() {
  shop::demo_store().restock("a-1", 1);
  return crow::response(200, "restocked");
}

struct Inventory : crow::Blueprint {
  Inventory();
};

Inventory::Inventory() : crow::Blueprint("inventory") {
  CROW_BP_ROUTE((*this), "/stock")([]() { return stock_page(); });
  CROW_BP_ROUTE((*this), "/restock").methods("POST"_method)([]() { return restock_page(); });
}

int self_check() {
  crow::SimpleApp app;
  Inventory inventory;
  app.register_blueprint(inventory);
  int bad = 0;
  bad += app.handle(crow::HTTPMethod::Get, "/inventory/stock").body != "5";
  bad += app.handle(crow::HTTPMethod::Post, "/inventory/restock").body != "restocked";
  bad += app.handle(crow::HTTPMethod::Get, "/inventory/stock").body != "6";
  std::printf("crow blueprint class: %d bad\n", bad);
  return bad;
}

}  // namespace front_crowbp

int main() { return front_crowbp::self_check(); }
