// A small imitation of a gtest-style TEST macro (no gtest).
#include <cstdio>
#include <vector>

#include "calc/calc.hpp"
#include "calc/stats.hpp"

namespace calc_test {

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

void check(bool ok, const char *expr) {
  if (!ok) {
    std::printf("CHECK(%s) failed\n", expr);
    failures++;
  }
}

}  // namespace calc_test

#define CALC_TEST(suite, name)                                                                \
  static void suite##_##name();                                                               \
  static const calc_test::Registrar suite##_##name##_reg(#suite "." #name, &suite##_##name); \
  static void suite##_##name()

#define CHECK(cond) ::calc_test::check((cond), #cond)

CALC_TEST(Calc, Add) { CHECK(calc::add(2, 3) == 5); }

CALC_TEST(Calc, Mul) { CHECK(calc::mul(2, 3) == 6); }

CALC_TEST(Parse, Simple) { CHECK(calc::parse(" 2 * 3 ").op == '*'); }

CALC_TEST(Stats, Sum) { CHECK(calc::sum_all({1, 2, 3}) == 6); }

int main() {
  for (const calc_test::Case &c : calc_test::registry()) c.fn();
  std::printf("%zu tests, %d failures\n", calc_test::registry().size(), calc_test::failures);
  return calc_test::failures == 0 ? 0 : 1;
}
