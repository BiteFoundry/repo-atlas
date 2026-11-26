#include "shape.h"

#include <algorithm>

namespace {

int clamp_value(int x) {
    return x < 0 ? 0 : x;
}

}  // namespace

static int helper(int x) {
    return clamp_value(x) + 1;
}

namespace geo {

int sum_all(const std::vector<int>& xs) {
    int total = 0;
    std::for_each(xs.begin(), xs.end(), [&](int x) { total += helper(x); });
    return total;
}

}  // namespace geo
