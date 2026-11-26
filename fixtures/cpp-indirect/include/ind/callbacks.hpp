#pragma once

#include <functional>
#include <vector>

namespace ind::cb {

// Registers listeners in a container and calls them later.
class EventBus {
 public:
  using Listener = std::function<void(int)>;
  void subscribe(Listener l);
  void watch(Listener l);
  int publish(int v);

 private:
  std::vector<Listener> listeners_;
  std::vector<Listener> watchers_;
};

// Holds one std::function member.
class Job {
 public:
  void on_done(std::function<void(int)> cb);
  void finish(int v);
  void cancel();

 private:
  std::function<void(int)> done_;
  int state_ = 0;
};

}  // namespace ind::cb
