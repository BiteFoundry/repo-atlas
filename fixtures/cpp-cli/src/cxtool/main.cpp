// cxtool: cxxopts options with a positional "command" word compared after parsing.
#include <cstdio>
#include <exception>
#include <string>
#include <vector>

#include <cxxopts.hpp>

#include "cli/util.h"

namespace cx {

namespace {

bool json = false;

}  // namespace

int usage() { return cli_say("usage: cxtool [-l] [-f text|json] build|clean [args]") + 2; }

int list_targets() { return cli_say("targets: all"); }

void use_json() { json = true; }

int build(const std::vector<std::string> &args) {
  for (const std::string &a : args) {
    cli_say(a.c_str());
  }
  return json ? cli_say("{\"built\": true}") : cli_say("built");
}

int clean() { return cli_say("cleaned"); }

}  // namespace cx

int main(int argc, char **argv) {
  cxxopts::Options options("cxtool", "cxxopts style options");
  options.add_options()("h,help", "Print help")("l,list", "List the targets")(
      "f,format", "Output format", cxxopts::value<std::string>()->default_value("text"))(
      "command", "What to do", cxxopts::value<std::string>())("args", "Arguments", cxxopts::value<std::vector<std::string>>());
  options.parse_positional({"command", "args"});
  cxxopts::ParseResult result;
  try {
    result = options.parse(argc, argv);
  } catch (const std::exception &e) {
    std::fprintf(stderr, "%s\n", e.what());
    return 2;
  }
  if (result.count("help")) {
    std::puts(options.help().c_str());
    return 0;
  }
  if (result.count("list")) {
    return cx::list_targets();
  }
  if (result["format"].as<std::string>() == "json") {
    cx::use_json();
  }
  if (!result.count("command")) {
    return cx::usage();
  }
  const std::string cmd = result["command"].as<std::string>();
  int rc = 0;
  if (cmd == "build") {
    rc = cx::build(result["args"].as<std::vector<std::string>>());
  } else if (cmd == "clean") {
    rc = cx::clean();
  } else {
    rc = cx::usage();
  }
  return rc;
}
