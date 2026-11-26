#include "ops.hpp"

#include <cstdio>

#include "cli/util.h"

namespace cpptool {

namespace {

bool trace = false;

int log_short() { return cli_say("short log"); }

int log_long(const Args &args) {
  for (const std::string &a : args) {
    cli_say(a.c_str());
  }
  return 0;
}

}  // namespace

int usage() { return cli_say("usage: cpptool init|status|remote|log|gc") + 2; }

int run_init(const Args &args) { return cli_say(args.empty() ? "." : args[0].c_str()); }

int run_status(bool short_form) { return cli_say(short_form ? "ok" : (trace ? "status: ok (trace)" : "status: ok")); }

// cpptool log [short|long]: without a word it prints the default log, so `cpptool log` stays a command.
int run_log(const Args &args) {
  if (!args.empty()) {
    if (args[0] == "short") {
      return log_short();
    }
    if (args[0] == "long") {
      return log_long(args);
    }
  }
  return cli_say("log");
}

int run_gc() { return cli_say("gc"); }

int run_external(std::string_view name) {
  std::printf("external %.*s\n", static_cast<int>(name.size()), name.data());
  return 1;
}

void enable_trace() { trace = true; }

}  // namespace cpptool
