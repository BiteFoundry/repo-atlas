#pragma once
#include <string>

namespace calc::util {

/// Removes the spaces and tabs around a text.
inline std::string trim(const std::string &s) {
  const char *space = " \t";
  std::size_t a = s.find_first_not_of(space);
  if (a == std::string::npos) return "";
  std::size_t b = s.find_last_not_of(space);
  return s.substr(a, b - a + 1);
}

}  // namespace calc::util
