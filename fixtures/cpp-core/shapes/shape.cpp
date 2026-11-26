#include "shape.h"

#include <cstdio>

static int helper(int x) {
    return x - 1;
}

namespace geo {

Shape::~Shape() {}

const char* Shape::name() const {
    return "shape";
}

// Prints the name and the area.
void Shape::describe() const {
    std::printf("%s %f\n", name(), area());
}

Circle::Circle(double r) : r_(r) {}

double Circle::area() const {
    return 3.14159 * r_ * r_;
}

const char* Square::name() const {
    // a qualified call: only the base method, not its overrides
    return Shape::name() ? "square" : "?";
}

double scale(double v, int factor) {
    return scale(v, static_cast<double>(helper(factor + 1)));
}

double scale(double v, double factor) {
    return v * factor;
}

}  // namespace geo
