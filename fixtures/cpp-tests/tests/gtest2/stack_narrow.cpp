// One instantiation of the typed tests in stack_cases.hpp.
#include "stack_cases.hpp"

INSTANTIATE_TYPED_TEST_SUITE_P(Narrow, StackTest, testing::Types<short>);
