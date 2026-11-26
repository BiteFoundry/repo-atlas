#include "mini/commands.hpp"

#include <cstdio>
#include <cstring>

#include "mini/clib.h"
#include "mini/jobs.hpp"

namespace mini::cmd {

namespace {

struct Command {
  const char *name;
  int (*fn)(int argc, char **argv);
};

// Calls into the C library through its extern "C" API.
int cmd_count(int argc, char **argv) {
  mini_counter *c = counter_new(argc > 0 ? argv[0] : "alpha");
  counter_add(c, argc);
  int v = counter_get(c);
  counter_free(c);
  return v;
}

int cmd_sum(int argc, char **) { return jobs::compute_sum(argc); }

int cmd_help(int, char **) {
  std::puts("count sum help");
  return 0;
}

// A {"name", function} table.
const Command kCommands[] = {
    {"count", cmd_count},
    {"sum", cmd_sum},
    {"help", cmd_help},
};

}  // namespace

// Dispatch loop over the table.
int dispatch(const char *name, int argc, char **argv) {
  for (const Command &c : kCommands) {
    if (std::strcmp(c.name, name) == 0) {
      return c.fn(argc, argv);
    }
  }
  return cmd_help(argc, argv);
}

}  // namespace mini::cmd
