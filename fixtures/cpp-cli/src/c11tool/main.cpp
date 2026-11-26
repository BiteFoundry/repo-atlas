// c11tool: CLI11 subcommands (callbacks, parsed checks, got_subcommand) with a nested group.
#include <cstdio>
#include <string>

#include <CLI/CLI.hpp>

#include "items.hpp"

int main(int argc, char **argv) {
  CLI::App app{"c11tool: CLI11 style subcommands", "c11tool"};
  app.require_subcommand(1);
  bool verbose = false;
  app.add_flag("-v,--verbose", verbose, "More output");

  std::string name;
  int count = 1;
  CLI::App *add = app.add_subcommand("add", "Add an item");
  add->add_option("name", name, "Item name")->required();
  add->add_option("-n,--count", count, "How many");
  add->callback([&]() { c11::add_item(name, count); });

  bool all = false;
  CLI::App *list = app.add_subcommand("list", "List the items");
  list->add_flag("-a,--all", all, "Show all");

  CLI::App *remote = app.add_subcommand("remote", "Manage remotes");
  remote->require_subcommand(1);
  remote->add_subcommand("add", "Add a remote")->callback(c11::remote_add);
  std::string rm_name;
  CLI::App *rm = remote->add_subcommand("rm", "Remove a remote");
  rm->add_option("name", rm_name, "Remote name")->required();

  app.add_subcommand("gc", "Collect garbage");
  app.add_subcommand("version", "Print the version")->callback([]() { std::puts("c11tool 1.0"); });
  app.add_subcommand("debug", "Not handled anywhere");

  CLI11_PARSE(app, argc, argv);

  if (*list) {
    return c11::list_items(all || verbose);
  }
  if (rm->parsed()) {
    return c11::remote_rm(rm_name);
  }
  if (app.got_subcommand("gc")) {
    return c11::gc();
  }
  return 0;
}
