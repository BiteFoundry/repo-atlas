#pragma once
#include <string>
#include <vector>

namespace calc {

/// A binary expression: two numbers and an operator.
struct Expr {
  int left = 0;
  int right = 0;
  char op = '+';
};

/// Adds two numbers.
int add(int a, int b);
/// Multiplies two numbers.
int mul(int a, int b);
/// Evaluates an expression.
int eval(const Expr &e);
/// Reads an expression such as "2 * 3".
Expr parse(const std::string &text);

}  // namespace calc
