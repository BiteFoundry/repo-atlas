#include "tk/ring.hpp"

#include <doctest/doctest.h>

namespace tk {

Ring::Ring(std::size_t capacity) : slots_(capacity) {}

bool Ring::push(int value) {
  if (full()) return false;
  slots_[(head_ + count_) % slots_.size()] = value;
  count_++;
  return true;
}

int Ring::pop() {
  int v = slots_[head_];
  head_ = (head_ + 1) % slots_.size();
  count_--;
  return v;
}

int Ring::at(std::size_t i) const { return slots_[(head_ + i) % slots_.size()]; }

}  // namespace tk

// doctest lets a test sit next to the code. It runs in tests_doctest, which links this file.
TEST_CASE("ring wraps around") {
  tk::Ring r(2);
  r.push(1);
  r.push(2);
  r.pop();
  r.push(3);
  CHECK(r.at(1) == 3);
}
