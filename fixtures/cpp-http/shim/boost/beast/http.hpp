// Stand-in for Boost.Beast's HTTP messages written for the repo-atlas fixture (not the library's
// code). Beast has no router: the program reads req.method() and req.target() itself. Only those
// names are kept: boost::beast::http::request<Body>, response<Body>, verb, status, string_body.
#pragma once

#include <string>
#include <string_view>
#include <utility>

namespace boost {
namespace beast {

using string_view = std::string_view;

namespace http {

enum class verb { unknown, delete_, get, head, post, put, patch, options };

enum class status { ok = 200, bad_request = 400, not_found = 404, method_not_allowed = 405 };

struct string_body {
  using value_type = std::string;
};

template <class Body>
class request {
 public:
  request(verb m, std::string target, unsigned version) : method_(m), target_(std::move(target)), version_(version) {}
  verb method() const { return method_; }
  string_view target() const { return target_; }
  unsigned version() const { return version_; }
  typename Body::value_type &body() { return body_; }
  const typename Body::value_type &body() const { return body_; }

 private:
  verb method_;
  std::string target_;
  unsigned version_;
  typename Body::value_type body_;
};

template <class Body>
class response {
 public:
  response(status s, unsigned version) : status_(s), version_(version) {}
  status result() const { return status_; }
  unsigned version() const { return version_; }
  typename Body::value_type &body() { return body_; }
  const typename Body::value_type &body() const { return body_; }

 private:
  status status_;
  unsigned version_;
  typename Body::value_type body_;
};

}  // namespace http
}  // namespace beast
}  // namespace boost
