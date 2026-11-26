// The toolkit's C++ API (installed): a fixed-size ring of ints and a few statistics.
#ifndef TK_RING_HPP
#define TK_RING_HPP

#include <cstddef>
#include <vector>

namespace tk {

class Ring {
 public:
  explicit Ring(std::size_t capacity);
  bool push(int value);
  int pop();
  int at(std::size_t i) const;
  std::size_t size() const { return count_; }
  bool full() const { return count_ == slots_.size(); }

 private:
  std::vector<int> slots_;
  std::size_t head_ = 0;
  std::size_t count_ = 0;
};

int sum(const Ring &ring);
int mean(const Ring &ring);
int version();
bool self_test();

}  // namespace tk

#endif
