#include "mini/jobs.hpp"

#include <algorithm>
#include <future>
#include <thread>

#include "mini/stack.hpp"

namespace mini::jobs {

namespace {

int twice(int x) { return x * 2; }

bool lighter(const Item &a, const Item &b) { return a.weight < b.weight; }

}  // namespace

void worker(int id, int *out) { *out = twice(id); }

int compute_sum(int n) {
  int sum = 0;
  for (int i = 1; i <= n; i++) {
    sum += i;
  }
  return sum;
}

int run_lambdas(std::vector<Item> &items) {
  // Called right away.
  int base = [&] { return compute_sum(static_cast<int>(items.size())); }();
  // Stored, then called twice.
  auto doubled = [](int v) { return twice(v); };
  // Passed to std::sort.
  std::sort(items.begin(), items.end(), [](const Item &a, const Item &b) { return lighter(a, b); });
  return base + doubled(1) + doubled(2);
}

// std::thread and std::async start a function (no direct call).
int run_threads() {
  int a = 0;
  std::thread t(worker, 1, &a);
  std::future<int> f = std::async(std::launch::async, compute_sum, 10);
  t.join();
  return a + f.get();
}

// Calls through template instantiations: max_of<int>, max_of<double>, Stack<int>.
int run_templates() {
  Stack<int> s;
  s.push(max_of(2, 3));
  s.push(max_of(4, 1));
  double d = max_of(1.5, 0.5);
  return s.pop() + static_cast<int>(s.size()) + static_cast<int>(d);
}

}  // namespace mini::jobs
