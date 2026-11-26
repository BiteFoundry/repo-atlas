// Producers and consumers over queues guarded by a mutex and a condition variable.
#include <condition_variable>
#include <functional>
#include <mutex>
#include <queue>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include "ind/demos.hpp"
#include "ind/queue.hpp"

namespace ind::ch {

struct Job {
  int id;
  int cost;
};

namespace {

int g_done = 0;

void handle(const Job &j) { g_done += j.cost; }

void producer(BlockingQueue<Job> &q, int n) {
  for (int i = 0; i < n; i++) {
    q.push(Job{i, i * 2});
  }
  q.push(Job{-1, 0});
}

void consumer(BlockingQueue<Job> &q) {
  for (;;) {
    Job j = q.pop();
    if (j.id < 0) {
      break;
    }
    handle(j);
  }
}

void send_names(BlockingQueue<std::string> &q) {
  q.push("ab");
  q.push("");
}

int read_names(BlockingQueue<std::string> &q) {
  int n = 0;
  for (;;) {
    std::string s = q.pop();
    if (s.empty()) {
      break;
    }
    n += static_cast<int>(s.size());
  }
  return n;
}

// A queue inside a class whose own thread takes the lines.
class Logger {
 public:
  void start() { worker_ = std::thread(&Logger::run, this); }

  void log(std::string line) {
    {
      std::lock_guard<std::mutex> lock(mu_);
      lines_.push(std::move(line));
    }
    cv_.notify_one();
  }

  int stop() {
    {
      std::lock_guard<std::mutex> lock(mu_);
      stop_ = true;
    }
    cv_.notify_all();
    worker_.join();
    return written_;
  }

 private:
  void run() {
    std::unique_lock<std::mutex> lock(mu_);
    for (;;) {
      cv_.wait(lock, [this] { return stop_ || !lines_.empty(); });
      if (lines_.empty()) {
        return;
      }
      std::string line = std::move(lines_.front());
      lines_.pop();
      lock.unlock();
      write_line(line);
      lock.lock();
    }
  }

  void write_line(const std::string &line) { written_ += static_cast<int>(line.size()); }

  std::mutex mu_;
  std::condition_variable cv_;
  std::queue<std::string> lines_;
  bool stop_ = false;
  int written_ = 0;
  std::thread worker_;
};

// A container and a mutex, no condition variable.
class History {
 public:
  void record(int v) {
    std::lock_guard<std::mutex> lock(mu_);
    values_.push_back(v);
  }

  int sum() {
    std::lock_guard<std::mutex> lock(mu_);
    int s = 0;
    for (int v : values_) {
      s += v;
    }
    return s;
  }

 private:
  std::mutex mu_;
  std::vector<int> values_;
};

// A condition variable over a flag, no container.
class Gate {
 public:
  void open() {
    {
      std::lock_guard<std::mutex> lock(mu_);
      open_ = true;
    }
    cv_.notify_all();
  }

  void wait() {
    std::unique_lock<std::mutex> lock(mu_);
    cv_.wait(lock, [this] { return open_; });
  }

 private:
  std::mutex mu_;
  std::condition_variable cv_;
  bool open_ = false;
};

}  // namespace

int run_chan() {
  BlockingQueue<Job> jobs;
  std::thread c(consumer, std::ref(jobs));
  producer(jobs, 3);
  c.join();

  BlockingQueue<std::string> names;
  int n = 0;
  std::thread r([&names, &n] { n = read_names(names); });
  send_names(names);
  r.join();

  Logger log;
  log.start();
  log.log("abc");
  log.log("de");
  int written = log.stop();

  History h;
  h.record(4);
  h.record(5);
  Gate gate;
  gate.open();
  gate.wait();
  return g_done + n + written + h.sum();
}

}  // namespace ind::ch
