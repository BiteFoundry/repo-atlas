// A value-parameterized test whose TEST_P and INSTANTIATE_TEST_SUITE_P are in different files.
#ifndef TK_TESTS_FILL_CASES_HPP
#define TK_TESTS_FILL_CASES_HPP

#include <gtest/gtest.h>

class FillTest : public testing::TestWithParam<int> {};

#endif
