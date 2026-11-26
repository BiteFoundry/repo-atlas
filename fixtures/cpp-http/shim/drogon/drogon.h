// Stand-in for Drogon written for the repo-atlas fixture (not the library's code). It keeps only
// the names and shapes the route detector reads: drogon::HttpController<T> with METHOD_LIST_BEGIN,
// METHOD_ADD, ADD_METHOD_TO, METHOD_LIST_END; drogon::app().registerHandler(path, handler,
// {methods and filters}); the HttpMethod values Get, Post, ... Requests run in process through
// app().handle(). Unlike Drogon, METHOD_LIST_END also queues the controller's routing so that
// app().run() can set it up without Drogon's object registry.
#pragma once

#include <cstdlib>
#include <cxxabi.h>
#include <functional>
#include <memory>
#include <string>
#include <type_traits>
#include <typeinfo>
#include <utility>
#include <vector>

namespace drogon {

enum HttpMethod { Get, Post, Put, Delete, Patch, Options, Head, Invalid };

class HttpRequest {
 public:
  HttpRequest(HttpMethod m, std::string path) : method_(m), path_(std::move(path)) {}
  HttpMethod method() const { return method_; }
  const std::string &path() const { return path_; }

 private:
  HttpMethod method_;
  std::string path_;
};
using HttpRequestPtr = std::shared_ptr<HttpRequest>;

class HttpResponse {
 public:
  static std::shared_ptr<HttpResponse> newHttpResponse() { return std::make_shared<HttpResponse>(); }
  void setBody(std::string b) { body_ = std::move(b); }
  const std::string &body() const { return body_; }

 private:
  std::string body_;
};
using HttpResponsePtr = std::shared_ptr<HttpResponse>;

namespace internal {
// A method or the name of a filter, as in Drogon's {Get, "LoginFilter"} lists.
struct HttpConstraint {
  HttpConstraint(HttpMethod m) : method(m) {}
  HttpConstraint(const char *filter) : filter(filter) {}
  HttpMethod method = Invalid;
  std::string filter;
};
using Handler = std::function<void(const HttpRequestPtr &, std::function<void(const HttpResponsePtr &)> &&, const std::string &)>;
}  // namespace internal

class HttpAppFramework {
 public:
  template <typename F>
  HttpAppFramework &registerHandler(const std::string &pathPattern, F &&function,
                                    const std::vector<internal::HttpConstraint> &constraints = {}) {
    add(pathPattern, wrap(std::forward<F>(function)), constraints);
    return *this;
  }
  void addRouting(void (*init)()) { inits_.push_back(init); }
  void add(const std::string &path, internal::Handler h, const std::vector<internal::HttpConstraint> &constraints) {
    std::vector<HttpMethod> methods;
    for (const auto &c : constraints)
      if (c.method != Invalid) methods.push_back(c.method);
    routes_.push_back(Route{path, methods, std::move(h)});
  }
  HttpAppFramework &run() {
    for (auto init : inits_) init();
    inits_.clear();
    return *this;
  }
  // One request: a "{name}" part of the pattern matches one path segment.
  std::string handle(HttpMethod m, const std::string &path) const {
    std::string out = "404";
    for (const auto &r : routes_) {
      std::string arg;
      if (!allows(r, m) || !match(r.path, path, arg)) continue;
      r.handler(std::make_shared<HttpRequest>(m, path), [&out](const HttpResponsePtr &res) { out = res->body(); }, arg);
      break;
    }
    return out;
  }

  template <typename F>
  static internal::Handler wrap(F &&f) {
    return [f](const HttpRequestPtr &req, std::function<void(const HttpResponsePtr &)> &&cb, const std::string &arg) {
      if constexpr (std::is_invocable_v<F, const HttpRequestPtr &, std::function<void(const HttpResponsePtr &)> &&>) {
        (void)arg;
        f(req, std::move(cb));
      } else {
        f(req, std::move(cb), arg);
      }
    };
  }

 private:
  struct Route {
    std::string path;
    std::vector<HttpMethod> methods;
    internal::Handler handler;
  };
  static bool allows(const Route &r, HttpMethod m) {
    if (r.methods.empty()) return true;
    for (auto x : r.methods)
      if (x == m) return true;
    return false;
  }
  static bool match(const std::string &pattern, const std::string &path, std::string &arg) {
    std::size_t p = pattern.find('{');
    if (p == std::string::npos) return pattern == path;
    std::size_t close = pattern.find('}', p);
    if (path.compare(0, p, pattern, 0, p) != 0) return false;
    std::size_t end = path.find('/', p);
    arg = path.substr(p, end == std::string::npos ? std::string::npos : end - p);
    std::string rest = end == std::string::npos ? "" : path.substr(end);
    return !arg.empty() && rest == pattern.substr(close + 1);
  }
  std::vector<Route> routes_;
  std::vector<void (*)()> inits_;
};

inline HttpAppFramework &app() {
  static HttpAppFramework instance;
  return instance;
}

template <typename T, bool AutoCreation = true>
class HttpController {
 public:
  static constexpr bool isAutoCreation = AutoCreation;

 protected:
  // "api::v1::Orders" -> "api/v1/Orders", the path METHOD_ADD puts in front of the pattern
  static std::string classPath() {
    int status = 0;
    char *s = abi::__cxa_demangle(typeid(T).name(), nullptr, nullptr, &status);
    std::string name = s ? s : typeid(T).name();
    std::free(s);
    std::string path;
    for (std::size_t i = 0; i < name.size(); i++) {
      if (name.compare(i, 2, "::") == 0) {
        path += '/';
        i++;
      } else {
        path += name[i];
      }
    }
    return path;
  }
  template <typename F>
  static void registerMethod(F &&function, const std::string &pattern,
                             const std::vector<internal::HttpConstraint> &constraints = {},
                             bool classNameInPath = true, const std::string &handlerName = "") {
    (void)handlerName;
    std::string path = classNameInPath ? "/" + classPath() + pattern : pattern;
    app().add(path, [function](const HttpRequestPtr &req, std::function<void(const HttpResponsePtr &)> &&cb, const std::string &arg) {
      static T controller;
      if constexpr (std::is_invocable_v<F, T &, const HttpRequestPtr &, std::function<void(const HttpResponsePtr &)> &&>) {
        (void)arg;
        (controller.*function)(req, std::move(cb));
      } else {
        (controller.*function)(req, std::move(cb), arg);
      }
    }, constraints);
  }
};

}  // namespace drogon

#define METHOD_LIST_BEGIN static void initPathRouting() {
#define METHOD_ADD(method, pattern, ...) registerMethod(&method, pattern, {__VA_ARGS__}, true, #method)
#define ADD_METHOD_TO(method, pattern, ...) registerMethod(&method, pattern, {__VA_ARGS__}, false, #method)
#define METHOD_LIST_END \
  return;               \
  }                     \
  static inline const bool drogonRouting_ = (::drogon::app().addRouting(&initPathRouting), true);
