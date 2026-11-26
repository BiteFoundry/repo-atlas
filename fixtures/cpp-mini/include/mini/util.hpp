#pragma once

#include <string>

namespace mini::util {

// Header-only, used from shapes.cpp and main.cpp.
inline int clamp_add(int a, int b) {
  long sum = static_cast<long>(a) + b;
  return sum > 1000 ? 1000 : static_cast<int>(sum);
}

void log_line(const char *file, int line, const std::string &msg);

}  // namespace mini::util

// A macro that calls a function.
#define MINI_LOG(msg) ::mini::util::log_line(__FILE__, __LINE__, (msg))
