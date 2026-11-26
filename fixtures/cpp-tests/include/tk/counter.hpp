// A counter class exported from tkapi as a whole: TK_API is on the class (installed).
#ifndef TK_COUNTER_HPP
#define TK_COUNTER_HPP

#include "tk/tk.h"

namespace tk {

class TK_API Counter {
 public:
  explicit Counter(int start);
  void add(int n);
  int value() const;

 private:
  int step() const;
  int v_;
};

}  // namespace tk

#endif
