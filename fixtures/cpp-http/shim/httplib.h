// Stand-in for cpp-httplib written for the repo-atlas fixture (not the library's code). It keeps
// only the names and shapes the route detector reads: httplib::Server and its Get, Post, Put,
// Patch, Delete, Options, set_error_handler, set_mount_point; Request, Response, Handler; and a
// Client whose Get and Post are requests, not routes. Requests run in process through handle().
#pragma once

#include <functional>
#include <map>
#include <regex>
#include <string>
#include <utility>
#include <vector>

namespace httplib {

struct Request {
  std::string method;
  std::string path;
  std::string body;
  std::vector<std::string> matches;
  std::map<std::string, std::string> path_params;
};

struct Response {
  int status = 200;
  std::string body;
  void set_content(const std::string &s, const char *content_type) {
    body = s;
    type = content_type;
  }
  std::string type;
};

using Handler = std::function<void(const Request &, Response &)>;

class Server {
 public:
  Server &Get(const std::string &pattern, Handler handler) { return add("GET", pattern, std::move(handler)); }
  Server &Post(const std::string &pattern, Handler handler) { return add("POST", pattern, std::move(handler)); }
  Server &Put(const std::string &pattern, Handler handler) { return add("PUT", pattern, std::move(handler)); }
  Server &Patch(const std::string &pattern, Handler handler) { return add("PATCH", pattern, std::move(handler)); }
  Server &Delete(const std::string &pattern, Handler handler) { return add("DELETE", pattern, std::move(handler)); }
  Server &Options(const std::string &pattern, Handler handler) { return add("OPTIONS", pattern, std::move(handler)); }
  Server &set_error_handler(Handler handler) {
    error_ = std::move(handler);
    return *this;
  }
  bool set_mount_point(const std::string &mount, const std::string &dir) {
    mounts_.emplace_back(mount, dir);
    return true;
  }
  bool listen(const std::string &host, int port) { return !host.empty() && port > 0; }

  // One request through the routes, the way the server would answer it (no sockets).
  Response handle(const std::string &method, const std::string &path, const std::string &body = "") const {
    Request req{method, path, body, {}, {}};
    Response res;
    for (const auto &r : routes_) {
      std::smatch m;
      if (r.method != method || !std::regex_match(path, m, r.re)) continue;
      for (std::size_t i = 1; i < m.size(); i++) {
        req.matches.push_back(m[i].str());
        if (i - 1 < r.names.size()) req.path_params[r.names[i - 1]] = m[i].str();
      }
      r.handler(req, res);
      return res;
    }
    res.status = 404;
    if (error_) error_(req, res);
    return res;
  }

 private:
  struct Route {
    std::string method;
    std::regex re;
    std::vector<std::string> names;
    Handler handler;
  };
  Server &add(const char *method, const std::string &pattern, Handler handler) {
    // "/a/:id" path parameters become groups; other patterns are regular expressions
    std::string re;
    std::vector<std::string> names;
    for (std::size_t i = 0; i < pattern.size(); i++) {
      if (pattern[i] == ':' && i > 0 && pattern[i - 1] == '/') {
        std::size_t j = pattern.find('/', i);
        if (j == std::string::npos) j = pattern.size();
        names.push_back(pattern.substr(i + 1, j - i - 1));
        re += "([^/]+)";
        i = j - 1;
      } else {
        re += pattern[i];
      }
    }
    routes_.push_back(Route{method, std::regex(re), names, std::move(handler)});
    return *this;
  }
  std::vector<Route> routes_;
  std::vector<std::pair<std::string, std::string>> mounts_;
  Handler error_;
};

class Client {
 public:
  explicit Client(const std::string &host) : host_(host) {}
  Response Get(const std::string &path) {
    Response res;
    res.body = host_ + path;
    return res;
  }
  Response Post(const std::string &path, const std::string &body, const char *content_type) {
    Response res;
    res.set_content(host_ + path + " " + body, content_type);
    return res;
  }

 private:
  std::string host_;
};

}  // namespace httplib
