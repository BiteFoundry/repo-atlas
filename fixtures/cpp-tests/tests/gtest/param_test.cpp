#include <gtest/gtest.h>

#include "tk/ring.hpp"
#include "tk/tk.h"
#include "tkc/tkc.h"

class CapacityTest : public testing::TestWithParam<int> {};

TEST_P(CapacityTest, FillsToCapacity) {
  tk::Ring r(static_cast<std::size_t>(GetParam()));
  while (r.push(1)) {
  }
  EXPECT_EQ(static_cast<int>(r.size()), GetParam());
}

INSTANTIATE_TEST_SUITE_P(Small, CapacityTest, testing::Values(1, 2, 3));
INSTANTIATE_TEST_SUITE_P(Large, CapacityTest, testing::Values(64));

// Never instantiated, so gtest never runs it
class OrphanParamTest : public testing::TestWithParam<int> {};

TEST_P(OrphanParamTest, NeverRuns) { EXPECT_EQ(tk_version(), GetParam()); }

GTEST_ALLOW_UNINSTANTIATED_PARAMETERIZED_TEST(OrphanParamTest);

template <typename T>
class SumTest : public testing::Test {};

using SumTypes = testing::Types<int, long>;
TYPED_TEST_SUITE(SumTest, SumTypes);

TYPED_TEST(SumTest, SumsThree) {
  int v[3] = {1, 2, 3};
  TypeParam total = static_cast<TypeParam>(tkc_sum(v, 3));
  EXPECT_EQ(total, static_cast<TypeParam>(6));
}

template <typename T>
class MaxTest : public testing::Test {};

TYPED_TEST_SUITE_P(MaxTest);

TYPED_TEST_P(MaxTest, PicksLargest) {
  int v[2] = {2, 9};
  EXPECT_EQ(static_cast<TypeParam>(tkc_max(v, 2)), static_cast<TypeParam>(9));
}

REGISTER_TYPED_TEST_SUITE_P(MaxTest, PicksLargest);
INSTANTIATE_TYPED_TEST_SUITE_P(Ints, MaxTest, testing::Types<short, int>);

// Registered as a pattern but never instantiated
template <typename T>
class OrphanTypedTest : public testing::Test {};

TYPED_TEST_SUITE_P(OrphanTypedTest);

TYPED_TEST_P(OrphanTypedTest, NeverRuns) { EXPECT_EQ(tk_version(), 3); }

REGISTER_TYPED_TEST_SUITE_P(OrphanTypedTest, NeverRuns);
GTEST_ALLOW_UNINSTANTIATED_PARAMETERIZED_TEST(OrphanTypedTest);
