#include "calc/calc.hpp"

namespace calc {

/// Adds two numbers.
int add(int a, int b) { return a + b; }

/// Multiplies two numbers.
int mul(int a, int b) {
  int r = 0;
  for (int i = 0; i < b; i++) r = add(r, a);
  return r;
}

/// Evaluates an expression.
int eval(const Expr &e) {
  if (e.op == '*') return mul(e.left, e.right);
  return add(e.left, e.right);
}

}  // namespace calc
