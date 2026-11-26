#include <doctest/doctest.h>

#include "tk/ring.hpp"
#include "tk/tk.h"

TEST_CASE("c api round trip") {
  tk_ring *r = tk_ring_new(3);
  REQUIRE(r != nullptr);
  SUBCASE("push counts") {
    tk_ring_push(r, 2);
    CHECK(tk_ring_count(r) == 1);
  }
  SUBCASE("sum of pushed") {
    tk_ring_push(r, 2);
    tk_ring_push(r, 3);
    CHECK(tk_ring_sum(r) == 5);
  }
  tk_ring_free(r);
}

TEST_CASE("ring and c api agree") {
  tk::Ring ring(2);
  ring.push(2);
  tk_ring *c = tk_ring_new(2);
  tk_ring_push(c, 2);
  CHECK(tk_ring_count(c) == static_cast<int>(ring.size()));
  tk_ring_free(c);
}
