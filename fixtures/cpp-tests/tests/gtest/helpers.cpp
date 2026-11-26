#include "helpers.hpp"

namespace tk_test {

tk::Ring filled_ring(int n) {
  tk::Ring r(static_cast<std::size_t>(n));
  for (int i = 1; i <= n; i++) r.push(i);
  return r;
}

}  // namespace tk_test
