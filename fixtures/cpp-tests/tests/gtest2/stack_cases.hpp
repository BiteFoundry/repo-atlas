// Typed tests written once in a header (C3-5): TYPED_TEST_P and REGISTER_TYPED_TEST_SUITE_P here,
// INSTANTIATE_TYPED_TEST_SUITE_P in the two files that include it.
#ifndef TK_TESTS_STACK_CASES_HPP
#define TK_TESTS_STACK_CASES_HPP

#include <gtest/gtest.h>

#include "tk/ring.hpp"

template <typename T>
class StackTest : public testing::Test {};

TYPED_TEST_SUITE_P(StackTest);

TYPED_TEST_P(StackTest, PushThenPop) {
  tk::Ring r(2);
  r.push(static_cast<int>(TypeParam{4}));
  EXPECT_EQ(r.pop(), 4);
}

REGISTER_TYPED_TEST_SUITE_P(StackTest, PushThenPop);

#endif
