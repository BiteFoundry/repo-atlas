#include "tk/ring.hpp"

namespace tk {

int sum(const Ring &ring) {
  int s = 0;
  for (std::size_t i = 0; i < ring.size(); i++) s += ring.at(i);
  return s;
}

int mean(const Ring &ring) { return ring.size() == 0 ? 0 : sum(ring) / static_cast<int>(ring.size()); }

int version() { return 3; }

namespace {

// Not a gtest test: a method that is only named like one
struct SelfTest {
  bool TestBody() const {
    Ring r(1);
    return r.push(1) && !r.push(2);
  }
};

}  // namespace

bool self_test() { return SelfTest().TestBody(); }

}  // namespace tk
