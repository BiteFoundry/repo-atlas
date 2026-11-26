// A header-only stand-in for CLI11 kept inside the repository, the way projects vendor CLI11.hpp.
// Written for this fixture: it copies only the names of the CLI11 calls the extractor reads (App,
// add_subcommand, callback, parse, operator bool, help, get_name, CLI11_PARSE). It is not CLI11
// code. Its bodies are written here, and the extractor tells it by these names and leaves it out.
#pragma once

#include <functional>
#include <memory>
#include <string>
#include <vector>

namespace CLI {

class App {
 public:
  explicit App(std::string description = "", std::string name = "")
      : description_(std::move(description)), name_(std::move(name)) {}

  App *add_subcommand(std::string name, std::string description = "") {
    subcommands_.push_back(std::make_unique<App>(std::move(description), std::move(name)));
    return subcommands_.back().get();
  }

  App *callback(std::function<void()> f) {
    callback_ = std::move(f);
    return this;
  }

  void parse(int argc, const char *const *argv) {
    for (int i = 1; i < argc; i++) {
      for (auto &s : subcommands_) {
        if (s->name_ == argv[i]) {
          s->run();
        }
      }
    }
  }

  explicit operator bool() const { return parsed_; }

  std::string help() const {
    std::string out = description_ + "\n";
    for (const auto &s : subcommands_) {
      out += "  " + s->get_name() + "\n";
    }
    return out;
  }

  std::string get_name() const { return name_; }

 private:
  void run() {
    parsed_ = true;
    if (callback_) {
      callback_();
    }
  }

  std::string description_;
  std::string name_;
  std::vector<std::unique_ptr<App>> subcommands_;
  std::function<void()> callback_;
  bool parsed_ = false;
};

}  // namespace CLI

#define CLI11_PARSE(app, argc, argv) (app).parse((argc), (argv))
