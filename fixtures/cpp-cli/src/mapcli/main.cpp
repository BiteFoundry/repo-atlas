// mapcli: commands in a std::map, a word assigned after its declaration, a noreturn branch end.
#include <map>
#include <string>

#include "cmds.hpp"

namespace {

using Handler = int (*)(const mapcli::Args &);

const std::map<std::string, Handler> kCommands = {
    {"push", mapcli::push},
    {"pop", &mapcli::pop},
    {"config", mapcli::config},
    {"level", mapcli::set_level},
};

}  // namespace

int main(int argc, char **argv) {
  std::string name;
  if (argc > 1) {
    name = argv[1];
  }
  mapcli::Args rest;
  for (int i = 2; i < argc; i++) {
    rest.emplace_back(argv[i]);
  }
  if (name == "help") {
    mapcli::usage();
    mapcli::fail("help shown");
  }
  auto it = kCommands.find(name);
  if (it != kCommands.end()) {
    return it->second(rest);
  }
  return mapcli::usage();
}
