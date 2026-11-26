#pragma once

#include <vector>

namespace mini::jobs {

struct Item {
  int weight;
};

void worker(int id, int *out);
int compute_sum(int n);
int run_lambdas(std::vector<Item> &items);
int run_threads();
int run_templates();

}  // namespace mini::jobs
