// c11v: CLI11 from a header kept in the repository (third_party/CLI11.hpp). Its functions are
// repository functions; the subcommands are still told by the CLI11 names, and its functions are
// library code to the CLI reading (never a handler).
#include <iostream>

#include "show.hpp"
#include "third_party/CLI11.hpp"

int main(int argc, char **argv) {
  CLI::App app{"c11v: vendored CLI11", "c11v"};
  CLI::App *show = app.add_subcommand("show", "Show the items");
  CLI::App *usage = app.add_subcommand("usage", "Print the usage");
  app.add_subcommand("clear", "Clear the items")->callback(vend::clear);
  CLI11_PARSE(app, argc, argv);
  if (*show) {
    return vend::show(app.get_name());
  }
  if (*usage) {
    std::cout << app.help();
    return 0;
  }
  return 0;
}
