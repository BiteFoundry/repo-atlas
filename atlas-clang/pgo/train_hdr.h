// PGO training corpus header: train.py precompiles it in-process and train.cc includes it.
#pragma once

#include <algorithm>
#include <cctype>
#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <utility>
#include <variant>
#include <vector>

#define TRAIN_CHECK(cond) ((cond) ? 0 : 1)

namespace train {

enum class Kind : std::uint8_t { Leaf, Var, Binary };
using Env = std::map<std::string, double>;

struct Node {
  virtual ~Node() = default;
  virtual Kind kind() const = 0;
  virtual double eval(const Env &env) const = 0;
  virtual std::string describe() const { return "node"; }
};
using NodePtr = std::unique_ptr<Node>;

template <typename T, typename Less = std::less<T>> class SortedVec {
public:
  void insert(T v) { items_.insert(std::lower_bound(items_.begin(), items_.end(), v, Less{}), std::move(v)); }
  bool contains(const T &v) const { return std::binary_search(items_.begin(), items_.end(), v, Less{}); }
  template <typename F> void each(F &&f) const {
    for (const auto &item : items_)
      f(item);
  }

private:
  std::vector<T> items_;
};

template <typename... Ts> struct Overloaded : Ts... {
  using Ts::operator()...;
};
template <typename... Ts> Overloaded(Ts...) -> Overloaded<Ts...>;
using Value = std::variant<std::int64_t, double, std::string>;

class Registry {
public:
  using Factory = std::function<NodePtr(double)>;
  void add(std::string name, Factory f) { factories_.emplace(std::move(name), std::move(f)); }
  std::optional<NodePtr> make(std::string_view name, double arg) const;

private:
  std::unordered_map<std::string, Factory> factories_;
};

template <typename Derived> struct Counter {
  std::size_t hits = 0;
  void hit() { static_cast<Derived *>(this)->on_hit(++hits); }
};

std::string render(const Value &v);
NodePtr parse_expr(std::string_view text);

} // namespace train
