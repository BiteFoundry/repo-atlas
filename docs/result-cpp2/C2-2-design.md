# C2-2 설계: 시험과 공개 API

계획: `docs/PLAN-cpp.md`의 C2-2(gtest, Catch2, doctest 시험, `extern "C"`와 공개 헤더의 API, 신호 처리기). 이 문서는 단계 A의 결과다. 단계 A는 고정 사례, 손으로 쓴 정답, 설계까지이고 추출기 코드는 없다. 측정은 2026-11-26, 이 저장소의 개발 VM에서 함. 작업 폴더는 `sC2-2` 가지(시작 커밋 `d694123`).

## 1. 만든 것

| 파일 | 내용 |
|---|---|
| `fixtures/cpp-tests/` | 합성 CMake 사례. 표준 라이브러리와 이 저장소에서 새로 쓴 시험 틀 흉내(`shim/`)만 씀. 라이브러리 셋(정적 `tkcore`, 공유 `tkapi`, C 정적 `tkc`), 프로그램 `tkcli`, C 시험 프로그램 `tk_selfcheck`, 시험 실행 파일 셋(`tests_gtest`, `tests_catch`, `tests_doctest`), `add_test` 7개 |
| `fixtures/cpp-tests/expected.json` | 손으로 쓴 정답(`complete: true`). C1의 함수 38개와 call 엣지 34개, C1 커맨드 1개, C2의 SIGNAL 커맨드 3개, 시험 18개, 시험 전용 코드 28개, FFI API 10개, 음성 사례 |
| `watch/cpp/leveldb.json` | 시험을 켠 빌드(`buildTests`), gtest 시험 218개와 ctest 1개, 표본 시험 5개와 `c_test`의 entry, C API 68개 |
| `watch/cpp/lz4.json` | 공개 라이브러리 API 100개, SIGBUS 처리기 1개 |
| `watch/cpp/ninja.json` | 신호 처리기 2개 |
| `watch/cpp/tools/c22scan/` | 정답을 만들고 다시 확인할 때 쓴 libclang 스캐너(Rust, workspace에 들지 않음). 추출기가 아님 |
| `scripts/cpp-compare.mjs` | `compareTestsApi()` 하나와 부르는 줄 하나. 시험, FFI API, 신호 처리기를 대조 |

공개 저장소 파일은 기존 내용을 바꾸지 않고 덧붙이기만 했다. 바꾼 줄은 `outOfScope`의 4줄(C2-2 몫이라고 적은 줄과 leveldb C API 개수)이다.

## 2. Rust에서 같은 것

| Rust | C/C++에서 |
|---|---|
| `#[test]` 함수(`Role::Test`). 그래프 함수가 아님 | gtest의 `TestBody`, Catch2와 doctest의 시험 함수. 그래프 함수가 아님 |
| `cfg(test)`와 `tests/`의 도우미(`Role::TestOnly`). 그래프 함수가 아니고 entry를 찾을 때 거쳐 감 | 시험 타깃에만 컴파일되는 함수. 고정 장치의 생성자, 소멸자, `SetUp`, `TearDown` |
| `tests[]`: `{name, crate, kind: "단위"/"통합", entry}` | `{name, crate: 타깃, kind: "gtest"/"Catch2"/"doctest"/"ctest", entry}` |
| `#[no_mangle]`, `#[wasm_bindgen]`의 FFI 커맨드(`verb` `C`/`WASM`) | 공개 헤더의 C 연결 함수와 visibility로 내보내는 함수(`verb` `C`/`C++`) |
| TIMER(그룹 "내부 트리거", id `TIMER <fnid>`, label `이름 (주기)`) | SIGNAL(그룹 "내부 트리거", id `SIGNAL <fnid>`, label `이름 (SIGINT, SIGTERM)`) |
| bin 커맨드(그룹 "실행 파일") | C1의 `main`마다 실행 파일 커맨드. 시험 타깃의 `main`은 C2에서 커맨드가 아님 |

## 3. 시험

### 3.1 찾는 법

매크로 이름만 믿지 않는다. 매크로가 펼쳐진 모양(libclang 커서)과, 그 자리에 쓰인 매크로 이름(`MacroExpansion`)을 함께 본다. cpp-mini의 `MINI_TEST`나 `tools/selfcheck.c`의 `TEST_CASE`처럼 이름만 같고 등록 모양이 없는 것은 시험이 아니다.

| 틀 | 매크로 | 펼쳐진 모양 | 시험 이름 |
|---|---|---|---|
| gtest | `TEST`, `TEST_F` | `testing::Test`(TEST_F는 고정 장치 클래스를 거쳐)를 이은 클래스의 `TestBody` 정의, 그 클래스의 static 멤버 `test_info_`를 `MakeAndRegisterTestInfo("묶음", "이름", ...)`로 초기화 | `묶음.이름` |
| gtest | `TEST_P` + `INSTANTIATE_TEST_SUITE_P` | `TEST_P`: 클래스의 `AddToRegistry` 본문이 `AddTestPattern("묶음", "이름", ...)`을 부름. `INSTANTIATE`: 이름공간 범위 변수의 초기화식이 `AddTestSuiteInstantiation("접두어", ...)`를 부름. 묶음은 그 메서드가 속한 클래스 템플릿의 인자(googletest는 같은 식에서 `GetTestSuitePatternHolder<묶음>("묶음", ...)`도 부름) | `접두어/묶음.이름/*`. INSTANTIATE마다 하나 |
| gtest | `TYPED_TEST` | 클래스 템플릿의 `TestBody`, 이름공간 범위 변수가 `TypeParameterizedTest<...>::Register("", ..., "묶음", "이름", ...)`로 초기화 | `묶음/*.이름` |
| gtest | `TYPED_TEST_P` + `REGISTER_` + `INSTANTIATE_TYPED_TEST_SUITE_P` | `TYPED_TEST_P`: `AddTestName(..., "묶음", "이름")`으로 초기화하는 변수. `INSTANTIATE`: `TypeParameterizedTestSuite<...>::Register("접두어", ..., "묶음", ...)` | `접두어/묶음/*.이름`. INSTANTIATE마다 하나 |
| Catch2 | `TEST_CASE` | static 함수 정의, 그 앞의 이름공간 범위 `const Catch::AutoReg` 변수. 초기화식에 `makeTestInvoker(&함수)`와 `NameAndTags{"이름", "태그"}` | 첫 문자열 |
| Catch2 | `TEST_CASE_METHOD` | 고정 장치 클래스를 이은 구조체의 `test()` 메서드, `makeTestInvoker(&구조체::test)` | 같음 |
| doctest | `TEST_CASE` | static 함수, 이름공간 범위 `static const int` 변수가 `doctest::detail::regTest(TestCase(&함수, ...) * "이름")`로 초기화 | 문자열 |
| ctest | `add_test` | `ctest --show-only=json-v1`의 `tests[]`(이름, `command`, `backtrace`로 CMakeLists.txt의 줄) | `add_test`의 NAME |

흉내 헤더는 googletest, Catch2, doctest의 매크로 이름과 등록 함수 이름을 따르지만 인자 목록은 줄였다. 실제 googletest로는 leveldb에서 `MakeAndRegisterTestInfo` 변수 217개와 `AddTestSuiteInstantiation` 변수 1개를 확인했다. 커서로는 이렇게 읽는다. 이름공간 범위 `VarDecl`의 초기화식 아래 `CallExpr`의 대상 이름(`MakeAndRegisterTestInfo`, `regTest` 등), `DeclRefExpr`가 가리키는 함수(시험 본문), `StringLiteral`(시험 이름). 클래스는 `BaseSpecifier`로 `testing::Test`까지 따라간다. 시험 본문의 위치는 그 함수의 정의 위치이고, 매크로 안이므로 펼친 위치(`get_expansion_location`)를 쓴다. `c22scan`이 이 모양을 모두 뽑아 정답과 견줬다(7절).

SECTION과 SUBCASE는 시험이 아니다. 시험 함수 안의 `if` 조건 선언이고, 시험 단위는 그것을 품은 TEST_CASE다. `DISABLED_` 시험은 Rust의 `#[ignore]`처럼 남긴다(이름에 `DISABLED_`가 그대로 있음).

### 3.2 데이터

- `tests[]` 한 줄: `name`(위 표의 이름), `crate`(시험 본문이 있는 파일을 컴파일하는 타깃), `kind`(틀 이름), `entry`(그래프 함수 id)
- `entry`: 시험 본문에서 시작해, 시험 전용 코드를 거쳐 처음 닿는 그래프 함수. Rust와 같다. TEST_F와 TEST_CASE_METHOD는 고정 장치의 생성자, 소멸자, `SetUp`, `TearDown`에서도 시작한다. 가상 호출은 C1의 `dyn`처럼 정의가 있는 override 모두. 엔진은 지금처럼 entry에서 닿는 것으로 시험을 고른다
- 시험 전용 코드: 이 함수가 보이는 번역 단위가 모두 시험 타깃의 것. 그래프 함수가 아니다(`testCode`). leveldb에서는 `*_test.cc`, `util/testutil.cc`, `util/testutil.h`가 여기에 든다
- 시험 타깃: 실행 파일이면서 (가) 위 등록 모양이 있거나 (나) `add_test`가 돌리고 설치하지 않는 것. 라이브러리는 시험 타깃이 아니다. 라이브러리 소스 안의 doctest `TEST_CASE`(`src/core/ring.cpp:28`)는 crate가 그 라이브러리인 시험이고, 그 라이브러리의 다른 함수는 그래프에 남는다
- 시험 타깃의 `main`(틀이 주는 것이든 `tk_selfcheck`처럼 직접 쓴 것이든)은 시험 전용 코드다. C1에서는 `main`마다 실행 파일 커맨드였으나 C2에서는 시험 타깃이면 커맨드가 아니다
- ctest:
  - 설치하는 프로그램을 돌리는 `add_test`는 시험 하나. entry는 그 프로그램의 `main`(`cli_sum`, `cli_empty`)
  - 시험 전용 타깃을 돌리고 그 안에 틀의 사례가 없으면 시험 하나. entry는 그 `main`에서 닿는 그래프 함수(`selfcheck`, leveldb의 `c_test`)
  - 틀의 사례가 있는 타깃을 돌리는 `add_test`는 따로 만들지 않는다. 시험은 그 안의 사례들이다(`gtest_all`, leveldb의 `leveldb_tests`)
  - COMMAND가 저장소 타깃이 아니면 만들지 않는다(`cmake -E echo`)
  - 꺼진 option 안의 `add_test`는 ctest 목록에 없으므로 없다

### 3.3 음성 사례(고정 사례 `notTests` 15개)

INSTANTIATE가 없는 TEST_P(`GTEST_ALLOW_UNINSTANTIATED_PARAMETERIZED_TEST`), REGISTER만 한 TYPED_TEST_P, 고정 장치 클래스 자체, 이름만 `TestBody`인 라이브러리 메서드(`src/core/stats.cpp:19`), SECTION 둘, SUBCASE 둘, 같은 이름의 직접 만든 `TEST_CASE` 매크로(`tools/selfcheck.c`) 둘, 틀 타깃을 돌리는 ctest 셋, 저장소 타깃이 아닌 ctest, 꺼진 옵션 안의 ctest.

## 4. 공개 API (FFI 그룹)

### 4.1 규칙

외부 연결을 가진 저장소 함수 정의(C 연결이면 멤버가 아닌 함수)로서 다음 중 하나:

1. 선언 하나라도 C 언어 연결(`extern "C"`의 `LinkageSpec` 안이거나 C 번역 단위)이고 공개 헤더에 있음
2. 선언 하나라도 명시적 `visibility("default")`(`VisibilityAttr`) 또는 `dllexport`(`DllExport`)가 붙음

공개 헤더는 CMake의 설치 규칙(File API `installers`의 `install(FILES)`, `install(DIRECTORY)`, `PUBLIC_HEADER`)이 설치하는 헤더다. 설치 규칙이 없는 CMake 프로젝트에서는 `include/` 아래 헤더. CMake가 아닌 저장소(lz4)는 규칙 2만 쓴다.

Rust의 `pub fn`이 FFI 커맨드가 아니듯, 설치 헤더의 C++ 함수와 클래스는 C 연결도 속성도 없으면 API가 아니다. 클래스에 붙은 visibility(`class TK_API X`)는 이번에 보지 않는다(9절).

### 4.2 데이터

| 필드 | 값 |
|---|---|
| `id` | `<verb> <label>`(Rust의 `C 이름`과 같은 꼴) |
| `group` | `"FFI"` |
| `verb` | C 연결이면 `"C"`, 아니면 `"C++"` |
| `label` | C는 링커 이름(`tk_ring_new`), C++는 이름공간을 붙인 이름(`tk::plugin_abi`) |
| `root` | 정의의 함수 id |
| `reg` | 공개 헤더의 선언 위치. 없으면 속성이 붙은 선언 위치 |

이름공간 안의 `extern "C"`는 qual이 `tk::tk_on_stop`이지만 링커 이름은 `tk_on_stop`이다. label은 링커 이름을 쓴다.

### 4.3 음성 사례(고정 사례 `notApi` 10개)

정의가 없는 선언(`tk_reserved`), 공개 헤더의 `static inline`, 변수, 함수 포인터 typedef, 설치하지 않는 `include/tk/detail.h`의 `extern "C"`, 소스 옆 내부 헤더의 `extern "C"`, `visibility("hidden")` 함수, `.cpp` 안에만 있는 `extern "C"` 정의, 헤더 선언이 없는 C 함수, 설치 헤더의 C++ 함수와 메서드.

## 5. 신호 처리기

### 5.1 찾는 법

- `signal(SIG, f)`, `std::signal(SIG, f)`: `CallExpr`의 대상이 저장소 밖(C 라이브러리)의 `signal`이고 둘째 인자가 함수를 가리키는 `DeclRefExpr`(`&f`도 같음). `bsd_signal`, `sigset`도 같은 규칙
- `sigaction(SIG, &v, ...)`: 같은 함수 안에서 그 호출보다 앞선 마지막 `v.sa_handler = f` 또는 `v.sa_sigaction = f`의 f. glibc는 이 필드를 매크로(`__sigaction_handler.sa_handler`)로 쓰지만 `MemberRefExpr`의 이름은 그대로 `sa_handler`다
- 신호 이름은 첫 인자의 토큰. 매크로 안에서는 인자 토큰이 비므로 호출 전체의 토큰에서 읽는다

### 5.2 데이터

`{id: "SIGNAL <fnid>", group: "내부 트리거", verb: "SIGNAL", label: "처리기 (SIG1, SIG2)", root: 처리기, reg: 첫 등록 위치}`. 처리기 하나에 커맨드 하나이고 신호는 label에 모은다. TIMER처럼 저장소 코드가 부르지 않고 바깥(커널)이 부르는 시작점이라 "내부 트리거"에 둔다.

등록하는 함수에서 처리기로 가는 call 엣지는 만들지 않는다(고정 사례 `notEdges` 4개). 부르는 것이 아니라 주소를 넘기는 것이다. 간접 엣지를 둘지는 C2-1의 콜백 규칙과 함께 정한다(9절).

### 5.3 음성 사례(고정 사례 `notSignals` 4개, lz4 2개, ninja 2개)

`SIG_IGN`/`SIG_DFL`, `sigaction(SIG, nullptr, &old)`(읽기만 함), 받아 둔 처리기 되돌리기(lz4 `lz4io.c:1529`, ninja 소멸자), 대입만 하고 `sigaction`에 넘기지 않은 변수, 이름이 `signal`인 저장소 함수(`tk::events::signal`).

## 6. 정답 형식에 더한 필드

모두 선택 필드다. 데이터 형식(`repo-atlas/1`)은 바꾸지 않는다.

| 필드 | 내용 |
|---|---|
| `tests` | `{name, target, kind, entry, at, inst?}`. `at`은 시험 본문 위치, `inst`는 INSTANTIATE 위치 |
| `testCode` | `{key, file, line, role: "test"/"helper", target}`. 그래프에 남으면 안 되는 시험 전용 코드 |
| `api` | `{key, verb, label, reg, why}` |
| `commands`(SIGNAL) | `{group, verb, path, root, reg, signals, field}` |
| `notTests`, `notApi`, `notSignals` | `name`이나 `contains`, `key`, `at`, `why` |
| `targets` | 고정 사례의 타깃과 `test`, `installed`, `excluded` |
| `build.exclude` | `["shim/"]`. 추출에서 뺄 경로 |
| `buildTests`, `testSample`, `apiFound` | 공개 저장소에서 어떻게 찾았는지 |

`cpp-compare.mjs`의 `compareTestsApi()`는 시험을 이름과 타깃으로 맞추고 kind와 entry 집합을 견준다. `complete`이면 정답에 없는 시험도 센다. `--stage`에 C2가 들면 `testCode`가 데이터 함수로 남았는지 본다. FFI는 verb, label, reg를, SIGNAL은 그룹, label의 신호, reg를 견준다. 틀린 것은 모두 `missing`에 이유 머리말("없음:", "다름:", "있으면 안 됨:", "그래프에 남음:")과 함께 들어가 종료 코드 규칙은 그대로다.

## 7. 확인한 것

### 7.1 고정 사례

- gcc 13과 clang 18에서 `cmake -G Ninja` configure와 빌드가 종료 코드 0, `-Wall -Wextra` 경고 0
- 실행: `tests_gtest` 13개 통과와 비활성 1개(실패 0), `tests_catch` 2/2, `tests_doctest` 3/3, `tk_selfcheck` 실패 0, `tkcli`가 합을 찍음. 두 빌드 모두 ctest 7/7 통과
- `--gtest_list_tests`, `--list-tests`, `--list-test-cases`의 이름이 정답의 시험 이름과 같음
- C1의 함수와 엣지: cxxscan으로 `shim/` 밖 정의 73개 중 시험 전용 28개와 `= default` 8개를 빼고, cxxscan이 USR로 합친 `main` 하나를 더해 38개. call 엣지 34개가 cxxscan의 호출과 같음

### 7.2 공개 저장소

| 저장소 | 답 | 확인 |
|---|---|---|
| leveldb(`bb74ef7`) | 시험 219개(gtest 218, ctest 1), C API 68개, 함수 131개 덧붙임 | 시험을 켠 빌드(googletest submodule `a35bc76`, 2026-03-05)의 `--gtest_list_tests`가 212 + 7 = 219개. 매크로 정적 스캔(TEST/TEST_F 217 + TEST_P 1)과 같음. C API는 `c.h`의 `LEVELDB_EXPORT` 선언 줄 68개와 같고 정의가 모두 `db/c.cc`. 표본 시험 5개(seed 20261111)의 entry는 본문과 도우미를 손으로 읽어 확인. `c_test`의 entry 68개는 `c_test.c`의 `leveldb_` 이름 grep과 같음 |
| lz4(`4e51256`) | API 100개, SIGBUS 처리기 1개, 함수 86개 덧붙임 | visibility 속성이 붙은 함수 100개가 `nm -D --defined-only lib/liblz4.so.1.11.1`의 T 심볼 100개와 같음. 외부 연결 함수 147 = 100 + 속성 없는 47 |
| ninja(`1a8fee2`) | 처리기 2개(`SetInterruptedFlag`: SIGHUP, SIGINT, SIGTERM, `SigChldHandler`: SIGCHLD) | `subprocess-posix.cc`의 `sigaction` 호출 9곳을 손으로 읽음 |

C1-2의 `outOfScope`는 leveldb C API를 77개로 적었으나 68개다. `db/c.cc`의 나머지는 C API 구조체(`leveldb_comparator_t` 등)의 메서드와 static 도우미다.

### 7.3 시간과 부하

| 일 | 걸린 시간 | 부하 평균(1분) |
|---|---|---|
| leveldb 시험 빌드(configure와 ninja) | 37.5초 | 5.81에서 8.14 |
| c22scan leveldb(시험 빌드, 71개 항목) | 4분 33초 | 처음 8.32 |
| c22scan lz4 | 5.4초 | |
| c22scan ninja | 1분 18초 | 끝 1.94 |

다른 C2 작업자 셋이 같은 VM에서 빌드하던 때라 부하가 높다. 속도 기준은 이번 단계에 없다.

### 7.4 대조 스크립트

- 정답에서 만든 바른 데이터: 고정 사례 `--stage all`이 모두 찾음(함수 38, 엣지 34, 커맨드 4, 시험 18, FFI 10, 신호 3), 종료 코드 0. leveldb는 시험 219/219, FFI 68/68. lz4는 FFI 100/100, 신호 1/1
- 틀린 데이터 12가지를 넣어 모두 종료 코드 1과 맞는 이유를 확인: entry 하나 빠짐, kind 다름, 타깃 다름, SUBCASE를 시험으로, 틀 타깃 ctest를 시험으로, 시험 본문이 그래프에 남음, FFI verb 다름, FFI reg가 정의 위치, 설치하지 않는 헤더를 FFI로, 넘기지 않은 처리기를 SIGNAL로, label에서 신호 하나 빠짐, SIGNAL 하나 빠짐
- C1만 한 데이터(cxxscan으로 만듦): `--stage all`에서 시험이 맞지 않고 FFI 10개 없음, 시험 전용 코드 22곳이 "그래프에 남음"
- cpp-mini를 C1-2의 대용 데이터로 돌리면 `--stage C1` 출력이 바꾸기 전 스크립트와 글자 하나까지 같음. `--stage all`은 표의 두 줄 이름과 목록 제목만 바뀌고 종료 코드는 같음

이 검사에서 leveldb `notTests`의 `contains: "EnvTest."`가 `MemEnvTest.*` 7개까지 막는 것을 찾아, `util/env_test.cc`의 시험 7개를 이름으로 적었다.

## 8. C1-1에 바라는 것

1. USR로, 또 (파일, 줄)로 함수 id를 찾는 표. 시험 본문과 처리기는 매크로 안에서 정의되므로 펼친 위치로도 찾을 수 있어야 함
2. 함수마다 호출 자리를 도는 것. call과 `dyn` 대상을 함께 주고, 시험 전용 함수를 거쳐 갈 수 있게 그래프에 넣기 전의 함수까지 포함
3. 파일과 번역 단위가 어느 타깃의 것인지(File API `codemodel`), 타깃의 종류와 설치 여부(`installers`), 설치되는 헤더 목록
4. 함수를 그래프에서 빼는 표시(Rust의 Role). C2-2가 시험과 시험 전용 코드에 붙이고, id 만들기와 엣지 만들기가 그것을 건너뜀
5. `[cpp]`의 제외 경로(`shim/`, `third_party/`)
6. `ctest --show-only=json-v1`을 한 번 돌려 주는 것(configure를 C1-1이 하므로)
7. `main` USR 겹침: 여러 실행 파일의 `main`이 모두 `c:@F@main`이라 USR로 합치면 하나가 사라짐. 고정 사례에서도 `tkcli`, `tk_selfcheck`, 시험 셋의 `main`이 겹침. 내부 연결이 아닌데 타깃마다 따로인 함수는 타깃을 USR에 붙여야 함
8. C++ 번역 단위는 `(void)`를 `()`로 보임. 몸체가 있는 순수 가상 함수(`DB::Put`)는 정의로 셈. cxxscan의 `calleeDef`는 번역 단위를 넘으면 비므로 USR로 이어야 함

## 9. 정하지 못한 것

1. cpp-mini의 `MINI_TEST` 시험 3개: 직접 만든 매크로라 위 규칙으로는 시험이 아님. 정답에서 빼거나 `atlas.toml`에 `test_macros`를 둘지. 그 등록 표에서 나오는 간접 엣지도 같이 정해야 함
2. 처리기를 등록하는 함수에서 처리기로 가는 간접 엣지를 C2-1의 콜백 규칙이 만들지. 지금 정답은 call 엣지만 금지하고 간접 엣지는 정하지 않음
3. 클래스에 붙은 visibility(`class LEVELDB_EXPORT DB`). 공유 빌드에서는 멤버 모두를 내보냄. 지금은 보지 않음
4. `tests[]`에 위치 필드(`at`)를 데이터에 둘지. 정답에만 있고 대조는 보지 않음
5. SECTION과 SUBCASE를 따로 시험으로 둘지. 지금은 두지 않음
6. `DISABLED_` 시험을 남김(Rust `#[ignore]`처럼). 화면에서 표시를 달리할지
7. 틀 타깃을 돌리는 ctest를 시험으로 두지 않음. 어떤 ctest가 어떤 사례를 돌리는지 보여 줄지
8. `kind`에 틀 이름을 넣음. 웹과 터미널이 Rust의 "단위"/"통합" 두 값만 다루는지 C1-3이 확인해야 함
9. `watch/cpp/*.json`과 `watch/cpp/README.md`: C2 작업자 넷이 같은 파일에 덧붙이므로 합칠 때 충돌이 날 수 있음. README의 형식 표(`tests`, `api`의 필드)는 이 문서의 6절에 맞춰 합친 뒤 고치는 것이 좋음

## 10. 못 한 것

- ninja의 시험(gtest를 따로 받아야 함)은 하지 않음
- `gtest_discover_tests`, doctest `TEST_SUITE`, Catch2 `TEMPLATE_TEST_CASE`, Windows `__declspec(dllexport)`는 고정 사례에 없음. 스캐너는 `DllExport` 커서를 읽지만 이 VM에서 확인하지 못함
- leveldb 시험의 entry는 219개 중 표본 5개와 `c_test`만 손으로 확인함
- 타입 매개변수 시험(`TYPED_TEST`, `TYPED_TEST_P`)과 Catch2, doctest는 흉내 헤더로만 확인함. 실제 라이브러리의 펼친 모양(인자 순서와 등록 함수의 정확한 이름)은 단계 B에서 받을 수 있는 판으로 다시 봐야 함
