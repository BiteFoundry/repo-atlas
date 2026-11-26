#include <gtest/gtest.h>

#include "helpers.hpp"
#include "tk/ring.hpp"
#include "tk/tk.h"

TEST(Ring, StartsEmpty) {
  tk::Ring r(3);
  EXPECT_EQ(r.size(), 0u);
}

TEST(Ring, SumOfFilled) { EXPECT_EQ(tk::sum(tk_test::filled_ring(3)), 6); }

// A fixture: not a test itself. gtest calls its constructor, SetUp and TearDown around each TEST_F.
class RingFixture : public testing::Test {
 protected:
  RingFixture() : ring_(4) {}
  void SetUp() override {
    ring_.push(5);
    ring_.push(7);
  }
  void TearDown() override {
    while (ring_.size() > 0) ring_.pop();
  }
  tk::Ring ring_;
};

TEST_F(RingFixture, Mean) { EXPECT_EQ(tk::mean(ring_), 6); }

TEST_F(RingFixture, PopOrder) { EXPECT_EQ(ring_.pop(), 5); }

TEST(CApi, CountAfterPush) {
  tk_ring *r = tk_ring_new(2);
  ASSERT_TRUE(r != nullptr);
  tk_ring_push(r, 1);
  EXPECT_EQ(tk_ring_count(r), 1);
  tk_ring_free(r);
}

// Registered but skipped unless asked for (DISABLED_ prefix)
TEST(Ring, DISABLED_Overflow) {
  tk::Ring r(1);
  r.push(1);
  EXPECT_TRUE(r.push(2));
}
