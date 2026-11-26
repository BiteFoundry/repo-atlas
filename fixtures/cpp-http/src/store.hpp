// The shop every front in this fixture serves: stock per SKU and a list of orders.
#pragma once

#include <map>
#include <string>
#include <vector>

namespace shop {

struct Order {
  int id = 0;
  std::string sku;
  int qty = 0;
};

class Store {
 public:
  int stock(const std::string &sku) const;
  bool reserve(const std::string &sku, int qty);
  void restock(const std::string &sku, int qty);
  int place(const std::string &sku, int qty);
  const Order *find(int id) const;
  const std::vector<Order> &orders() const { return orders_; }
  void clear();

 private:
  std::map<std::string, int> stock_{{"a-1", 5}, {"b-2", 2}};
  std::vector<Order> orders_;
  int next_ = 1;
};

std::string to_json(const Order &o);
std::string to_json(const std::vector<Order> &orders);
Store &demo_store();

}  // namespace shop
