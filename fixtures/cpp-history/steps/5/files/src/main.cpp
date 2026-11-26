#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#include "calc/calc.hpp"
#include "calc/stats.hpp"
#include "calc/util.hpp"

/// Evaluates the expression given on the command line, or adds the numbers after --sum.
int main(int argc, char **argv) {
  if (argc < 2) {
    std::puts("usage: calc <expression> | calc --sum <numbers>");
    return 2;
  }
  std::string first = calc::util::trim(argv[1]);
  if (first == "--sum") {
    std::vector<int> values;
    for (int i = 2; i < argc; i++) values.push_back(std::atoi(argv[i]));
    std::printf("%d\n", calc::sum_all(values));
    return 0;
  }
  std::printf("%d\n", calc::eval(calc::parse(first)));
  return 0;
}
