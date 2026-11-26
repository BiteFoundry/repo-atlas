// Self-written stand-in for the Catch2 names repo-atlas looks at (shim/README.md). Not Catch2 code:
// only the macro names and the shape they expand to imitate it (a static function or a fixture
// method, registered by a namespace-scope Catch::AutoReg). A test case runs once per top-level
// SECTION, like Catch2 does for leaf sections. `--list-tests` prints the test case names.
#ifndef SHIM_CATCH2_CATCH_TEST_MACROS_HPP
#define SHIM_CATCH2_CATCH_TEST_MACROS_HPP

#include <cstddef>
#include <cstdio>
#include <memory>
#include <string>
#include <vector>

namespace Catch {

struct SourceLineInfo {
  const char *file;
  std::size_t line;
};

struct StringRef {
  const char *text = "";
  StringRef() = default;
  StringRef(const char *t) : text(t) {}
};

struct NameAndTags {
  StringRef name;
  StringRef tags;
  NameAndTags(StringRef n = StringRef(), StringRef t = StringRef()) : name(n), tags(t) {}
};

class ITestInvoker {
 public:
  virtual ~ITestInvoker() = default;
  virtual void invoke() const = 0;
};

class TestInvokerAsFunction : public ITestInvoker {
 public:
  explicit TestInvokerAsFunction(void (*fn)()) : fn_(fn) {}
  void invoke() const override { fn_(); }

 private:
  void (*fn_)();
};

template <typename C>
class TestInvokerAsMethod : public ITestInvoker {
 public:
  explicit TestInvokerAsMethod(void (C::*method)()) : method_(method) {}
  void invoke() const override {
    C fixture;
    (fixture.*method_)();
  }

 private:
  void (C::*method_)();
};

inline ITestInvoker *makeTestInvoker(void (*fn)()) { return new TestInvokerAsFunction(fn); }
template <typename C>
ITestInvoker *makeTestInvoker(void (C::*method)()) {
  return new TestInvokerAsMethod<C>(method);
}

struct TestCaseEntry {
  std::string name;
  std::string tags;
  std::shared_ptr<ITestInvoker> invoker;
};

inline std::vector<TestCaseEntry> &registry() {
  static std::vector<TestCaseEntry> cases;
  return cases;
}

struct RunState {
  int failures = 0;
  int section_seen = 0;
  int section_target = 0;
};

inline RunState &state() {
  static RunState s;
  return s;
}

struct AutoReg {
  AutoReg(ITestInvoker *invoker, const SourceLineInfo &, StringRef, const NameAndTags &nt) noexcept {
    registry().push_back({nt.name.text, nt.tags.text, std::shared_ptr<ITestInvoker>(invoker)});
  }
};

struct SectionInfo {
  SectionInfo(const SourceLineInfo &, const char *section_name) : name(section_name) {}
  const char *name;
};

class Section {
 public:
  Section(const SectionInfo &) : index_(state().section_seen++) {}
  explicit operator bool() const { return index_ == state().section_target; }

 private:
  int index_;
};

inline void fail(const char *file, int line, const char *text) {
  std::printf("%s:%d: FAILED: %s\n", file, line, text);
  state().failures++;
}

class Session {
 public:
  int run(int argc, char **argv) {
    bool list = argc > 1 && std::string(argv[1]) == "--list-tests";
    int failed = 0;
    for (auto &tc : registry()) {
      if (list) {
        std::printf("%s\n", tc.name.c_str());
        continue;
      }
      int before = state().failures;
      int sections = 1;
      for (int target = 0; target < sections; target++) {
        state().section_seen = 0;
        state().section_target = target;
        tc.invoker->invoke();
        if (state().section_seen > sections) sections = state().section_seen;
      }
      bool ok = state().failures == before;
      failed += ok ? 0 : 1;
      std::printf("[ %s ] %s\n", ok ? "OK" : "FAILED", tc.name.c_str());
    }
    if (!list) std::printf("%zu test cases, %d failed\n", registry().size(), failed);
    return failed == 0 ? 0 : 1;
  }
};

}  // namespace Catch

#define INTERNAL_CATCH_UNIQUE_NAME_LINE2(name, line) name##line
#define INTERNAL_CATCH_UNIQUE_NAME_LINE(name, line) INTERNAL_CATCH_UNIQUE_NAME_LINE2(name, line)
#define INTERNAL_CATCH_UNIQUE_NAME(name) INTERNAL_CATCH_UNIQUE_NAME_LINE(name, __COUNTER__)
#define CATCH_INTERNAL_LINEINFO \
  ::Catch::SourceLineInfo { __FILE__, static_cast<std::size_t>(__LINE__) }

#define INTERNAL_CATCH_TESTCASE2(TestName, ...)                                                        \
  static void TestName();                                                                              \
  namespace {                                                                                          \
  const ::Catch::AutoReg INTERNAL_CATCH_UNIQUE_NAME(autoRegistrar)(                                    \
      ::Catch::makeTestInvoker(&TestName), CATCH_INTERNAL_LINEINFO, ::Catch::StringRef(),              \
      ::Catch::NameAndTags{__VA_ARGS__});                                                              \
  }                                                                                                    \
  static void TestName()
#define INTERNAL_CATCH_TESTCASE(...) \
  INTERNAL_CATCH_TESTCASE2(INTERNAL_CATCH_UNIQUE_NAME(CATCH2_INTERNAL_TEST_), __VA_ARGS__)

#define INTERNAL_CATCH_TEST_CASE_METHOD2(TestName, ClassName, ...)                                     \
  namespace {                                                                                          \
  struct TestName : ClassName {                                                                        \
    void test();                                                                                       \
  };                                                                                                   \
  const ::Catch::AutoReg INTERNAL_CATCH_UNIQUE_NAME(autoRegistrar)(                                    \
      ::Catch::makeTestInvoker(&TestName::test), CATCH_INTERNAL_LINEINFO, ::Catch::StringRef(#ClassName), \
      ::Catch::NameAndTags{__VA_ARGS__});                                                              \
  }                                                                                                    \
  void TestName::test()
#define INTERNAL_CATCH_TEST_CASE_METHOD(ClassName, ...) \
  INTERNAL_CATCH_TEST_CASE_METHOD2(INTERNAL_CATCH_UNIQUE_NAME(CATCH2_INTERNAL_TEST_), ClassName, __VA_ARGS__)

#define INTERNAL_CATCH_SECTION(...)                                                 \
  if ([[maybe_unused]] ::Catch::Section const &INTERNAL_CATCH_UNIQUE_NAME(catch_internal_Section) = \
          ::Catch::SectionInfo(CATCH_INTERNAL_LINEINFO, __VA_ARGS__))

#define TEST_CASE(...) INTERNAL_CATCH_TESTCASE(__VA_ARGS__)
#define TEST_CASE_METHOD(className, ...) INTERNAL_CATCH_TEST_CASE_METHOD(className, __VA_ARGS__)
#define SECTION(...) INTERNAL_CATCH_SECTION(__VA_ARGS__)

#define REQUIRE(...)                                       \
  do {                                                     \
    if (!(__VA_ARGS__)) {                                  \
      ::Catch::fail(__FILE__, __LINE__, #__VA_ARGS__);     \
      return;                                              \
    }                                                      \
  } while (false)
#define CHECK(...)                                                        \
  do {                                                                    \
    if (!(__VA_ARGS__)) ::Catch::fail(__FILE__, __LINE__, #__VA_ARGS__); \
  } while (false)

#endif
