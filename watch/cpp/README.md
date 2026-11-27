# C/C++ 정답 목록

C/C++ 추출기(`crates/atlas-cpp`, PLAN-cpp.md)를 맞춰 볼 정답. 합성 고정 사례 하나(`fixtures/cpp-mini`)와 공개 저장소 셋(lz4, leveldb, ninja)이다. C1-2에서 만들었다. 대조는 `scripts/cpp-compare.mjs`가 한다.

| 파일 | 내용 |
|---|---|
| `fixtures/cpp-mini/` | 합성 C++/C CMake 사례(표준 라이브러리만)와 손으로 쓴 정답 `expected.json` |
| `fixtures/cpp-cli/` | C2-3 CLI 고정 사례(getopt, argv 비교 사슬, 이름 표, CLI11과 cxxopts 흉내)와 정답(7장) |
| `fixtures/cpp-indirect/` | C2-1 간접 엣지의 합성 사례와 정답(6장) |
| `fixtures/cpp-precise/` | C3-2 정확도의 합성 사례와 정답(끝 장) |
| `watch/cpp/lz4.json`, `leveldb.json`, `ninja.json` | 공개 저장소의 고정 커밋, 빌드와 컴파일 명령 만드는 법, 진입점 정답, 호출 표본 30곳 |
| `fixtures/cpp-http/`, `watch/cpp/file-server.json` | C2-4 HTTP와 gRPC: 합성 사례(shim으로 흉내 낸 cpp-httplib, Crow, Drogon, Boost.Beast, gRPC)와 공개 저장소 file-server의 라우트 정답. 규칙은 `docs/result-cpp2/C2-4-design.md` |
| `watch/cpp/cxxopts.json`, `crow_example1.json`, `grpc-cpp-async.json` | C3-5 공개 저장소 정답: cxxopts의 Catch2 시험, crow_example1의 Crow 라우트와 블루프린트, grpc-cpp-async의 gRPC 비동기 서버. 고른 이유와 수치는 `docs/result-cpp3/C3-5.md` |
| `watch/cpp/tools/cxxscan/` | 표본을 뽑을 때 쓴 libclang 스캐너(Rust, 이 저장소 workspace에 들지 않음). 추출기가 아님 |
| `watch/cpp/tools/sample.mjs` | 스캐너 출력에서 씨앗 난수로 표본을 뽑고, 정답 파일의 표본과 같은지 봄 |
| `scripts/cpp-compare.mjs` | 정답과 repo-atlas 데이터 대조 |

남의 저장소 코드는 커밋하지 않는다. 정답 파일에는 함수 이름과 위치만 있다.

## 1. 정답 형식 (`repo-atlas-cpp-expected/1`)

추출기의 함수 id 형식과 상관없이 쓰려고, 함수를 key와 정의 위치로 적는다. 대조 스크립트는 데이터 함수의 `file`과 `line`으로 key를 찾으므로 id가 어떻게 생겼든 맞출 수 있다.

| 필드 | 내용 |
|---|---|
| `schema` | `"repo-atlas-cpp-expected/1"` |
| `target`, `url`, `branch`, `commit`, `commitDate`, `license`, `pinned` | 대상과 고정 커밋(공개 저장소만) |
| `build` | 받기, configure, 빌드 명령, 컴파일 명령 파일의 위치, 항목 수, 파일 수, 나온 파일, 걸린 초 |
| `complete` | `true`면 함수와 엣지가 전부라서 정답에 없는 것을 "더 찾음"으로 셈(고정 사례). `false`면 표본(공개 저장소) |
| `functions` | `{key, file, line, start?, target?, header?, lang?, internal?, macro?, stage?, note?}` |
| `edges` | `{from, to, kind, at, stage, site?, isite?, macro?, via?, conf?, note?}`. `from`, `to`는 key |
| `commands` | C1은 `{path, root, target, stage}`(main마다 하나), C2는 `{group, verb, path, root, reg, desc?, stage, note}`. 핸들러 함수가 없으면 `root` 대신 `inline`(보고서 `inlineHandlers`의 줄) |
| `tests`, `testCode` | 시험(`{name, target, framework, entry?, at, stage, note?}`, `entry`는 key 목록)과 시험 전용 코드(`{key, file, line, role, target, stage, note}`). 시험 본문과 시험만 닿는 코드는 Rust의 `Role::Test`, `Role::TestOnly`처럼 어느 단계에서도 그래프에 넣지 않음. 대조는 `testCode`의 key를 `functions`, `edges`, `commands`에서 기대하지 않고, 데이터에 있으면 "있으면 안 됨"으로 셈 |
| `api`, `apiFound`, `notApi` | 공개 API(`{key, verb, label, reg, stage, header?, decl?, macro?, rule?}`, `verb`는 `C`나 `C++`), 찾은 방법, API가 아닌 것과 이유. 모두 C2 |
| `notTests`, `notSignals`, `testSample`, `buildTests` | 시험이나 신호 처리기가 아닌 것과 이유, 시험 entry 표본, 시험까지 빌드하는 명령 |
| `notFunctions`, `notEdges` | 고정 사례에서 함수나 엣지가 되면 안 되는 것과 이유 |
| `notCommands` | 커맨드가 되면 안 되는 것(`{path?, root?, at, why, stage}`). 루트 key나 경로가 같은 데이터 커맨드가 있으면 안 됨(C2-3, C2-4가 같이 씀) |
| `routesComplete` | C2-4: `true`면 HTTP와 gRPC 라우트가 전부라서 정답에 없는 라우트를 실패로 셈. 라우트 커맨드는 `{group: "HTTP API" 또는 "gRPC", verb, path, root, reg}`이고 `scripts/cpp-compare.mjs`의 `compareRoutes`가 동사, 경로, 루트, 등록 줄을 봄. net 엣지는 `via`와 `conf: "inferred"`를 Rust 데이터와 같이 적음 |
| `commandCollisions` | C3-5: 보고서 `adapters.commandCollisions`와 같아야 할 줄 목록(`id 등록1 등록2 …`). 있을 때만 `compareCollisions`가 봄 |
| `outOfScope` | 진입점이지만 이 목록에서 세지 않는 것과 이유 |
| `indirect` | C2-1의 간접 호출 곳 목록(6장) |
| `sample` | 표본의 씨앗, 모집단, 뽑는 법, 읽은 방법 |

- `key`: 한정 이름과 매개변수 타입. `mini::geo::scale(double, double)`, 상수 메서드는 뒤에 ` const`, 템플릿은 `mini::Stack<T>::push(const T &)`. 내부 연결(`static`, 이름 없는 namespace) 함수는 뒤에 ` @파일`. key는 사람이 읽는 이름이고 데이터의 id와 같을 필요가 없음
- `line`: 정의의 이름이 있는 줄(libclang 커서 위치의 줄). `start`가 있으면 선언이 그 줄에서 시작함(`template <typename T>` 다음 줄에 이름이 있는 함수 등). 대조는 `start`부터 `line`까지의 줄을 모두 받음. 클래스 안에 선언하고 밖에 정의한 메서드는 밖의 정의 줄
- `target`: CMake 타깃 이름(데이터의 crate 이름과 견줌). `header: true`인 헤더 정의 함수(inline, 템플릿)는 여러 타깃에서 보이므로 견주지 않음
- `kind`: `call`(직접 호출, C2에서는 저장소 밖 함수에 넘긴 함수도), `dyn`(가상 함수 호출은 저장소 안의 정의마다 하나, C2에서는 함수 포인터와 표와 콜백 호출), `spawn`(스레드 시작), `chan`(큐와 조건 변수)
- `stage`: `C1`은 C1 추출기가 맞출 것(함수, 직접 호출, 가상 호출, main). `C2`는 간접 엣지, 시험, CLI, `extern "C"` API. `C3`은 매크로 본문 안의 호출(PLAN-cpp C3의 "매크로로 부르는 호출"). 매크로 인자로 쓴 호출은 소스에 쓰인 호출이라 C1
- `site`: 공개 저장소의 호출 표본 번호. 가상 함수 호출 한 곳은 대상마다 엣지 하나라서 같은 번호의 엣지가 여럿
- `isite`: C2-1 간접 호출 곳의 번호(`indirect.sites`의 `id`). 한 곳의 대상마다 엣지 하나
- `via`, `conf`: 데이터 엣지에 있어야 할 값. `via`는 `dyn`이면 `kOps 표`, `EventBus::listeners_ 콜백`, `g_logger 함수 포인터`처럼, `chan`이면 `Job 채널 ⇢`. `conf`는 `"inferred"`만 씀(없으면 확실한 엣지). 규칙은 `docs/result-cpp2/C2-1-design.md` 3.7

## 2. 대조

```
node scripts/cpp-compare.mjs fixtures/cpp-mini/expected.json <atlas-data.json>
node scripts/cpp-compare.mjs watch/cpp/ninja.json <atlas-data.json> --stage all
node scripts/cpp-compare.mjs <정답> <데이터> --report <보고서> --json <결과.json> --quiet
```

- 데이터의 `base` 스냅샷만 봄. 데이터 함수마다 `file`(앞의 `./`와 그 위 폴더는 무시하고 끝이 같으면 같은 파일)과 `line`이 같은 정답 함수의 key를 붙임. 한 줄에 정답 함수가 둘 이상이면 이름의 마지막 조각으로 고름
- 함수: 찾음, 놓침, 두 번(같은 key에 데이터 함수가 여럿), 타깃 다름. `complete`이면 더 찾음과 있으면 안 됨(`notFunctions`의 줄)
- 엣지: (from, to) 쌍이 데이터에 있고 종류가 같으면 찾음. 쌍은 있는데 종류가 다르면 "종류 다름", 쌍이 없으면 놓침. 종류별로도 셈. 표본은 곳 단위로 다 찾음, 일부만, 없음을 셈. `complete`이면 더 찾음과 있으면 안 됨(`notEdges`)
- 커맨드: 정답의 `root` key를 루트로 하는 데이터 커맨드가 있으면 찾음. `inline` 항목은 `--report`의 `adapters.inlineHandlers`에서 찾음. 정답의 어느 루트에도 맞지 않는 데이터 커맨드는 "정답에 없는 커맨드". CLI 커맨드(`group`이 있는 항목)는 루트가 맞은 데이터 커맨드 중 `label`이 `path`와 같은 것이 있어야 하고, `group`, `verb`, `reg`(파일 끝이 같으면 같음), `desc`(정답에 있을 때)도 같아야 함. `notCommands`에 맞는 데이터 커맨드는 "있으면 안 되는 커맨드". 이 셋은 놓친 커맨드 목록에 이유를 붙여 나오고 종료 코드 1(`cliCheck`, C2-3)
- `--stage`: 셀 단계. 기본 `C1`, `all`이나 `C1,C2`처럼 줌. 엣지의 "더 찾음"은 단계와 상관없이 정답 전체에 없는 쌍
- 종료 코드: 0 고른 단계의 항목을 모두 찾음, 1 놓침이나 종류 다름이나 있으면 안 되는 것이 있음, 2 입력 오류

## 3. 고정 사례 `fixtures/cpp-mini`

C 정적 라이브러리 `mini_clib`, C++ 정적 라이브러리 `mini_core`, 실행 파일 `mini`와 `mini_tests`. 파일 15개(정답 제외), 497줄.

```
cmake -S fixtures/cpp-mini -B <build> -G Ninja
ninja -C <build>            # <build>/compile_commands.json도 생김
<build>/mini area; <build>/mini table count; <build>/mini_tests
```

gcc 13과 clang 18에서 `-Wall -Wextra` 경고 0으로 빌드됨(`CMakeLists.txt`가 켬).

| 다루는 것 | 곳 | 단계 |
|---|---|---|
| 이름공간, 이름 없는 namespace | `mini::geo`, `mini::jobs`, `mini::cmd`, `mini::util`, `mini_test` | C1 |
| 추상 기반 클래스와 구현 둘, 기반 포인터와 참조로 부르는 가상 함수 | `Shape`, `Circle`, `Square`, `total_area`, `describe` | C1 dyn |
| 오버로드 | `scale(int, int)`, `scale(double, double)` | C1 |
| 함수 템플릿, 클래스 템플릿, 인스턴스를 거친 호출 | `max_of<T>`, `Stack<T>`, `run_templates` | C1 |
| 람다(바로 부름, 변수에 담음, `std::sort`에 넘김) | `run_lambdas` | C1(감싼 함수의 엣지) |
| `std::thread`, `std::async`로 시작하는 함수 | `run_threads` | C2 spawn |
| `{"이름", 함수}` 표와 도는 분기 | `kCommands`, `dispatch` | C2 |
| main의 argv strcmp 분기 | `src/main.cpp` | C1은 직접 호출, C2는 CLI 커맨드 |
| 두 .c 파일의 같은 이름 static 함수 | `check`(counter.c, names.c) | C1 |
| `extern "C"` API를 C++에서 부름 | `include/mini/clib.h`, `cmd_count` | C1 호출, C2 API |
| gtest 흉내 시험 매크로(gtest 없음) | `MINI_TEST`, `CHECK`, `Registrar` | 함수와 호출 C1, 시험 C2, 매크로 본문 호출 C3 |
| 두 번역 단위에서 쓰는 헤더 inline 함수 | `mini::util::clamp_add` | C1(함수 하나) |
| 함수를 부르는 매크로 | `MINI_LOG` | C3 |

정답 수: 함수 48, 엣지 62(C1 call 45, C1 dyn 6, C2 spawn 2, C2 dyn 5, C3 call 4), 커맨드 7(C1 main 2, C2 CLI 5), 있으면 안 되는 커맨드 1(`mini table`. 아래에 이름 표가 있는 묶음이라 C2-3에서 뺌), 시험 3, `extern "C"` API 5, 있으면 안 되는 함수 5, 있으면 안 되는 엣지 3.

정답은 손으로 썼고, `cxxscan` 출력과 함수 48개, 엣지 쌍이 모두 같은지 봤다. 다른 곳은 둘이고 정답 쪽을 맞다고 봤다.

- `Stack<T>::push` 안의 `note_push(items_.size())`: 인자가 `T`에 따라 정해지는 의존 이름 호출이라 libclang에서는 `CallExpr`의 참조가 비어 있고 `OverloadedDeclRef`로만 보임. 실제로는 `mini::note_push` 하나를 부르므로 C1 엣지로 둠
- `Circle c(1.0); c.area()`: 값 객체에 부르는 가상 함수라 정적으로 정해짐. `clang_Cursor_isDynamicCall`은 이것도 참. 정답은 `call`이고 `dyn`으로 나오면 "종류 다름"(대상은 같음)

## 4. 공개 저장소 셋

| 이름 | 저장소 | 커밋 | 언어, 빌드 | 컴파일 명령 | 진입점 C1 | C2 |
|---|---|---|---|---|---|---|
| lz4 | lz4/lz4 (dev) | `4e51256` (2026-11-11) | C, Makefile | `bear -- make -j8`, 항목 22(파일 12) | `lz4`의 main | 없음(동작 방식과 실행 이름은 옵션이 정하는 mode 값이라 커맨드가 아님. 있으면 안 되는 커맨드 6) |
| leveldb | google/leveldb (main) | `bb74ef7` (2026-10-08) | C++, CMake | `-DCMAKE_EXPORT_COMPILE_COMMANDS=ON`, 39 | `leveldbutil`의 main | `leveldbutil dump` |
| ninja | ninja-build/ninja (master) | `1a8fee2` (2026-11-03) | C++, CMake, CLI | 같음, 35 | `ninja`의 main | `ninja -t <도구>` 17개, `ninja -t targets all` 1개, 인라인 1개(`-t targets rule`), 있으면 안 되는 커맨드 4(`-d`, `-w` 등) |

- 커밋: 기본 가지에서 커미터 날짜가 2026-11-11 이전인 마지막 것(`git log -1 --before=2026-11-11T23:59:59Z`)
- 라이선스: lz4는 `lib/` BSD-2-Clause와 나머지 GPL-2.0-or-later, leveldb는 BSD-3-Clause, ninja는 Apache-2.0. 모두 읽기에 제약이 없음. 코드는 커밋하지 않음
- 빌드 명령은 각 JSON의 `build.steps`. 시험을 켜면 leveldb는 git submodule, ninja는 googletest 내려받기가 필요해 껐음. 세 저장소 모두 이 VM에서 빌드됨(lz4 11.8초, leveldb 9.1초, ninja 12.1초, 부하 평균 1분 값 4.1)
- 진입점 C1은 `compile_commands.json`에 든 번역 단위의 `main`. 셋 모두 하나씩. ninja의 `-t` 도구는 `src/ninja.cc`의 표 `kTools`(`{"이름", 설명, 시점, &NinjaMain::Tool...}`, 멤버 함수 포인터)를 읽고 썼음. `_WIN32`의 둘, 표 밖에서 처리하는 `-t list`는 outOfScope

### 4.1 다시 만들기

```
git -c http.userAgent="repo-atlas-build (generic client)" clone https://github.com/ninja-build/ninja <work>/ninja
git -C <work>/ninja checkout 1a8fee23135e57cda12d47aedb19f795353fa13c
# build.steps의 configure와 빌드
CARGO_TARGET_DIR=<work>/target cargo build --release --locked --manifest-path watch/cpp/tools/cxxscan/Cargo.toml
LIBCLANG_PATH=/usr/lib/llvm-18/lib <work>/target/release/cxxscan <work>/ninja/build/compile_commands.json <work>/ninja <work>/ninja-scan.json
node watch/cpp/tools/sample.mjs <work>/ninja-scan.json --exclude src/third_party/ --check watch/cpp/ninja.json
```

- `cxxscan`은 `clang` 2.1.0(`runtime`)으로 배포판 libclang 18을 불러, 번역 단위마다 저장소 안의 함수 정의(USR로 하나로 합침), `CallExpr`과 그 대상, `clang_Cursor_isDynamicCall`, override 관계, 매크로 펼침 범위를 JSON으로 씀. `command` 문자열은 셸 규칙으로 나눔
- `sample.mjs`: 아래 규칙으로 30곳을 뽑아 보이고, `--check`면 정답 파일의 표본(곳마다 부르는 함수, 부르는 줄, 불리는 함수의 위치)과 같은지 봄. 세 저장소 모두 같음을 확인함

### 4.2 표본 뽑기

1. 모집단: 스캐너가 본 저장소 안 함수 정의 중 `= default`가 아닌 것. ninja는 넣어 둔 남의 코드 `src/third_party/`(emhash, rapidhash)를 뺌
2. 부르는 곳: 그 함수 본문(람다 안 포함)의 호출 중 대상이 저장소 안의 정의인 것. 가상 함수 호출은 부른 메서드와 그 override 중 정의가 있는 것 전부가 대상. 생성자와 소멸자 호출, `= default` 함수 호출, 뺀 폴더로 가는 호출은 넣지 않음(복사와 암시적 변환 생성자가 소스에 보이지 않는 호출이라 손으로 읽을 수 없음. 생성자 호출은 고정 사례에서 봄)
3. 함수 목록을 (file, line) 순으로 놓고 mulberry32(씨앗 20261111)로 섞음(Fisher-Yates). 차례로 보며 부르는 곳이 있는 함수면 그 안의 한 곳을 같은 난수로 고름. 30곳이 될 때까지
4. 30곳마다 부르는 줄, 부르는 함수, 불리는 함수의 정의를 손으로 읽음. 가상 함수 호출은 저장소에서 override를 찾아(`grep`) 스캐너의 대상 목록과 같은지 봄

| 대상 | 모집단 함수 | 부르는 곳이 있는 함수 | 부르는 곳 | 본 함수 | 엣지 | 가상 호출 곳 | 매크로 본문 곳(C3) |
|---|---|---|---|---|---|---|---|
| lz4 | 580 | 362 | 1,661 | 48 | 30 | 0 | 2(`JOB_ERROR`, `RETURN_ERROR`) |
| leveldb | 869 | 526 | 2,257 | 52 | 48 | 7(대상 1~7개) | 0 |
| ninja | 604 | 334 | 1,418 | 49 | 32 | 2(대상 3개, 1개) | 1(`METRIC_RECORD`) |

### 4.3 읽으며 본 것(추출기가 알아 둘 것)

- 값 객체에 부르는 가상 함수(ninja 9번 `EdgeEnv env; env.LookupVariable(...)`)는 정답이 `call`. `clang_Cursor_isDynamicCall`은 참
- 기반 클래스에 정의가 있는 가상 함수(leveldb 19번 `Env::RemoveFile`, 25번 `Env::NewAppendableFile`)는 기반의 정의도 대상. `EnvWrapper`처럼 자기에게 다시 가는 대상도 있음
- 연산자 호출(ninja 27번 `StringPiece`의 `operator==`)도 호출. 상수 문자열이 암시적 생성자로 바뀜
- 헤더 정의 함수: leveldb 엣지 48개 중 15개는 부르는 곳이 헤더(`include/leveldb/*.h`, `table/iterator_wrapper.h` 등) 안
- 매크로가 바꾼 이름: lz4의 `xxhash.c` 공개 함수는 `XXH_NAMESPACE`로 `LZ4_XXH32_...`가 됨. 정답 key는 libclang이 준 바뀐 이름이고 `note`에 적음
- 컴파일 명령: lz4의 `bear -- make`는 lib의 같은 파일이 정적, 공유 두 판으로 여러 번 들어 있음(항목 22, 파일 12). `lz4hc.c`는 `lz4.c`를 `#include`해서 `lz4.c`의 static 함수가 두 번역 단위에서 보임. CMake는 `arguments`가 아니라 `command` 문자열을 쓰고 셸 이스케이프(`-DNINJA_PYTHON=\"python\"`)가 들어 있음. 공백으로만 나누면 ninja의 `src/browse.cc`가 파싱 오류
- 템플릿 안의 의존 이름 호출은 libclang에서 대상이 비어 보임(고정 사례 `Stack<T>::push`)

## 5. 고정 커밋을 옮길 때

커밋을 바꾸면 빌드, 스캔, 표본을 다시 하고 30곳을 다시 읽은 뒤 정답 파일을 새로 씀. 같은 씨앗이라도 함수 목록이 바뀌면 다른 곳이 뽑힘.

## 6. 간접 호출 곳 (`indirect`, C2-1)

C2-1이 고정 사례 `fixtures/cpp-indirect`와 공개 저장소 셋에 더했다. 공개 저장소도 빌드한 번역 단위의 간접 호출 곳을 모두 적었다(30곳 이하라 뽑지 않음). 그래서 이 묶음의 엣지는 표본이 아니라 전부다.

| 필드 | 내용 |
|---|---|
| `by`, `about` | 적은 묶음(`C2-1`)과 설명 |
| `frame`, `found`, `excluded` | 공개 저장소만. 본 번역 단위, 찾은 방법, 간접 호출로 보이지만 뺀 것과 이유 |
| `sites` | `{id, at, from, how, kind?, targets, via?, conf?, note?, why?}`. `targets`는 key 목록이고 비어 있으면 엣지가 없어야 하는 곳(대상이 저장소 밖이거나 값이 없음). 보고서의 대상 없는 간접 호출로 셈 |
| `counts` | 곳 수, 엣지가 있는 곳 수, 엣지 수와 종류별 수, 이 묶음이 정답에 더한 함수 수 |

- 함수와 엣지의 `stage`는 `C2`, 이 묶음이 더한 함수는 `by: "C2-1"`
- 대조 스크립트는 `--stage`에 C2가 들면 `isite`, `via`, `conf`가 있는 엣지의 `via`와 `conf`를 보고 "간접 엣지 (C2-1)" 표를 덧붙임. 곳마다 대상을 다 찾음, 일부만, 없음으로 셈. `via`나 `conf`가 다르면 종료 코드 1
- 지역 클래스의 메서드(leveldb의 `State::Match`, `Wrapper::DoNothing`)는 C1에서 함수가 아니므로(람다처럼 본문의 호출이 감싼 함수의 것) 그것을 넘긴 곳은 `targets`가 빔

## 7. 고정 사례 `fixtures/cpp-cli` (C2-3)

CLI 진입점을 찾는지 보는 합성 사례. C 정적 라이브러리 `cli_util`, 실행 파일 `optc`(C), `mbox`(C), `cpptool`, `c11tool`, `cxtool`. CLI11과 cxxopts는 이름과 모양만 흉내 낸 `shim/`이고, 따로 CMake 프로젝트로 빌드해(ExternalProject) `compile_commands.json`에 들지 않음. shim 헤더에는 선언만 있음. 설계와 규칙은 `docs/result-cpp2/C2-3-design.md`.

```
cmake -S fixtures/cpp-cli -B <build> -G Ninja
ninja -C <build>
<build>/optc -t stats a b; <build>/cpptool remote add x; <build>/c11tool remote rm r; <build>/cxtool build
ln -s mbox <build>/mhello; <build>/mhello
```

| 다루는 것 | 곳 | 커맨드 |
|---|---|---|
| getopt_long 옵션 고리, 옵션 표 `struct option`, 옵션 값으로 찾는 `{"이름", 설명, 함수}` 표 | `src/optc/` | `optc -t stats`, `optc -t dump` |
| `argv[optind]`의 strcmp 사슬, 고른 함수 안의 다음 낱말 사슬 | `src/optc/main.c` | `optc add`, `optc rm`, `optc remote add`, `optc remote show`, 인라인 `optc version` |
| `argv[0]` 끝 이름으로 찾는 표(busybox 꼴)와 strcmp | `src/mbox/main.c` | `mhello`, `mcount`, `mbox mhello`, `mbox mcount`, `mver` |
| `std::string ==`, `std::string_view` `compare`와 `==`, 멤버 함수 포인터 표, 낱말이 없어도 도는 안쪽 사슬 | `src/cpptool/` | `cpptool init`, `status`, `log`, `log short`, `log long`, `gc`, `remote add`, `remote list` |
| CLI11 `add_subcommand`, `callback`(람다, 함수), `if (*sub)`, `parsed()`, `got_subcommand`, 중첩 | `src/c11tool/` | `c11tool add`, `list`, `remote add`, `remote rm`, `gc`, 인라인 `c11tool version` |
| cxxopts `add_options()`, `parse_positional`, 위치 인자 값의 비교 | `src/cxtool/` | `cxtool build`, `cxtool clean` |

정답 수: 함수 49(모두 C1), 엣지 73(C1 call 65, C2 dyn 8), 커맨드 33(C1 main 5, C2 CLI 26, C2 인라인 2), 있으면 안 되는 커맨드 20, 있으면 안 되는 함수 3, 있으면 안 되는 엣지 4. 항목마다 같은 꼴의 음성 사례가 있음(`notCommands`).

C1 함수와 직접 호출은 손으로 쓴 뒤 `cxxscan`(번역 단위마다 따로 돌려 합침) 출력과 견줘 함수 49개와 부르는 곳 78개(쌍 65)가 모두 같음을 봄. 한꺼번에 돌리면 `cxxscan`이 USR로 합쳐 함수가 45개가 됨. C 실행 파일 둘의 `main`은 USR `c:@F@main`, C++ 실행 파일 셋의 `main`은 `c:@F@main#I#**C#`로 같고, `src/optc/main.c`와 `src/mbox/main.c`의 static `usage`는 파일 이름이 같아 USR `c:main.c@F@usage`가 같기 때문. 추출기는 이것들을 하나로 합치면 안 됨.


## 8. 큰 저장소 둘 (C3-3)

C3-3이 속도와 메모리를 재려고 고른 큰 공개 저장소 둘의 정답이다. 감시(`docs/BUILD-GUIDE.md` 7.7)의 대상이기도 하다. 형식은 1장과 같고 표본 뽑기는 4.2장과 같다.

| 이름 | 저장소 | 커밋 | 언어, 빌드 | 컴파일 명령 | 진입점 C1 | C2 |
|---|---|---|---|---|---|---|
| curl | curl/curl (master) | `f16e78e` (2026-11-11) | C, CMake | configure만, 항목 250(파일 234) | `curl`, `curlinfo`의 main | 공개 C API 100(`include/curl/*.h`의 `CURL_EXTERN`) |
| rocksdb | facebook/rocksdb (main) | `46d8a26` (2026-11-11) | C++20, CMake | configure만, 항목 777(파일 402) | 도구 실행 파일 11개의 main | 공개 C API 1,793(`include/rocksdb/c.h`), visibility 속성이 붙은 C++ 함수 6 |

- 라이선스: curl은 curl 라이선스(MIT 계열), rocksdb는 Apache-2.0과 GPL-2.0 중 고름(`LICENSE.Apache`, `COPYING`). 읽기만 하고 코드는 커밋하지 않음
- 빌드 준비: configure 앞에 File API 쿼리(`build/.cmake/api/v1/query/codemodel-v2`)를 두어 데이터의 타깃이 CMake 타깃 이름이 됨. 둘 다 빌드하지 않아도 libclang이 모든 번역 단위를 오류 없이 읽음(configure가 만드는 `curl_config.h`, `build_version.cc`만 씀)
- curl은 시험과 `docs/examples`(실행 파일 131개)를 끔. rocksdb는 gflags가 없어 `-DWITH_GFLAGS=OFF`, 시험과 벤치마크(`WITH_TESTS`, `WITH_BENCHMARK_TOOLS`)를 끔. gflags가 없는 빌드의 도구 main 일곱은 설치 안내만 찍는 `int main()`(gflags가 있을 때의 `main(int, char **)`는 `#else` 쪽)
- 스캔: `cxxscan`을 번역 단위의 네 토막(파일마다 처음 항목, 차례 그대로)에 함께 돌리고 토막 차례로 합침(정의와 호출은 처음 것). 한 번에 돌린 것과 같은 결과임을 ninja와 leveldb에서 `sample.mjs --check`로 봄(30곳 같음)
- 공개 API는 헤더 글을 읽어 모음: curl은 `CURL_EXTERN`, rocksdb는 `extern ROCKSDB_LIBRARY_API`로 시작하는 선언의 함수 이름과 그 줄, rocksdb C++ 6개는 `__attribute__((__visibility__("default")))`가 붙은 선언. 정의는 cxxscan의 정의와 이름으로 이음. 정답 파일의 `apiFound`에 적음
- 가상 호출의 표본은 불린 메서드에 정의가 있으면 그것을 `call`, 재정의를 `dyn`으로 적음(BUILD-GUIDE 2.8). 불린 메서드가 순수 가상이면 모두 `dyn`이고 엣지의 `note`에 그 선언 줄을 적음
- rocksdb의 `sample.mjs --check`는 "다름 3"을 냄. #16과 #27은 래퍼가 `target_->`로 같은 메서드를 불러 재정의 목록에 부르는 함수 자신이 있는 곳이고, 자기 자신을 부르는 것은 엣지가 아니므로 정답에서 뺌. #23은 지역 구조체의 메서드 안에서 부르는 곳이라 정답의 `from`이 감싼 함수(`GetEntityFromBatch`)임. cxxscan은 둘 다 그대로 보므로 다르다고 함

## 9. 고정 사례 `fixtures/cpp-precise`와 C3-2가 바꾼 정답

C3-2(정확도)가 더했다. 규칙과 까닭은 `docs/result-cpp3/C3-2.md`에 있다. 표준 라이브러리만 쓰는 CMake 프로젝트(정적 라이브러리 `precise_core`, 실행 파일 `precise`)이고, gcc 13과 clang 18에서 `-Wall -Wextra` 경고 0.

| 다루는 것 | 어디 | 정답 |
|---|---|---|
| 멤버 포인터를 거친 가상 호출 | `Wrapper::Open`, `Wrapper::Remove`의 `target_->` | 저장소 안 정의마다 `dyn`. 자기 자신은 엣지가 아님(`notEdges`) |
| 부른 메서드 자신의 정의 | `Env::Delete` 안의 `Remove(name)`, `Wrapper::Remove`가 부르는 `Env::Remove` | override가 있으므로 `dyn`(C3) |
| 값 객체의 가상 호출 | `use_envs`의 `MemEnv mem; mem.Remove(…)` | `call` 하나(C3). override로 가는 `dyn`은 없음 |
| 클래스 안 `friend` 연산자 | `Name`의 `operator==` | 함수(C3)이고 `x == y`는 `call`(C3) |
| 템플릿 안의 의존 호출 | `count_of`, `head`, `Text::length` | 객체 타입이 가리키는 클래스 템플릿과 그 기반에서 이름, 인자 수, const로 찾은 `call`(`conf: inferred`, C3) |
| 템플릿 매개변수 타입 객체의 호출 | `visit`의 `h.on_item(1)` | 엣지 없음(`notEdges`). 이름이 같은 `Printer::on_item`으로 잇지 않음 |
| 매크로 본문의 호출 | `PRECISE_LOG`를 쓴 `scoped`, `named` | 매크로를 쓴 함수의 `call`(C3). 줄은 매크로를 쓴 줄 |
| 소멸자 | `Guard g{…}`의 범위 끝, `delete g` | 엣지 없음(`notEdges`). 소멸자 본문의 호출(`~Guard → release`)은 엣지 |
| 실행 파일 이름과 CLI 경로 | `src/precise.cpp`의 `main`과 argv 비교 사슬 | `precise`, `precise envs` 등. 이미 있는 `compile_commands.json`으로도 같음 |

정답 수: 함수 35(C1 34, C3 1), 엣지 38(C1 call 17, C1 dyn 8, C3 call 11, C3 dyn 2), 커맨드 4(C1 main 1, C2 CLI 3), 있으면 안 되는 엣지 7. 의존 기반 클래스의 초기화(`Text`의 `View<Char>(p, n)`)는 libclang에서 호출 식이 아니라 `outOfScope`에 적음. `crates/atlas-cpp/tests/precise.rs`가 세 길(repo-atlas의 CMake configure, 밖에서 만든 `compile_commands.json`, `CMakeLists.txt`가 없는 사본)로 만들어 대조함.

C3-2가 고친 정답은 둘이다. 같은 규칙으로 C3-3의 rocksdb 정답도 main에 옮긴 뒤 고쳤다(마지막 항목).

- `watch/cpp/leveldb.json`: 표본 10, 15, 17, 25번에서 `EnvWrapper`의 메서드가 자기 자신으로 가는 `dyn` 4개를 빼고 `outOfScope`에 적음. Rust 추출기와 C/C++ 추출기 모두 자기 자신으로 가는 엣지(직접 재귀 포함)를 만들지 않기 때문. 엣지는 48개에서 44개
- `fixtures/cpp-core/expected.json`: `Shape::describe`가 부르는 `name()`은 `Square`가 override하므로 `Shape::name`으로 가는 엣지가 `call`에서 `dyn`(`conf: inferred`)으로 바뀜. leveldb 19번, 25번(`Env::RemoveFile`, `Env::NewAppendableFile`)의 정답과 같은 규칙
- `watch/cpp/rocksdb.json`(15단계를 main에 옮긴 뒤): 표본 11, 13, 21, 25번의 `FSWritableFile::PositionedAppend`, `Iterator::columns`, `TransactionBaseImpl::Put`, `DB::Put`은 override가 있는 메서드 자신의 정의라 `call`에서 `dyn`으로. 엣지 75개 그대로(call 25 → 21, dyn 50 → 54)

`scripts/cpp-compare.mjs`의 "실행 파일 이름 (C3-2)" 표는 C1 커맨드의 `path`와 데이터 `BIN` 커맨드의 `label`, 두 낱말 이상인 CLI 경로의 첫 낱말이 `BIN` 커맨드 이름인지를 본다. 이름이 다른 것은 보고서(`--report`)의 `targetsFrom`이 `cmake`나 `cmake-configure`일 때만 실패로 센다. 맨 위 폴더 타깃(lz4의 Makefile 빌드)은 프로그램 이름을 알 수 없어서다.
