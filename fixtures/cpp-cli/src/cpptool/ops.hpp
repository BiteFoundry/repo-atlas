#pragma once

#include <string>
#include <string_view>
#include <vector>

namespace cpptool {

using Args = std::vector<std::string>;

int usage();
int run_init(const Args &args);
int run_status(bool short_form);
int run_log(const Args &args);
int run_gc();
int run_external(std::string_view name);
void enable_trace();

}  // namespace cpptool
