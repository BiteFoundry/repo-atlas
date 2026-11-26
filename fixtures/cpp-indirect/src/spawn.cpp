// Starting functions on other threads.
#include <atomic>
#include <functional>
#include <future>
#include <thread>
#include <vector>

#include "ind/demos.hpp"

namespace ind::sp {

namespace {

std::atomic<int> g_work{0};

void work(int n) { g_work += n; }

int make_id() { return 4; }

int compute(int n) { return n * n; }

int compute_later(int n) { return n + 1; }

void heavy(int n) { g_work += 10 * n; }

void tick() { g_work += 1; }

void tock() { g_work += 2; }

struct Worker {
  void run(int n) { total = n; }
  int total = 0;
};

// Starts whatever function it is given.
void launch(std::function<void()> job) {
  std::thread t(job);
  t.join();
}

// A repository function that happens to be called spawn.
int spawn(int n) { return n + 1; }

}  // namespace

int run_spawn() {
  // work runs on the new thread; make_id() runs here.
  std::thread t1(work, make_id());
  std::jthread t2([] { heavy(2); });
  std::future<int> f = std::async(std::launch::async, compute, 5);
  // Deferred: runs on this thread when get() is called.
  std::future<int> g = std::async(std::launch::deferred, compute_later, 1);
  Worker w;
  std::thread t3(&Worker::run, &w, 7);
  std::vector<std::thread> pool;
  for (int i = 0; i < 2; i++) {
    pool.emplace_back(tick);
  }
  launch(tock);
  unsigned hw = std::thread::hardware_concurrency();
  std::thread idle;
  t1.join();
  t3.join();
  for (std::thread &p : pool) {
    p.join();
  }
  int r = f.get() + g.get() + spawn(1) + (hw > 0 ? 0 : 0) + (idle.joinable() ? 1 : 0);
  t2.join();
  return r + w.total + g_work.load();
}

}  // namespace ind::sp
