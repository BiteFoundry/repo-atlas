#include "cmds.hpp"

#include <cstdio>
#include <cstdlib>
#include <functional>
#include <map>
#include <string_view>
#include <unordered_map>

#include "cli/util.h"

namespace mapcli {

int usage() { return cli_say("usage: mapcli push|pop|config|level|help") + 2; }

int push(const Args &args) {
  for (const auto &a : args) {
    cli_say(a.c_str());
  }
  return 0;
}

int pop(const Args &args) { return args.empty() ? usage() : cli_say(args.back().c_str()); }

int config_get(const Args &args) { return args.size() > 1 ? cli_say(args[1].c_str()) : usage(); }

int config_set(const Args &args) { return args.size() > 2 ? cli_say(args[2].c_str()) : usage(); }

// a function-local unordered_map with std::function values, looked up with find
int config(const Args &args) {
  static const std::unordered_map<std::string_view, std::function<int(const Args &)>> kSub = {
      {"get", config_get},
      {"set", &config_set},
  };
  if (args.empty()) {
    return usage();
  }
  auto it = kSub.find(args[0]);
  if (it == kSub.end()) {
    return usage();
  }
  return it->second(args);
}

int set_level(const Args &args) {
  // a map without functions: the names are values, not commands
  static const std::map<std::string, int> kLevels = {{"debug", 0}, {"info", 1}, {"warn", 2}};
  if (args.empty() || kLevels.count(args[0]) == 0) {
    fail("unknown level");
  }
  std::printf("level %d\n", kLevels.at(args[0]));
  return 0;
}

void fail(const std::string &why) {
  cli_say(why.c_str());
  std::exit(2);
}

}  // namespace mapcli
