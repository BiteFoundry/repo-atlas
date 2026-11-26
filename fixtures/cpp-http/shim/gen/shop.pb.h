// Written by hand in the shape protoc gives for proto/shop.proto (messages only), for the
// repo-atlas fixture. Real projects generate this into the build folder.
#pragma once

#include <string>

namespace shop {
namespace v1 {

class StockRequest {
 public:
  const std::string &sku() const { return sku_; }
  void set_sku(const std::string &v) { sku_ = v; }

 private:
  std::string sku_;
};

class StockReply {
 public:
  const std::string &sku() const { return sku_; }
  void set_sku(const std::string &v) { sku_ = v; }
  int count() const { return count_; }
  void set_count(int v) { count_ = v; }

 private:
  std::string sku_;
  int count_ = 0;
};

class Delivery {
 public:
  const std::string &sku() const { return sku_; }
  void set_sku(const std::string &v) { sku_ = v; }
  int count() const { return count_; }
  void set_count(int v) { count_ = v; }

 private:
  std::string sku_;
  int count_ = 0;
};

class RestockReply {
 public:
  int total() const { return total_; }
  void set_total(int v) { total_ = v; }

 private:
  int total_ = 0;
};

class ChargeRequest {
 public:
  const std::string &order() const { return order_; }
  void set_order(const std::string &v) { order_ = v; }
  int cents() const { return cents_; }
  void set_cents(int v) { cents_ = v; }

 private:
  std::string order_;
  int cents_ = 0;
};

class ChargeReply {
 public:
  bool ok() const { return ok_; }
  void set_ok(bool v) { ok_ = v; }

 private:
  bool ok_ = false;
};

}  // namespace v1
}  // namespace shop
