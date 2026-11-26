// Stand-in for Crow written for the repo-atlas fixture (not the library's code). It keeps only the
// names and shapes the route detector reads: CROW_ROUTE(app, "/x"), CROW_BP_ROUTE(bp, "/x"),
// CROW_CATCHALL_ROUTE(app), .methods(...), "POST"_method, crow::HTTPMethod, crow::Blueprint and
// register_blueprint. Requests run in process through handle().
#pragma once

#include <cstddef>
#include <functional>
#include <memory>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace crow {

enum class HTTPMethod { Get, Post, Put, Delete, Patch };

constexpr bool same_text(const char *a, const char *b) {
  return *a == *b && (*a == '\0' || same_text(a + 1, b + 1));
}

struct request {
  HTTPMethod method = HTTPMethod::Get;
  std::string url;
  std::string body;
};

struct response {
  int code = 200;
  std::string body;
  response() = default;
  response(const char *b) : body(b) {}
  response(std::string b) : body(std::move(b)) {}
  response(int c, std::string b) : code(c), body(std::move(b)) {}
};

namespace black_magic {
// Crow derives the handler's argument types from the "<int>" parts of the rule; here only the count.
constexpr unsigned get_parameter_tag(const char *s) { return *s == '\0' ? 0 : (*s == '<') + get_parameter_tag(s + 1); }
}  // namespace black_magic

class Rule {
 public:
  explicit Rule(std::string rule) : rule_(std::move(rule)) {}
  template <typename... M>
  Rule &methods(M... m) {
    methods_ = {m...};
    return *this;
  }
  template <typename F>
  void operator()(F f) {
    handler_ = [f](const request &req, const std::string &arg) -> response {
      if constexpr (std::is_invocable_v<F>) {
        (void)req;
        (void)arg;
        return response(f());
      } else if constexpr (std::is_invocable_v<F, int>) {
        (void)req;
        return response(f(std::stoi(arg)));
      } else {
        (void)arg;
        return response(f(req));
      }
    };
  }
  const std::string &rule() const { return rule_; }
  bool allows(HTTPMethod m) const {
    if (methods_.empty()) return m == HTTPMethod::Get;
    for (auto x : methods_)
      if (x == m) return true;
    return false;
  }
  response run(const request &req, const std::string &arg) const { return handler_ ? handler_(req, arg) : response(500, ""); }

 private:
  std::string rule_;
  std::vector<HTTPMethod> methods_;
  std::function<response(const request &, const std::string &)> handler_;
};

class Blueprint {
 public:
  explicit Blueprint(std::string prefix) : prefix_(std::move(prefix)) {}
  template <unsigned Tag>
  Rule &new_rule_tagged(const std::string &rule) {
    rules_.push_back(std::make_unique<Rule>(rule));
    return *rules_.back();
  }
  void register_blueprint(Blueprint &child) { children_.push_back(&child); }

 private:
  template <typename...>
  friend class Crow;
  std::string prefix_;
  std::vector<std::unique_ptr<Rule>> rules_;
  std::vector<Blueprint *> children_;
};

template <typename... Middlewares>
class Crow {
 public:
  template <unsigned Tag>
  Rule &route(const std::string &rule) {
    rules_.push_back(std::make_unique<Rule>(rule));
    return *rules_.back();
  }
  Rule &catchall_route() { return catchall_; }
  Crow &register_blueprint(Blueprint &bp) {
    blueprints_.push_back(&bp);
    return *this;
  }
  Crow &port(int p) {
    port_ = p;
    return *this;
  }
  void run() {}

  // One request through the rules: "<int>" matches one path segment.
  response handle(HTTPMethod m, const std::string &url) const {
    request req{m, url, ""};
    std::string arg;
    for (const auto &r : rules_)
      if (r->allows(m) && match(r->rule(), url, arg)) return r->run(req, arg);
    for (const Blueprint *bp : blueprints_) {
      response res;
      if (in_blueprint(*bp, "/" + bp->prefix_, req, res)) return res;
    }
    return catchall_.run(req, "");
  }

 private:
  static bool match(const std::string &rule, const std::string &url, std::string &arg) {
    std::size_t p = rule.find("<int>");
    if (p == std::string::npos) return rule == url;
    if (url.compare(0, p, rule, 0, p) != 0) return false;
    std::size_t end = url.find('/', p);
    arg = url.substr(p, end == std::string::npos ? std::string::npos : end - p);
    std::string rest = end == std::string::npos ? "" : url.substr(end);
    return !arg.empty() && rest == rule.substr(p + 5);
  }
  static bool in_blueprint(const Blueprint &bp, const std::string &prefix, const request &req, response &res) {
    std::string arg;
    for (const auto &r : bp.rules_)
      if (r->allows(req.method) && match(prefix + r->rule(), req.url, arg)) {
        res = r->run(req, arg);
        return true;
      }
    for (const Blueprint *c : bp.children_)
      if (in_blueprint(*c, prefix + "/" + c->prefix_, req, res)) return true;
    return false;
  }
  std::vector<std::unique_ptr<Rule>> rules_;
  std::vector<Blueprint *> blueprints_;
  Rule catchall_{""};
  int port_ = 0;
};

using SimpleApp = Crow<>;

}  // namespace crow

constexpr crow::HTTPMethod operator""_method(const char *s, std::size_t) {
  return crow::same_text(s, "POST")     ? crow::HTTPMethod::Post
         : crow::same_text(s, "PUT")    ? crow::HTTPMethod::Put
         : crow::same_text(s, "DELETE") ? crow::HTTPMethod::Delete
         : crow::same_text(s, "PATCH")  ? crow::HTTPMethod::Patch
                                        : crow::HTTPMethod::Get;
}

#define CROW_ROUTE(app, url) app.template route<::crow::black_magic::get_parameter_tag(url)>(url)
#define CROW_BP_ROUTE(blueprint, url) blueprint.new_rule_tagged<::crow::black_magic::get_parameter_tag(url)>(url)
#define CROW_CATCHALL_ROUTE(app) app.catchall_route()
