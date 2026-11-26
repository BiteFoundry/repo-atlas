#include "remote.hpp"

#include "cli/util.h"

namespace cpptool {

const Remote::Entry Remote::kEntries[] = {
    {"add", &Remote::add},
    {"list", &Remote::list},
};

int Remote::dispatch(const Args &args) {
  if (args.empty()) {
    return usage();
  }
  for (const Entry &e : kEntries) {
    if (e.name == args[0]) {
      return (this->*e.run)(args);
    }
  }
  return usage();
}

int Remote::add(const Args &args) {
  if (args.size() < 2) {
    return usage();
  }
  // A value the user typed, compared once: not a subcommand.
  if (args[1] == "origin") {
    cli_say("origin is the default name");
  }
  ++count_;
  return cli_say(args[1].c_str());
}

int Remote::list(const Args &) { return cli_say(count_ ? "some" : "none"); }

}  // namespace cpptool
