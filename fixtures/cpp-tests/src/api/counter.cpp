// tk::Counter (include/tk/counter.hpp) and tk::DebugProbe (include/tk/detail.h).
#include "tk/counter.hpp"
#include "tk/detail.h"

namespace tk {

Counter::Counter(int start) : v_(start) {}

void Counter::add(int n) { v_ += n * step(); }

int Counter::value() const { return v_; }

int Counter::step() const { return 1; }

int DebugProbe::peek() const { return Counter(0).value(); }

}  // namespace tk
