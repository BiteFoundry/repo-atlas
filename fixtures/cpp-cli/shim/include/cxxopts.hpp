// A small stand-in for cxxopts, written for this fixture. It only copies the names and shapes of the
// cxxopts calls the extractor reads (Options, add_options()(...), value<T>(), parse_positional, parse,
// ParseResult::count, operator[], as<T>()). It is not cxxopts code. Everything is declared here and
// defined in shim/src/cxxopts.cpp, built as a separate CMake project (see CLI/CLI.hpp).
#pragma once

#include <cstddef>
#include <map>
#include <memory>
#include <string>
#include <vector>

namespace cxxopts {

class Value {
 public:
  explicit Value(bool takes_arg);
  std::shared_ptr<Value> default_value(const std::string &value);

  bool takes_arg_;
  std::string default_;
  bool has_default_ = false;
};

template <typename T>
std::shared_ptr<Value> value();
template <>
std::shared_ptr<Value> value<std::string>();
template <>
std::shared_ptr<Value> value<std::vector<std::string>>();

class OptionValue {
 public:
  template <typename T>
  T as() const;

  std::vector<std::string> values_;
};

template <>
std::string OptionValue::as<std::string>() const;
template <>
std::vector<std::string> OptionValue::as<std::vector<std::string>>() const;

class ParseResult {
 public:
  std::size_t count(const std::string &name) const;
  const OptionValue &operator[](const std::string &name) const;

  std::map<std::string, OptionValue> values_;
  OptionValue empty_;
};

class Options;

class OptionAdder {
 public:
  explicit OptionAdder(Options &options);
  OptionAdder &operator()(const std::string &names, const std::string &desc);
  OptionAdder &operator()(const std::string &names, const std::string &desc, std::shared_ptr<Value> value);

 private:
  Options &options_;
};

class Options {
 public:
  Options(std::string program, std::string help_string = "");
  OptionAdder add_options();
  void parse_positional(std::vector<std::string> names);
  ParseResult parse(int argc, const char *const *argv);
  std::string help() const;

  struct Spec {
    std::string short_name;
    std::string long_name;
    std::string desc;
    std::shared_ptr<Value> value;
  };
  std::string program_;
  std::string help_;
  std::vector<Spec> specs_;
  std::vector<std::string> positional_;
};

}  // namespace cxxopts
