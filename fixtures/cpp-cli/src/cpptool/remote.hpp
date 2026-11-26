#pragma once

#include <string_view>

#include "ops.hpp"

namespace cpptool {

// cpptool remote add|list: a table of {"name", member function pointer} inside a class.
class Remote {
 public:
  int dispatch(const Args &args);

 private:
  int add(const Args &args);
  int list(const Args &args);

  struct Entry {
    std::string_view name;
    int (Remote::*run)(const Args &args);
  };
  static const Entry kEntries[];

  int count_ = 0;
};

}  // namespace cpptool
