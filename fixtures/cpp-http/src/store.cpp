#include "store.hpp"

namespace shop {

int Store::stock(const std::string &sku) const {
  auto it = stock_.find(sku);
  return it == stock_.end() ? 0 : it->second;
}

bool Store::reserve(const std::string &sku, int qty) {
  if (stock(sku) < qty) return false;
  stock_[sku] -= qty;
  return true;
}

void Store::restock(const std::string &sku, int qty) { stock_[sku] += qty; }

int Store::place(const std::string &sku, int qty) {
  if (!reserve(sku, qty)) return 0;
  orders_.push_back(Order{next_, sku, qty});
  return next_++;
}

const Order *Store::find(int id) const {
  for (const auto &o : orders_)
    if (o.id == id) return &o;
  return nullptr;
}

void Store::clear() { orders_.clear(); }

std::string to_json(const Order &o) {
  return "{\"id\":" + std::to_string(o.id) + ",\"sku\":\"" + o.sku + "\",\"qty\":" + std::to_string(o.qty) + "}";
}

std::string to_json(const std::vector<Order> &orders) {
  std::string out = "[";
  for (const auto &o : orders) out += (out.size() > 1 ? "," : "") + to_json(o);
  return out + "]";
}

Store &demo_store() {
  static Store store;
  return store;
}

}  // namespace shop
