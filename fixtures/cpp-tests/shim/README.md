# 시험 틀 흉내 (shim)

`fixtures/cpp-tests`가 gtest, Catch2, doctest 없이 빌드되도록 이 저장소에서 새로 쓴 헤더와 소스다. 남의 라이브러리 코드를 옮긴 것이 아니다. 매크로 이름(`TEST`, `TEST_F`, `TEST_P`, `INSTANTIATE_TEST_SUITE_P`, `TYPED_TEST`, `TYPED_TEST_P`, `TEST_CASE`, `SECTION`, `TEST_CASE_METHOD`, `SUBCASE` 등)과 그 매크로가 펼쳐지는 모양만 흉내 낸다.

| 폴더 | 흉내 내는 것 | 펼쳐지는 모양 |
|---|---|---|
| `gtest/` | googletest | `testing::Test`를 이은 클래스의 `TestBody`와 그 클래스의 static `test_info_`(`MakeAndRegisterTestInfo("묶음", "이름", ...)`). 값 매개변수 시험은 `AddTestPattern`과 `AddTestSuiteInstantiation`, 타입 매개변수 시험은 `TypeParameterizedTest<...>::Register` |
| `catch2/` | Catch2 | static 함수나 고정 장치 메서드, 그리고 그것을 등록하는 이름공간 범위의 `const Catch::AutoReg`(`makeTestInvoker(&함수)`, `NameAndTags{"이름", "태그"}`) |
| `doctest/` | doctest | static 함수와 이름공간 범위의 `static const int`(`doctest::detail::regTest(TestCase(&함수, ...) * "이름")`) |

실행하면 시험을 돌린다. `--gtest_list_tests`, `--list-tests`, `--list-test-cases`는 시험 이름을 늘어놓는다. 정답(`../expected.json`)은 이 폴더를 추출에서 빼는 경로(`build.exclude`)로 둔다.
