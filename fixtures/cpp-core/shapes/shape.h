// Shapes with virtual area, overloads and templates (synthetic test code).
#pragma once

#include <string>
#include <vector>

namespace geo {

class Shape {
public:
    virtual ~Shape();
    /// The area of the shape.
    virtual double area() const = 0;
    /// A name for printing. Subclasses may override it.
    virtual const char* name() const;
    void describe() const;
};

class Circle : public Shape {
public:
    explicit Circle(double r);
    double area() const override;

private:
    double r_;
};

class Square : public Shape {
public:
    explicit Square(double s) : s_(s) {}
    double area() const override { return s_ * s_; }
    const char* name() const override;

private:
    double s_;
};

/// The larger of two values.
template <typename T>
T max_of(T a, T b) {
    return a < b ? b : a;
}

template <typename T>
class Box {
public:
    explicit Box(T v) : v_(v) {}
    T get() const { return v_; }
    T bigger(T other) const { return max_of(v_, other); }

private:
    T v_;
};

double scale(double v, int factor);
double scale(double v, double factor);

inline double twice(double v) {
    return scale(v, 2);
}

int sum_all(const std::vector<int>& xs);

}  // namespace geo
