// The other instantiation, with two types.
#include "stack_cases.hpp"

INSTANTIATE_TYPED_TEST_SUITE_P(Wide, StackTest, testing::Types<long, long long>);
