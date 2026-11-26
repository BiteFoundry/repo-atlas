#include <cstdio>
#include <string>

#include "calc/calc.hpp"
#include "calc/util.hpp"

/// Evaluates the expression given on the command line.
int main(int argc, char **argv) {
  if (argc < 2) {
    std::puts("usage: calc <expression>");
    return 2;
  }
  std::string text = calc::util::trim(argv[1]);
  std::printf("%d\n", calc::eval(calc::parse(text)));
  return 0;
}
