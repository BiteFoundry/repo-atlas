// tkcli: prints the sum, mean and largest of its number arguments (installed program).
#include <cstdio>
#include <cstdlib>
#include <vector>

#include "tk/ring.hpp"
#include "tk/signals.hpp"
#include "tk/tk.h"
#include "tkc/tkc.h"

extern "C" int tk_plugin_entry(void);

static int largest(const std::vector<int> &values) { return tkc_max(values.data(), static_cast<int>(values.size())); }

int main(int argc, char **argv) {
  tk::install_handlers();
  std::vector<int> values;
  tk::Ring ring(static_cast<std::size_t>(argc > 1 ? argc - 1 : 1));
  for (int i = 1; i < argc; i++) {
    values.push_back(std::atoi(argv[i]));
    ring.push(values.back());
  }
  std::printf("sum %d mean %d max %d (tk %d, abi %d)\n", tk::sum(ring), tk::mean(ring), largest(values), tk_version(),
              tk_plugin_entry());
  return tk::stop_requested() ? 1 : 0;
}
