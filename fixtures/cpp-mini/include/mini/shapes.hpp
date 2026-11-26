#pragma once

#include <string>
#include <vector>

namespace mini::geo {

class Shape {
 public:
  virtual ~Shape() = default;
  virtual double area() const = 0;
  virtual std::string name() const = 0;
};

class Circle : public Shape {
 public:
  explicit Circle(double r);
  double area() const override;
  std::string name() const override;

 private:
  double r_;
};

class Square : public Shape {
 public:
  explicit Square(double side) : side_(side) {}
  double area() const override;
  std::string name() const override;

 private:
  double side_;
};

double total_area(const std::vector<const Shape *> &shapes);
std::string describe(const Shape &s);
int scale(int v, int k);
double scale(double v, double k);

}  // namespace mini::geo
