#include <memory>

#include "shape.h"

static int helper(int x) {
    return x * 2;
}

static void show(const geo::Shape& s) {
    s.describe();
}

int main(int argc, char** argv) {
    std::unique_ptr<geo::Shape> c = std::make_unique<geo::Circle>(1.0);
    geo::Square sq(2.0);
    show(*c);
    show(sq);
    geo::Box<int> box(argc);
    auto run = [&]() { return helper(box.bigger(3)); };
    int n = run() + geo::max_of(1, 2) + geo::sum_all({1, 2, 3});
    double d = geo::twice(sq.area());
    (void)argv;
    return n + static_cast<int>(d) + box.get();
}
