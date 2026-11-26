#pragma once

#include <cstddef>
#include <vector>

namespace mini {

void note_push(std::size_t size);

template <typename T>
T max_of(T a, T b) {
  return a < b ? b : a;
}

template <typename T>
class Stack {
 public:
  void push(const T &v) {
    items_.push_back(v);
    note_push(items_.size());
  }
  T pop() {
    T v = items_.back();
    items_.pop_back();
    return v;
  }
  std::size_t size() const { return items_.size(); }

 private:
  std::vector<T> items_;
};

}  // namespace mini
