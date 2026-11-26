#pragma once
#include <string>

namespace calc::util {

/// Removes the spaces around a text.
inline std::string trim(const std::string &s) {
  std::size_t a = s.find_first_not_of(' ');
  if (a == std::string::npos) return "";
  std::size_t b = s.find_last_not_of(' ');
  return s.substr(a, b - a + 1);
}

}  // namespace calc::util
