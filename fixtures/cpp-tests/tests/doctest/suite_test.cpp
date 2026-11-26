// doctest test suites (C3-5): a TEST_SUITE block, TEST_SUITE_BEGIN and TEST_SUITE_END, and the
// test_suite decorator. The test's name stays the TEST_CASE string.
#include <doctest/doctest.h>

#include "tk/ring.hpp"
#include "tk/tk.h"

TEST_SUITE("ring") {
  TEST_CASE("suite ring sum") {
    tk::Ring r(2);
    r.push(1);
    r.push(2);
    CHECK(tk::sum(r) == 3);
  }
}

TEST_SUITE_BEGIN("capi");

TEST_CASE("suite c version") { CHECK(tk_version() == 3); }

TEST_SUITE_END();

TEST_CASE("decorated ring full" * doctest::test_suite("decorated")) {
  tk::Ring r(1);
  r.push(5);
  CHECK(r.full());
}
