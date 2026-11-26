// A friend operator, a logging macro and destructors (synthetic test code).
#pragma once

namespace precise {

bool same_chars(const char* a, const char* b);

struct Name {
  const char* s;
  friend bool operator==(const Name& a, const Name& b) { return same_chars(a.s, b.s); }
};

void log_line(const char* file, int line, int value);

#define PRECISE_LOG(v) ::precise::log_line(__FILE__, __LINE__, (v))

// Releases what it holds when it goes out of scope.
struct Guard {
  int* slot;
  ~Guard();
};

int scoped(int* slot);
int named(const char* a, const char* b);
void drop(Guard* g);

}  // namespace precise
