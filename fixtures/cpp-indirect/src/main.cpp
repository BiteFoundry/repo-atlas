#include <cstdio>

#include "ind/cpool.h"
#include "ind/demos.hpp"

int main() {
  int r = ind::fp::run_fnptr() + ind::tab::run_tables() + ind::cb::run_callbacks() + ind::sp::run_spawn() +
          ind::ch::run_chan() + cpool_demo() + ind::timer::run_timers();
  std::printf("%d\n", r);
  return r == 5520 ? 0 : 1;
}
