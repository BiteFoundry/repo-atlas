// The instantiation of FillTest, away from its TEST_P.
#include "fill_cases.hpp"

INSTANTIATE_TEST_SUITE_P(Few, FillTest, testing::Values(1, 7));
