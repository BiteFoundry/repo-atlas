#include "mini/shapes.hpp"

#include "mini/util.hpp"

namespace mini::geo {

Circle::Circle(double r) : r_(r < 0 ? 0 : r) {}

double Circle::area() const { return scale(3.14159 * r_, r_); }

std::string Circle::name() const { return "circle"; }

double Square::area() const { return scale(side_, side_); }

std::string Square::name() const { return "square"; }

int scale(int v, int k) { return util::clamp_add(v * k, 0); }

double scale(double v, double k) { return v * k; }

// Virtual call through a base pointer.
double total_area(const std::vector<const Shape *> &shapes) {
  double sum = 0;
  for (const Shape *s : shapes) {
    sum += s->area();
  }
  return sum;
}

// Virtual calls through a base reference, and a macro that calls a function.
std::string describe(const Shape &s) {
  std::string text = s.name() + " " + std::to_string(s.area());
  MINI_LOG(text);
  return text;
}

}  // namespace mini::geo
