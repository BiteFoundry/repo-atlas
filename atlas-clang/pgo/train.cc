// PGO training corpus: train.py parses it with and without the precompiled train_hdr.h.
#include "train_hdr.h"

namespace train {
namespace {

struct Leaf final : Node {
  explicit Leaf(double v) : value(v) {}
  Kind kind() const override { return Kind::Leaf; }
  double eval(const Env &) const override { return value; }
  std::string describe() const override { return std::to_string(value); }
  double value;
};

struct Var final : Node {
  explicit Var(std::string n) : name(std::move(n)) {}
  Kind kind() const override { return Kind::Var; }
  double eval(const Env &env) const override {
    auto it = env.find(name);
    return it == env.end() ? 0.0 : it->second;
  }
  std::string describe() const override { return name; }
  std::string name;
};

struct Binary final : Node {
  Binary(char o, NodePtr l, NodePtr r) : op(o), lhs(std::move(l)), rhs(std::move(r)) {}
  Kind kind() const override { return Kind::Binary; }
  double eval(const Env &env) const override {
    double a = lhs->eval(env), b = rhs->eval(env);
    switch (op) {
    case '+': return a + b;
    case '-': return a - b;
    case '*': return a * b;
    default: return b == 0 ? 0 : a / b;
    }
  }
  std::string describe() const override { return "(" + lhs->describe() + ' ' + op + ' ' + rhs->describe() + ")"; }
  char op;
  NodePtr lhs, rhs;
};

class Parser {
public:
  explicit Parser(std::string_view text) : text_(text) {}
  NodePtr expr() { return binary("+-", [this] { return binary("*/", [this] { return atom(); }); }); }

private:
  template <typename Next> NodePtr binary(std::string_view ops, Next next) {
    NodePtr lhs = next();
    for (char c = peek(); c != '\0' && ops.find(c) != std::string_view::npos; c = peek()) {
      ++pos_;
      lhs = std::make_unique<Binary>(c, std::move(lhs), next());
    }
    return lhs;
  }
  NodePtr atom() {
    if (peek() == '(') {
      ++pos_;
      NodePtr inner = expr();
      peek();
      ++pos_;
      return inner;
    }
    std::size_t start = pos_;
    while (pos_ < text_.size() && (std::isalnum(static_cast<unsigned char>(text_[pos_])) || text_[pos_] == '.'))
      ++pos_;
    std::string tok(text_.substr(start, pos_ - start));
    if (!tok.empty() && std::isdigit(static_cast<unsigned char>(tok[0])))
      return std::make_unique<Leaf>(std::stod(tok));
    return std::make_unique<Var>(std::move(tok));
  }
  char peek() {
    while (pos_ < text_.size() && text_[pos_] == ' ')
      ++pos_;
    return pos_ < text_.size() ? text_[pos_] : '\0';
  }
  std::string_view text_;
  std::size_t pos_ = 0;
};

std::vector<std::string> tokens_of(std::string_view text) {
  std::vector<std::string> out; // returned by NRVO
  std::string cur;
  for (char c : text) {
    if (c != ' ')
      cur += c;
    else if (!cur.empty())
      out.push_back(std::exchange(cur, {}));
  }
  if (!cur.empty())
    out.push_back(cur);
  return out;
}

std::map<std::string, std::size_t> histogram(const std::vector<std::string> &words) {
  std::map<std::string, std::size_t> counts;
  std::for_each(words.begin(), words.end(), [&counts](const std::string &w) { ++counts[w]; });
  return counts;
}

template <typename Range, typename Pred> auto count_where(const Range &r, Pred &&p) {
  return std::count_if(std::begin(r), std::end(r), std::forward<Pred>(p));
}

struct Logger : Counter<Logger> {
  std::vector<std::size_t> seen;
  void on_hit(std::size_t n) { seen.push_back(n); }
};

} // namespace

std::optional<NodePtr> Registry::make(std::string_view name, double arg) const {
  auto it = factories_.find(std::string(name));
  return it == factories_.end() ? std::nullopt : std::optional<NodePtr>(it->second(arg));
}

std::string render(const Value &v) {
  return std::visit(Overloaded{[](std::int64_t i) { return std::to_string(i); },
                               [](double d) { return std::to_string(d); },
                               [](const std::string &s) { return '"' + s + '"'; }},
                    v);
}

NodePtr parse_expr(std::string_view text) { return Parser(text).expr(); }

} // namespace train

int main() {
  using namespace train;
  Registry reg;
  reg.add("leaf", [](double v) -> NodePtr { return std::make_unique<Leaf>(v); });
  SortedVec<int> sorted;
  for (int i : {5, 3, 9, 1})
    sorted.insert(i);
  int sum = 0;
  sorted.each([&sum](auto i) { sum += i; });
  Env env{{"x", 2.0}, {"y", 3.5}};
  NodePtr e = parse_expr("(x + 1.5) * y - 4 / 2");
  auto words = tokens_of("a b a c b a");
  auto counts = histogram(words);
  std::string joined;
  for (const Value &v : std::vector<Value>{std::int64_t{42}, 2.5, std::string("pgo")})
    joined += render(v);
  Logger log;
  for (int i = 0; i < 3; ++i)
    log.hit();
  auto made = reg.make("leaf", 7.0);
  return TRAIN_CHECK(sorted.contains(9) && sum == 18) + TRAIN_CHECK(counts["a"] == 3) +
         TRAIN_CHECK(e->eval(env) == 10.25 && e->kind() == Kind::Binary && !e->describe().empty()) +
         TRAIN_CHECK(made && (*made)->eval(env) == 7.0 && log.seen.size() == 3 && !joined.empty()) +
         TRAIN_CHECK(count_where(words, [](const std::string &w) { return w == "b"; }) == 2);
}
