#include "items.hpp"

#include <cstdio>

#include "cli/util.h"

namespace c11 {

namespace {

int stored = 0;

}  // namespace

void add_item(const std::string &name, int count) {
  stored += count;
  cli_say(name.c_str());
}

int list_items(bool all) { return cli_say(all || stored ? "items" : "none"); }

void remote_add() { cli_say("remote added"); }

int remote_rm(const std::string &name) { return cli_say(name.c_str()); }

int gc() {
  std::printf("gc %d\n", stored);
  return 0;
}

}  // namespace c11
