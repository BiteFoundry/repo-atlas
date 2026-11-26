// Threads whose loop waits on a sleep: a periodic job, a backoff, a timed wait, a lambda.
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <mutex>
#include <thread>

#include "ind/demos.hpp"

namespace ind::timer {

namespace {

std::atomic<bool> g_stop{false};
std::atomic<int> g_beats{0};
std::mutex g_mu;
std::condition_variable g_cv;

// Beats every 5 ms until stopped.
void heartbeat() {
  while (!g_stop.load()) {
    g_beats += 1;
    std::this_thread::sleep_for(std::chrono::milliseconds(5));
  }
}

// Waits longer each time: a backoff, not a period.
void retry() {
  int delay = 1;
  for (int i = 0; i < 3 && !g_stop.load(); i++) {
    std::this_thread::sleep_for(std::chrono::milliseconds(delay));
    delay *= 2;
  }
}

// Woken by the condition variable, or after 5 ms.
void waiter() {
  std::unique_lock<std::mutex> lock(g_mu);
  while (!g_stop.load()) {
    g_cv.wait_for(lock, std::chrono::milliseconds(5));
  }
}

}  // namespace

int run_timers() {
  std::thread hb(heartbeat);
  std::thread rt(retry);
  std::thread wt(waiter);
  std::thread inl([] {
    for (int i = 0; i < 2; i++) {
      std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
  });
  std::this_thread::sleep_for(std::chrono::milliseconds(20));
  {
    std::lock_guard<std::mutex> lock(g_mu);
    g_stop = true;
  }
  g_cv.notify_all();
  hb.join();
  rt.join();
  wt.join();
  inl.join();
  return 0;
}

}  // namespace ind::timer
