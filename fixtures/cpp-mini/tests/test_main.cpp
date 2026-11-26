// A small imitation of a gtest-style TEST macro (no gtest).
#include <cmath>
#include <cstdio>
#include <vector>

#include "mini/jobs.hpp"
#include "mini/shapes.hpp"
#include "mini/stack.hpp"

namespace mini_test {

struct Case {
  const char *name;
  void (*fn)();
};

std::vector<Case> &registry() {
  static std::vector<Case> cases;
  return cases;
}

int failures = 0;

struct Registrar {
  Registrar(const char *name, void (*fn)()) { registry().push_back({name, fn}); }
};

void check(bool ok, const char *expr, const char *file, int line) {
  if (!ok) {
    std::printf("%s:%d: CHECK(%s) failed\n", file, line, expr);
    failures++;
  }
}

bool near(double a, double b) { return std::fabs(a - b) < 1e-3; }

int run_all() {
  for (const Case &c : registry()) {
    c.fn();
  }
  std::printf("%zu tests, %d failures\n", registry().size(), failures);
  return failures == 0 ? 0 : 1;
}

}  // namespace mini_test

#define MINI_TEST(suite, name)                                                                \
  static void suite##_##name();                                                               \
  static const mini_test::Registrar suite##_##name##_reg(#suite "." #name, &suite##_##name); \
  static void suite##_##name()

#define CHECK(cond) ::mini_test::check((cond), #cond, __FILE__, __LINE__)

MINI_TEST(Shapes, CircleArea) {
  mini::geo::Circle c(1.0);
  CHECK(mini_test::near(c.area(), 3.14159));
}

MINI_TEST(Jobs, Sum) { CHECK(mini::jobs::compute_sum(4) == 10); }

MINI_TEST(Stack, PushPop) {
  mini::Stack<int> s;
  s.push(7);
  CHECK(s.pop() == 7);
}

int main() { return mini_test::run_all(); }
