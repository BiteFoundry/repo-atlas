#include <catch2/catch_test_macros.hpp>

#include "tk/ring.hpp"
#include "tk/signals.hpp"

TEST_CASE("ring push and pop", "[ring]") {
  tk::Ring r(2);
  REQUIRE(r.push(4));
  SECTION("pop returns the first value") { CHECK(r.pop() == 4); }
  SECTION("full after two pushes") {
    r.push(5);
    CHECK(r.full());
  }
}

// A fixture for TEST_CASE_METHOD: Catch2 constructs it before the test body
struct HandlerFixture {
  HandlerFixture() { tk::install_handlers(); }
};

TEST_CASE_METHOD(HandlerFixture, "handlers start clear", "[signals]") {
  CHECK(!tk::stop_requested());
  CHECK(tk::reload_count() == 0);
}
