#include "calc/stats.hpp"

#include "calc/calc.hpp"

namespace calc {

/// Adds every number of a list.
int sum_all(const std::vector<int> &values) {
  int total = 0;
  for (int v : values) total = add(total, v);
  return total;
}

}  // namespace calc
