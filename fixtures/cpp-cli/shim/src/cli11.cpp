// The CLI11 stand-in's code (see include/CLI/CLI.hpp). Written for this fixture.
#include "CLI/CLI.hpp"

#include <cstdio>
#include <sstream>
#include <utility>

namespace CLI {

ParseError::ParseError(const std::string &what, int exit_code) : std::runtime_error(what), exit_code_(exit_code) {}

int ParseError::get_exit_code() const { return exit_code_; }

Option::Option(std::string names, std::string desc, std::string *text, int *number, bool *flag)
    : desc_(std::move(desc)), text_(text), number_(number), flag_(flag) {
  std::stringstream in(names);
  std::string one;
  while (std::getline(in, one, ',')) {
    names_.push_back(one);
  }
}

Option *Option::required(bool value) {
  required_ = value;
  return this;
}

App::App(std::string app_description, std::string app_name)
    : name_(std::move(app_name)), description_(std::move(app_description)) {}

App::~App() = default;

App *App::add_subcommand(std::string subcommand_name, std::string subcommand_description) {
  subcommands_.push_back(std::make_unique<App>(std::move(subcommand_description), std::move(subcommand_name)));
  return subcommands_.back().get();
}

Option *App::add_option(std::string option_name, std::string &variable, std::string option_description) {
  options_.push_back(std::make_unique<Option>(std::move(option_name), std::move(option_description), &variable, nullptr, nullptr));
  return options_.back().get();
}

Option *App::add_option(std::string option_name, int &variable, std::string option_description) {
  options_.push_back(std::make_unique<Option>(std::move(option_name), std::move(option_description), nullptr, &variable, nullptr));
  return options_.back().get();
}

Option *App::add_flag(std::string flag_name, bool &variable, std::string flag_description) {
  options_.push_back(std::make_unique<Option>(std::move(flag_name), std::move(flag_description), nullptr, nullptr, &variable));
  return options_.back().get();
}

App *App::callback(std::function<void()> app_callback) {
  callback_ = std::move(app_callback);
  return this;
}

App *App::require_subcommand(int value) {
  require_subcommand_ = value;
  return this;
}

void App::parse(int argc, const char *const *argv) {
  std::vector<std::string> args(argv + 1, argv + argc);
  parse_from(args, 0);
  run_callbacks();
}

void App::parse_from(std::vector<std::string> &args, std::size_t at) {
  parsed_ = true;
  for (std::size_t i = at; i < args.size(); i++) {
    const std::string &a = args[i];
    for (auto &sub : subcommands_) {
      if (sub->name_ == a) {
        sub->parse_from(args, i + 1);
        i = args.size();
        break;
      }
    }
    if (i == args.size()) {
      break;
    }
    bool used = false;
    for (auto &o : options_) {
      bool named = false;
      for (const std::string &n : o->names_) {
        named = named || n == a;
      }
      bool positional = !o->names_.empty() && o->names_[0][0] != '-' && !o->seen_ && a[0] != '-';
      if (!named && !positional) {
        continue;
      }
      std::string value = a;
      if (named && !o->flag_) {
        if (i + 1 >= args.size()) {
          throw ParseError(a + " needs a value", 106);
        }
        value = args[++i];
      }
      if (o->flag_) {
        *o->flag_ = true;
      } else if (o->number_) {
        *o->number_ = std::stoi(value);
      } else {
        *o->text_ = value;
      }
      o->seen_ = true;
      used = true;
      break;
    }
    if (!used) {
      throw ParseError("unknown argument " + a, 109);
    }
  }
  for (auto &o : options_) {
    if (o->required_ && !o->seen_) {
      throw ParseError(o->names_[0] + " is required", 106);
    }
  }
  int got = 0;
  for (auto &sub : subcommands_) {
    got += sub->parsed_ ? 1 : 0;
  }
  if (got < require_subcommand_) {
    throw ParseError(name_ + " needs a subcommand", 106);
  }
}

void App::run_callbacks() const {
  if (!parsed_) {
    return;
  }
  for (const auto &sub : subcommands_) {
    sub->run_callbacks();
  }
  if (callback_) {
    callback_();
  }
}

int App::exit(const ParseError &e) const {
  std::fprintf(stderr, "%s: %s\n", name_.c_str(), e.what());
  return e.get_exit_code();
}

bool App::parsed() const { return parsed_; }

App::operator bool() const { return parsed_; }

bool App::got_subcommand(const std::string &subcommand_name) const {
  for (const auto &sub : subcommands_) {
    if (sub->name_ == subcommand_name) {
      return sub->parsed_;
    }
  }
  return false;
}

std::string App::get_name() const { return name_; }

}  // namespace CLI
