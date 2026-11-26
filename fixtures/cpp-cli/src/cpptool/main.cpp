// cpptool: std::string and std::string_view comparisons on argv[1].
#include <cstdlib>
#include <string>
#include <string_view>

#include "ops.hpp"
#include "remote.hpp"

int main(int argc, char **argv) {
  const char *mode = std::getenv("CPPTOOL_MODE");
  if (mode && std::string(mode) == "trace") {
    cpptool::enable_trace();
  }
  if (argc < 2) {
    return cpptool::usage();
  }
  std::string cmd = argv[1];
  cpptool::Args rest(argv + 2, argv + argc);
  if (cmd == "-h" || cmd == "--help") {
    return cpptool::usage();
  }
  if (cmd == "init") {
    return cpptool::run_init(rest);
  }
  if (cmd == "status") {
    return cpptool::run_status(!rest.empty() && rest[0] == "-s");
  }
  if (cmd == "remote") {
    cpptool::Remote remote;
    return remote.dispatch(rest);
  }
  std::string_view word{argv[1]};
  if (word.compare("log") == 0) {
    return cpptool::run_log(rest);
  }
  if (word == "gc") {
    return cpptool::run_gc();
  }
  if (word.substr(0, 4) == "git-") {
    return cpptool::run_external(word.substr(4));
  }
  return cpptool::usage();
}
