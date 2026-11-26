#include "precise/scope.h"

#include <cstdio>
#include <cstring>

namespace precise {

bool same_chars(const char* a, const char* b) { return std::strcmp(a, b) == 0; }

void log_line(const char* file, int line, int value) { std::printf("%s:%d %d\n", file, line, value); }

static void release(int* slot) { *slot = 0; }

Guard::~Guard() { release(slot); }

int scoped(int* slot) {
  Guard g{slot};
  PRECISE_LOG(*slot);
  return *slot;
}

int named(const char* a, const char* b) {
  Name x{a};
  Name y{b};
  PRECISE_LOG(1);
  return x == y ? 1 : 0;
}

void drop(Guard* g) { delete g; }

}  // namespace precise
