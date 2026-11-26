// A small stand-in for CLI11, written for this fixture. It only copies the names and shapes of the
// CLI11 calls the extractor reads (App, add_subcommand, add_option, add_flag, callback, parsed,
// got_subcommand, CLI11_PARSE). It is not CLI11 code. Everything is declared here and defined in
// shim/src/cli11.cpp, which the fixture builds as a separate CMake project, so the shim's code is not
// in the fixture's compile_commands.json (like a library installed outside the repository).
#pragma once

#include <functional>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>

namespace CLI {

class ParseError : public std::runtime_error {
 public:
  ParseError(const std::string &what, int exit_code);
  int get_exit_code() const;

 private:
  int exit_code_;
};

class Option {
 public:
  Option(std::string names, std::string desc, std::string *text, int *number, bool *flag);
  Option *required(bool value = true);

  std::vector<std::string> names_;
  std::string desc_;
  std::string *text_;
  int *number_;
  bool *flag_;
  bool required_ = false;
  bool seen_ = false;
};

class App {
 public:
  explicit App(std::string app_description = "", std::string app_name = "");
  App(const App &) = delete;
  App &operator=(const App &) = delete;
  ~App();

  App *add_subcommand(std::string subcommand_name, std::string subcommand_description = "");
  Option *add_option(std::string option_name, std::string &variable, std::string option_description = "");
  Option *add_option(std::string option_name, int &variable, std::string option_description = "");
  Option *add_flag(std::string flag_name, bool &variable, std::string flag_description = "");
  App *callback(std::function<void()> app_callback);
  App *require_subcommand(int value = 1);

  void parse(int argc, const char *const *argv);
  int exit(const ParseError &e) const;
  bool parsed() const;
  explicit operator bool() const;
  bool got_subcommand(const std::string &subcommand_name) const;
  std::string get_name() const;

 private:
  void parse_from(std::vector<std::string> &args, std::size_t at);
  void run_callbacks() const;

  std::string name_;
  std::string description_;
  std::vector<std::unique_ptr<Option>> options_;
  std::vector<std::unique_ptr<App>> subcommands_;
  std::function<void()> callback_;
  int require_subcommand_ = 0;
  bool parsed_ = false;
};

}  // namespace CLI

#define CLI11_PARSE(app, argc, argv)   \
  try {                                \
    (app).parse((argc), (argv));       \
  } catch (const CLI::ParseError &e) { \
    return (app).exit(e);              \
  }
