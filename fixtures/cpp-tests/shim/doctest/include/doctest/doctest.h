// Self-written stand-in for the doctest names repo-atlas looks at (shim/README.md). Not doctest
// code: only the macro names and the shape they expand to imitate it (a static function and a
// namespace-scope int set by doctest::detail::regTest). A test case runs once per top-level
// SUBCASE. With DOCTEST_CONFIG_IMPLEMENT_WITH_MAIN this header also defines main;
// `--list-test-cases` prints the test case names.
#ifndef SHIM_DOCTEST_DOCTEST_H
#define SHIM_DOCTEST_DOCTEST_H

#include <cstdio>
#include <cstring>
#include <vector>

namespace doctest {
namespace detail {

struct TestCase {
  void (*fn)();
  const char *file;
  unsigned line;
  const char *name = "";
  TestCase(void (*f)(), const char *file_, unsigned line_) : fn(f), file(file_), line(line_) {}
  TestCase &operator*(const char *test_name) {
    name = test_name;
    return *this;
  }
};

inline std::vector<TestCase> &registry() {
  static std::vector<TestCase> cases;
  return cases;
}

inline int regTest(const TestCase &tc) {
  registry().push_back(tc);
  return 0;
}

struct RunState {
  int failures = 0;
  int subcase_seen = 0;
  int subcase_target = 0;
};

inline RunState &state() {
  static RunState s;
  return s;
}

class Subcase {
 public:
  Subcase(const char *, const char *, int) : index_(state().subcase_seen++) {}
  explicit operator bool() const { return index_ == state().subcase_target; }

 private:
  int index_;
};

inline void fail(const char *file, int line, const char *text) {
  std::printf("%s:%d: ERROR: CHECK( %s ) is NOT correct!\n", file, line, text);
  state().failures++;
}

}  // namespace detail

class Context {
 public:
  Context(int argc, char **argv) : list_(argc > 1 && std::strcmp(argv[1], "--list-test-cases") == 0) {}
  int run() {
    int failed = 0;
    for (auto &tc : detail::registry()) {
      if (list_) {
        std::printf("%s\n", tc.name);
        continue;
      }
      int before = detail::state().failures;
      int subcases = 1;
      for (int target = 0; target < subcases; target++) {
        detail::state().subcase_seen = 0;
        detail::state().subcase_target = target;
        tc.fn();
        if (detail::state().subcase_seen > subcases) subcases = detail::state().subcase_seen;
      }
      bool ok = detail::state().failures == before;
      failed += ok ? 0 : 1;
      std::printf("[ %s ] %s\n", ok ? "OK" : "FAILED", tc.name);
    }
    if (!list_) std::printf("%zu test cases, %d failed\n", detail::registry().size(), failed);
    return failed == 0 ? 0 : 1;
  }

 private:
  bool list_;
};

}  // namespace doctest

#define DOCTEST_CAT_IMPL(a, b) a##b
#define DOCTEST_CAT(a, b) DOCTEST_CAT_IMPL(a, b)
#define DOCTEST_ANONYMOUS(x) DOCTEST_CAT(x, __COUNTER__)

#define DOCTEST_REGISTER_FUNCTION(f, decorators)                                 \
  [[maybe_unused]] static const int DOCTEST_ANONYMOUS(DOCTEST_ANON_VAR_) =        \
      ::doctest::detail::regTest(::doctest::detail::TestCase(&f, __FILE__, __LINE__) * decorators);

#define DOCTEST_CREATE_AND_REGISTER_FUNCTION(f, decorators) \
  static void f();                                          \
  DOCTEST_REGISTER_FUNCTION(f, decorators)                  \
  static void f()

#define DOCTEST_TEST_CASE(decorators) \
  DOCTEST_CREATE_AND_REGISTER_FUNCTION(DOCTEST_ANONYMOUS(DOCTEST_ANON_FUNC_), decorators)

#define DOCTEST_SUBCASE(name)                                                                \
  if ([[maybe_unused]] const ::doctest::detail::Subcase & DOCTEST_ANONYMOUS(DOCTEST_ANON_SUBCASE_) = \
          ::doctest::detail::Subcase(name, __FILE__, __LINE__))

#define DOCTEST_CHECK(...)                                                             \
  do {                                                                                 \
    if (!(__VA_ARGS__)) ::doctest::detail::fail(__FILE__, __LINE__, #__VA_ARGS__);    \
  } while (false)
#define DOCTEST_REQUIRE(...)                                       \
  do {                                                             \
    if (!(__VA_ARGS__)) {                                          \
      ::doctest::detail::fail(__FILE__, __LINE__, #__VA_ARGS__);   \
      return;                                                      \
    }                                                              \
  } while (false)

#define TEST_CASE(name) DOCTEST_TEST_CASE(name)
#define SUBCASE(name) DOCTEST_SUBCASE(name)
#define CHECK(...) DOCTEST_CHECK(__VA_ARGS__)
#define REQUIRE(...) DOCTEST_REQUIRE(__VA_ARGS__)

#ifdef DOCTEST_CONFIG_IMPLEMENT_WITH_MAIN
int main(int argc, char **argv) { return doctest::Context(argc, argv).run(); }
#endif

#endif
