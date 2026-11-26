#include <cstdlib>

#include "calc/calc.hpp"
#include "calc/util.hpp"

namespace calc {

/// Reads an expression such as "2 * 3".
Expr parse(const std::string &text) {
  std::string t = util::trim(text);
  Expr e;
  std::size_t at = t.find_first_of("+*");
  if (at == std::string::npos) {
    e.left = std::atoi(t.c_str());
    return e;
  }
  e.op = t[at];
  e.left = std::atoi(util::trim(t.substr(0, at)).c_str());
  e.right = std::atoi(util::trim(t.substr(at + 1)).c_str());
  return e;
}

}  // namespace calc
