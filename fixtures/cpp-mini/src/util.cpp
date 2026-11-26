#include "mini/util.hpp"

#include <cstdio>

#include "mini/stack.hpp"

namespace mini::util {

void log_line(const char *file, int line, const std::string &msg) {
  std::fprintf(stderr, "%s:%d %s\n", file, line, msg.c_str());
}

}  // namespace mini::util

namespace mini {

void note_push(std::size_t size) {
  if (size > 100) {
    util::log_line("stack", static_cast<int>(size), "big stack");
  }
}

}  // namespace mini
