// c11split: CLI11 subcommands defined in several functions that get the app (or return a
// subcommand), picked by callbacks there and by an `if` after parsing in main.
#include <CLI/CLI.hpp>

#include "jobs.hpp"

static void add_store_commands(CLI::App &app) {
  CLI::App *put = app.add_subcommand("put", "Store a value");
  put->callback([] { split::put(); });
  app.add_subcommand("drop", "Drop a value")->callback(split::drop);
}

static CLI::App *add_remote(CLI::App *app) {
  CLI::App *remote = app->add_subcommand("remote", "Manage remotes");
  remote->add_subcommand("add", "Add a remote")->callback([] { split::remote_add(); });
  return remote;
}

// nothing calls it, so its subcommand has no program
void add_ghost(CLI::App &app) { app.add_subcommand("ghost", "Never added")->callback(split::ghost); }

int main(int argc, char **argv) {
  CLI::App app{"c11split: subcommands defined in several functions", "c11split"};
  add_store_commands(app);
  CLI::App *remote = add_remote(&app);
  CLI::App *rm = remote->add_subcommand("rm", "Remove a remote");
  CLI11_PARSE(app, argc, argv);
  if (*rm) {
    return split::remote_rm();
  }
  return 0;
}
