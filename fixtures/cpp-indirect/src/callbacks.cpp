// Callback registration, std::function members and parameters, std::bind.
#include "ind/callbacks.hpp"

#include <functional>
#include <utility>

#include "ind/demos.hpp"

namespace ind::cb {

namespace {

int g_total = 0;

void add_total(int v) { g_total += v; }

void audit(int v) { g_total += 1000 * v; }

void watched(int v) { g_total -= v; }

void note(int v) { g_total += 100 * v; }

int scale(int factor, int v) { return factor * v; }

int base_factor() { return 3; }

}  // namespace

void EventBus::subscribe(Listener l) { listeners_.push_back(std::move(l)); }

// Stored, never called.
void EventBus::watch(Listener l) { watchers_.push_back(std::move(l)); }

int EventBus::publish(int v) {
  for (auto &l : listeners_) {
    l(v);
  }
  return static_cast<int>(watchers_.size());
}

void Job::on_done(std::function<void(int)> cb) { done_ = std::move(cb); }

void Job::finish(int v) {
  if (done_) {
    done_(v);
  }
}

void Job::cancel() { state_ = -1; }

// Called through a std::function parameter.
int apply_fn(const std::function<int(int)> &f, int x) { return f(x); }

int run_callbacks() {
  EventBus bus;
  bus.subscribe(add_total);
  bus.subscribe([](int v) { note(v); });
  bus.watch(watched);
  int w = bus.publish(2);

  Job job;
  job.on_done(audit);
  job.finish(5);

  // base_factor() runs here; scale runs where apply_fn calls f.
  auto scaled = std::bind(scale, base_factor(), std::placeholders::_1);
  int s = apply_fn(scaled, 4);
  int t = apply_fn([](int v) { return v + 1; }, 1);

  // A member function through std::bind.
  auto later = std::bind(&Job::cancel, &job);
  later();

  // Tested, never called.
  std::function<void(int)> spare = audit;
  int k = spare ? 1 : 0;
  return g_total + w + s + t + k;
}

}  // namespace ind::cb
