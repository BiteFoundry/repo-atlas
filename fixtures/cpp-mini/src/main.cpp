#include <cstdio>
#include <cstring>
#include <vector>

#include "mini/commands.hpp"
#include "mini/jobs.hpp"
#include "mini/shapes.hpp"
#include "mini/util.hpp"

namespace {

int usage() {
  std::puts("usage: mini area|jobs|table <name>");
  return 2;
}

int run_area() {
  mini::geo::Circle c(1.0);
  mini::geo::Square s(2.0);
  std::vector<const mini::geo::Shape *> all = {&c, &s};
  double total = mini::geo::total_area(all);
  std::puts(mini::geo::describe(s).c_str());
  return mini::util::clamp_add(static_cast<int>(total), mini::geo::scale(2, 3));
}

int run_jobs() {
  std::vector<mini::jobs::Item> items = {{3}, {1}, {2}};
  return mini::jobs::run_lambdas(items) + mini::jobs::run_threads() + mini::jobs::run_templates();
}

}  // namespace

// argv dispatch with strcmp.
int main(int argc, char **argv) {
  if (argc < 2) {
    return usage();
  }
  if (std::strcmp(argv[1], "area") == 0) {
    return run_area();
  }
  if (std::strcmp(argv[1], "jobs") == 0) {
    return run_jobs();
  }
  if (std::strcmp(argv[1], "table") == 0 && argc > 2) {
    return mini::cmd::dispatch(argv[2], argc - 3, argv + 3);
  }
  return usage();
}
