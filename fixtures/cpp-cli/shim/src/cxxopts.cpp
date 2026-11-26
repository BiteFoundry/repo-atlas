// The cxxopts stand-in's code (see include/cxxopts.hpp). Written for this fixture.
#include "cxxopts.hpp"

#include <stdexcept>
#include <utility>

namespace cxxopts {

Value::Value(bool takes_arg) : takes_arg_(takes_arg) {}

std::shared_ptr<Value> Value::default_value(const std::string &value) {
  default_ = value;
  has_default_ = true;
  return std::make_shared<Value>(*this);
}

template <>
std::shared_ptr<Value> value<std::string>() {
  return std::make_shared<Value>(true);
}

template <>
std::shared_ptr<Value> value<std::vector<std::string>>() {
  return std::make_shared<Value>(true);
}

template <>
std::string OptionValue::as<std::string>() const {
  return values_.empty() ? std::string() : values_.back();
}

template <>
std::vector<std::string> OptionValue::as<std::vector<std::string>>() const {
  return values_;
}

std::size_t ParseResult::count(const std::string &name) const {
  auto it = values_.find(name);
  return it == values_.end() ? 0 : it->second.values_.size();
}

const OptionValue &ParseResult::operator[](const std::string &name) const {
  auto it = values_.find(name);
  return it == values_.end() ? empty_ : it->second;
}

OptionAdder::OptionAdder(Options &options) : options_(options) {}

OptionAdder &OptionAdder::operator()(const std::string &names, const std::string &desc) {
  return (*this)(names, desc, std::make_shared<Value>(false));
}

OptionAdder &OptionAdder::operator()(const std::string &names, const std::string &desc, std::shared_ptr<Value> value) {
  Options::Spec spec;
  std::size_t comma = names.find(',');
  if (comma == std::string::npos) {
    spec.long_name = names;
  } else {
    spec.short_name = names.substr(0, comma);
    spec.long_name = names.substr(comma + 1);
  }
  spec.desc = desc;
  spec.value = std::move(value);
  options_.specs_.push_back(spec);
  return *this;
}

Options::Options(std::string program, std::string help_string) : program_(std::move(program)), help_(std::move(help_string)) {}

OptionAdder Options::add_options() { return OptionAdder(*this); }

void Options::parse_positional(std::vector<std::string> names) { positional_ = std::move(names); }

ParseResult Options::parse(int argc, const char *const *argv) {
  ParseResult result;
  std::size_t next = 0;
  for (int i = 1; i < argc; i++) {
    std::string a = argv[i];
    const Spec *found = nullptr;
    for (const Spec &s : specs_) {
      if ((!s.short_name.empty() && a == "-" + s.short_name) || a == "--" + s.long_name) {
        found = &s;
      }
    }
    if (found) {
      std::string v = "true";
      if (found->value->takes_arg_) {
        if (i + 1 >= argc) {
          throw std::runtime_error(a + " needs a value");
        }
        v = argv[++i];
      }
      result.values_[found->long_name].values_.push_back(v);
      continue;
    }
    if (next >= positional_.size()) {
      throw std::runtime_error("unexpected argument " + a);
    }
    result.values_[positional_[next]].values_.push_back(a);
    if (positional_[next] != positional_.back()) {
      next++;
    }
  }
  for (const Spec &s : specs_) {
    if (s.value->has_default_ && !result.values_.count(s.long_name)) {
      result.values_[s.long_name].values_.push_back(s.value->default_);
    }
  }
  return result;
}

std::string Options::help() const {
  std::string out = program_ + " - " + help_ + "\n";
  for (const Spec &s : specs_) {
    out += "  --" + s.long_name + "  " + s.desc + "\n";
  }
  return out;
}

}  // namespace cxxopts
