// Self-written stand-in for the GoogleTest names repo-atlas looks at (shim/README.md). Not
// GoogleTest code: only the macro names and the shape they expand to imitate it (a test class
// with TestBody and a static registration, parameterized and typed registries). Enough to build
// and run the fixture's tests; `--gtest_list_tests` prints the test names as gtest lays them out.
#ifndef SHIM_GTEST_GTEST_H
#define SHIM_GTEST_GTEST_H

#include <cstddef>
#include <cstdio>
#include <cstring>
#include <functional>
#include <map>
#include <memory>
#include <string>
#include <utility>
#include <vector>

namespace testing {

class Test {
 public:
  virtual ~Test() = default;
  void Run() {
    SetUp();
    TestBody();
    TearDown();
  }

 protected:
  virtual void SetUp() {}
  virtual void TearDown() {}

 private:
  virtual void TestBody() = 0;
};

template <typename T>
class WithParamInterface {
 public:
  using ParamType = T;
  static const T &GetParam() { return *CurrentParam(); }
  static const T *&CurrentParam() {
    static const T *current = nullptr;
    return current;
  }
};

template <typename T>
class TestWithParam : public Test, public WithParamInterface<T> {};

template <typename T>
struct ParamGenerator {
  std::vector<T> values;
  ParamGenerator() = default;
  explicit ParamGenerator(std::vector<T> v) : values(std::move(v)) {}
  template <typename U>
  ParamGenerator(const ParamGenerator<U> &other) : values(other.values.begin(), other.values.end()) {}
};

template <typename T, typename... Rest>
ParamGenerator<T> Values(T first, Rest... rest) {
  return ParamGenerator<T>(std::vector<T>{first, static_cast<T>(rest)...});
}

template <typename... Ts>
struct Types {};

struct TestInfo {
  std::string name;
  std::function<Test *()> make;
};

namespace internal {

inline std::vector<std::unique_ptr<TestInfo>> &Registry() {
  static std::vector<std::unique_ptr<TestInfo>> tests;
  return tests;
}

inline int &Failures() {
  static int count = 0;
  return count;
}

inline bool &ListOnly() {
  static bool list = false;
  return list;
}

inline void Fail(const char *file, int line, const char *text) {
  std::printf("%s:%d: Failure: %s\n", file, line, text);
  Failures()++;
}

template <class T>
struct TestFactoryImpl {
  static Test *Make() { return new T; }
};

inline TestInfo *MakeAndRegisterTestInfo(const char *suite, const char *name, const char * /*type_param*/,
                                         const char * /*value_param*/, const char * /*file*/, int /*line*/,
                                         Test *(*factory)()) {
  Registry().push_back(std::unique_ptr<TestInfo>(new TestInfo{std::string(suite) + "." + name, factory}));
  return Registry().back().get();
}

// TEST_P patterns and INSTANTIATE_TEST_SUITE_P instantiations, joined when the tests run
struct ParamPattern {
  std::string name;
  Test *(*make)();
};
struct ParamInstantiation {
  std::string prefix;
  std::function<std::size_t()> load;
  std::function<void(std::size_t)> select;
};
struct SuiteState {
  std::vector<ParamPattern> patterns;
  std::vector<ParamInstantiation> instantiations;
  bool typed_registered = false;
  bool typed_instantiated = false;
  bool allow_uninstantiated = false;
};

inline std::map<std::string, SuiteState> &Suites() {
  static std::map<std::string, SuiteState> suites;
  return suites;
}

template <class Suite>
struct ParamSuiteHolder {
  using T = typename Suite::ParamType;
  static int AddTestPattern(const char *suite, const char *name, Test *(*make)()) {
    Suites()[suite].patterns.push_back({name, make});
    return 0;
  }
  static int AddTestSuiteInstantiation(const char *prefix, const char *suite, ParamGenerator<T> (*gen)()) {
    auto values = std::make_shared<std::vector<T>>();
    Suites()[suite].instantiations.push_back(
        {prefix,
         [values, gen] {
           *values = gen().values;
           return values->size();
         },
         [values](std::size_t i) { WithParamInterface<T>::CurrentParam() = &(*values)[i]; }});
    return 0;
  }
};

struct MarkAsIgnored {
  explicit MarkAsIgnored(const char *suite) { Suites()[suite].allow_uninstantiated = true; }
};

// typed tests: one registered test per type in the list
template <class T>
void RegisterTyped(const std::string &prefix, const char *suite, const char *name, int index) {
  std::string full = (prefix.empty() ? "" : prefix + "/") + suite + "/" + std::to_string(index) + "." + name;
  Registry().push_back(std::unique_ptr<TestInfo>(new TestInfo{full, &TestFactoryImpl<T>::Make}));
}

template <template <typename> class Sel, typename TypeList>
struct TypeParameterizedTest;

template <template <typename> class Sel, typename... Ts>
struct TypeParameterizedTest<Sel, Types<Ts...>> {
  static bool Register(const char *prefix, const char *suite, const char *name) {
    int index = 0;
    (RegisterTyped<Sel<Ts>>(prefix, suite, name, index++), ...);
    return true;
  }
};

template <template <typename> class... Ts>
struct Templates {};

class TypedTestSuitePState {
 public:
  bool AddTestName(const char * /*file*/, int /*line*/, const char * /*suite*/, const char *name) {
    names_.push_back(name);
    return true;
  }
  const char *VerifyRegisteredTestNames(const char *suite, const char * /*file*/, int /*line*/,
                                        const char * /*registered*/) {
    Suites()[suite].typed_registered = true;
    return suite;
  }
  const std::vector<std::string> &names() const { return names_; }

 private:
  std::vector<std::string> names_;
};

template <template <typename> class Fixture, typename Tests, typename TypeList>
struct TypeParameterizedTestSuite;

template <template <typename> class Fixture, template <typename> class... Tests, typename... Ts>
struct TypeParameterizedTestSuite<Fixture, Templates<Tests...>, Types<Ts...>> {
  static bool Register(const char *prefix, const char *suite, const TypedTestSuitePState &state) {
    Suites()[suite].typed_instantiated = true;
    std::size_t k = 0;
    (TypeParameterizedTest<Tests, Types<Ts...>>::Register(prefix, suite, state.names()[k++].c_str()), ...);
    return true;
  }
};

inline void ExpandParameterized() {
  for (auto &[suite, state] : Suites()) {
    for (auto &inst : state.instantiations) {
      std::size_t n = inst.load();
      for (std::size_t i = 0; i < n; i++) {
        for (auto &p : state.patterns) {
          auto select = inst.select;
          auto make = p.make;
          Registry().push_back(std::unique_ptr<TestInfo>(new TestInfo{
              inst.prefix + "/" + suite + "." + p.name + "/" + std::to_string(i), [select, make, i] {
                select(i);
                return make();
              }}));
        }
      }
    }
  }
}

inline bool Disabled(const std::string &name) {
  return name.find(".DISABLED_") != std::string::npos || name.rfind("DISABLED_", 0) == 0;
}

inline int RunAllTests() {
  ExpandParameterized();
  if (ListOnly()) {
    // gtest's layout, which CMake's gtest_discover_tests reads: "Suite." then "  name" lines
    std::string suite;
    for (auto &t : Registry()) {
      std::size_t dot = t->name.find('.');
      std::string s = t->name.substr(0, dot + 1);
      if (s != suite) std::printf("%s\n", s.c_str());
      suite = s;
      std::printf("  %s\n", t->name.substr(dot + 1).c_str());
    }
    return 0;
  }
  int run = 0, failed = 0, disabled = 0;
  for (auto &t : Registry()) {
    if (Disabled(t->name)) {
      disabled++;
      continue;
    }
    int before = Failures();
    std::unique_ptr<Test> test(t->make());
    test->Run();
    run++;
    bool ok = Failures() == before;
    failed += ok ? 0 : 1;
    std::printf("[ %s ] %s\n", ok ? "OK" : "FAILED", t->name.c_str());
  }
  for (auto &[suite, state] : Suites()) {
    bool uninstantiated = (!state.patterns.empty() && state.instantiations.empty()) ||
                          (state.typed_registered && !state.typed_instantiated);
    if (uninstantiated && !state.allow_uninstantiated) {
      std::printf("[ FAILED ] GoogleTestVerification: %s is never instantiated\n", suite.c_str());
      failed++;
    }
  }
  std::printf("%d tests, %d failed, %d disabled\n", run, failed, disabled);
  return failed == 0 ? 0 : 1;
}

}  // namespace internal

inline void InitGoogleTest(int *argc, char **argv) {
  for (int i = 1; i < *argc; i++) {
    if (std::strcmp(argv[i], "--gtest_list_tests") == 0) internal::ListOnly() = true;
  }
}

}  // namespace testing

#define RUN_ALL_TESTS() ::testing::internal::RunAllTests()

#define GTEST_TEST_CLASS_NAME_(suite, name) suite##_##name##_Test

#define GTEST_TEST_(suite, name, parent)                                                          \
  class GTEST_TEST_CLASS_NAME_(suite, name) : public parent {                                     \
   public:                                                                                        \
    GTEST_TEST_CLASS_NAME_(suite, name)() = default;                                              \
                                                                                                  \
   private:                                                                                       \
    void TestBody() override;                                                                     \
    static ::testing::TestInfo *const test_info_;                                                 \
  };                                                                                              \
  ::testing::TestInfo *const GTEST_TEST_CLASS_NAME_(suite, name)::test_info_ =                    \
      ::testing::internal::MakeAndRegisterTestInfo(                                               \
          #suite, #name, nullptr, nullptr, __FILE__, __LINE__,                                    \
          &::testing::internal::TestFactoryImpl<GTEST_TEST_CLASS_NAME_(suite, name)>::Make);      \
  void GTEST_TEST_CLASS_NAME_(suite, name)::TestBody()

#define TEST(suite, name) GTEST_TEST_(suite, name, ::testing::Test)
#define TEST_F(fixture, name) GTEST_TEST_(fixture, name, fixture)

#define TEST_P(suite, name)                                                                       \
  class GTEST_TEST_CLASS_NAME_(suite, name) : public suite {                                      \
   public:                                                                                        \
    GTEST_TEST_CLASS_NAME_(suite, name)() = default;                                              \
    void TestBody() override;                                                                     \
                                                                                                  \
   private:                                                                                       \
    static int AddToRegistry() {                                                                  \
      return ::testing::internal::ParamSuiteHolder<suite>::AddTestPattern(                        \
          #suite, #name, &::testing::internal::TestFactoryImpl<GTEST_TEST_CLASS_NAME_(suite, name)>::Make); \
    }                                                                                             \
    static int gtest_registering_dummy_;                                                          \
  };                                                                                              \
  int GTEST_TEST_CLASS_NAME_(suite, name)::gtest_registering_dummy_ =                             \
      GTEST_TEST_CLASS_NAME_(suite, name)::AddToRegistry();                                       \
  void GTEST_TEST_CLASS_NAME_(suite, name)::TestBody()

#define INSTANTIATE_TEST_SUITE_P(prefix, suite, ...)                                              \
  static ::testing::ParamGenerator<suite::ParamType> gtest_##prefix##suite##_EvalGenerator_() {   \
    return __VA_ARGS__;                                                                           \
  }                                                                                               \
  [[maybe_unused]] static int gtest_##prefix##suite##_dummy_ =                                    \
      ::testing::internal::ParamSuiteHolder<suite>::AddTestSuiteInstantiation(                    \
          #prefix, #suite, &gtest_##prefix##suite##_EvalGenerator_)

#define GTEST_ALLOW_UNINSTANTIATED_PARAMETERIZED_TEST(suite) \
  static ::testing::internal::MarkAsIgnored gtest_allow_ignore_##suite(#suite)

#define TYPED_TEST_SUITE(suite, types, ...) typedef types gtest_type_params_##suite##_

#define TYPED_TEST(suite, name)                                                                   \
  template <typename gtest_TypeParam_>                                                            \
  class GTEST_TEST_CLASS_NAME_(suite, name) : public suite<gtest_TypeParam_> {                    \
   private:                                                                                       \
    typedef suite<gtest_TypeParam_> TestFixture;                                                  \
    typedef gtest_TypeParam_ TypeParam;                                                           \
    void TestBody() override;                                                                     \
  };                                                                                              \
  [[maybe_unused]] static bool gtest_##suite##_##name##_registered_ =                             \
      ::testing::internal::TypeParameterizedTest<GTEST_TEST_CLASS_NAME_(suite, name),             \
                                                 gtest_type_params_##suite##_>::Register("", #suite, #name); \
  template <typename gtest_TypeParam_>                                                            \
  void GTEST_TEST_CLASS_NAME_(suite, name)<gtest_TypeParam_>::TestBody()

#define GTEST_SUITE_NAMESPACE_(suite) gtest_suite_##suite##_
#define GTEST_TYPED_TEST_SUITE_P_STATE_(suite) gtest_typed_test_suite_p_state_##suite##_
#define GTEST_REGISTERED_TEST_NAMES_(suite) gtest_registered_test_names_##suite##_

#define TYPED_TEST_SUITE_P(suite) \
  static ::testing::internal::TypedTestSuitePState GTEST_TYPED_TEST_SUITE_P_STATE_(suite)

#define TYPED_TEST_P(suite, name)                                                                 \
  namespace GTEST_SUITE_NAMESPACE_(suite) {                                                       \
  template <typename gtest_TypeParam_>                                                            \
  class name : public suite<gtest_TypeParam_> {                                                   \
   private:                                                                                       \
    typedef suite<gtest_TypeParam_> TestFixture;                                                  \
    typedef gtest_TypeParam_ TypeParam;                                                           \
    void TestBody() override;                                                                     \
  };                                                                                              \
  [[maybe_unused]] static bool gtest_##name##_defined_ =                                          \
      GTEST_TYPED_TEST_SUITE_P_STATE_(suite).AddTestName(__FILE__, __LINE__, #suite, #name);      \
  }                                                                                               \
  template <typename gtest_TypeParam_>                                                            \
  void GTEST_SUITE_NAMESPACE_(suite)::name<gtest_TypeParam_>::TestBody()

#define REGISTER_TYPED_TEST_SUITE_P(suite, ...)                                                   \
  namespace GTEST_SUITE_NAMESPACE_(suite) {                                                       \
  typedef ::testing::internal::Templates<__VA_ARGS__> gtest_AllTests_;                            \
  }                                                                                               \
  [[maybe_unused]] static const char *const GTEST_REGISTERED_TEST_NAMES_(suite) =                 \
      GTEST_TYPED_TEST_SUITE_P_STATE_(suite).VerifyRegisteredTestNames(#suite, __FILE__, __LINE__, #__VA_ARGS__)

#define INSTANTIATE_TYPED_TEST_SUITE_P(prefix, suite, ...)                                        \
  [[maybe_unused]] static bool gtest_##prefix##_##suite =                                         \
      ::testing::internal::TypeParameterizedTestSuite<suite, GTEST_SUITE_NAMESPACE_(suite)::gtest_AllTests_, \
                                                      __VA_ARGS__>::Register(#prefix, #suite,     \
                                                                       GTEST_TYPED_TEST_SUITE_P_STATE_(suite))

#define GTEST_CHECK_(cond, text)                                 \
  do {                                                           \
    if (!(cond)) ::testing::internal::Fail(__FILE__, __LINE__, text); \
  } while (0)
#define GTEST_ASSERT_(cond, text)                                \
  do {                                                           \
    if (!(cond)) {                                               \
      ::testing::internal::Fail(__FILE__, __LINE__, text);       \
      return;                                                    \
    }                                                            \
  } while (0)

#define EXPECT_TRUE(cond) GTEST_CHECK_(cond, #cond)
#define EXPECT_FALSE(cond) GTEST_CHECK_(!(cond), "!(" #cond ")")
#define EXPECT_EQ(a, b) GTEST_CHECK_((a) == (b), #a " == " #b)
#define ASSERT_TRUE(cond) GTEST_ASSERT_(cond, #cond)
#define ASSERT_EQ(a, b) GTEST_ASSERT_((a) == (b), #a " == " #b)

#endif
