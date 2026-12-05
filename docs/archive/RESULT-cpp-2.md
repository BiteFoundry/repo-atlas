# C/C++ 2단계 결과 (C2)

C/C++ 데이터에 진입점과 간접 엣지를 더하는 단계다. 네 묶음을 Paseo 작업자 넷이 나눠 만들었다. C2를 두 단계로 나눈 것은 C1-1이 아직 main에 없었기 때문이다.

- A단계: 고정 사례, 손으로 쓴 정답, 설계 문서. C1-1 없이 함
- B단계: C1-1이 합쳐진 main 위에서 `crates/atlas-cpp`에 구현함

묶음별 자세한 내용은 `docs/result-cpp2/C2-1.md`부터 `C2-4.md`까지와 같은 폴더의 `*-design.md`에 있다.

## 1. 합친 것

| 묶음 | 커밋 | 내용 |
|---|---|---|
| C2-4 HTTP와 gRPC | 28b504a, 71993eb, 0ced600 | `http.rs`. cpp-httplib, Crow, Drogon, Boost.Beast 라우트와 gRPC 서비스 override를 `HTTP API`, `gRPC` 커맨드로. 클라이언트 요청은 `net` 엣지. 생성 코드(`*.pb.*`)는 읽되 함수 목록에서 뺌. 고정 사례 `fixtures/cpp-http`, 공개 저장소 file-server의 정답. 같은 동사와 경로가 여러 타깃에 있으면 목록에 타깃 이름을 보임(웹, 터미널, 데스크톱) |
| C2-3 CLI | 4c4943f, 15a5d2c | `cli.rs`, `tables.rs`. getopt와 getopt_long, argv 비교 사슬, argv[0] 분기, `{"이름", 함수}` 표, CLI11, cxxopts를 `CLI` 커맨드로. 고정 사례 `fixtures/cpp-cli` |
| C2-2 시험과 공개 API | bd3a156, 8e02216, e86308e | `tests_api.rs`. gtest, Catch2, doctest, `[cpp] test_macros`로 정한 매크로, CTest. 시험 전용 코드는 Rust처럼 그래프에서 뺌. 공개 헤더의 `extern "C"` 함수와 내보낸 클래스의 공개 메서드는 `FFI` 커맨드, 신호 처리기는 `내부 트리거`. 데이터에 선택 항목 `tests[].framework`. 고정 사례 `fixtures/cpp-tests` |
| C2-1 간접 엣지 | 267a777, 99a8935 | `indirect.rs`. 함수 포인터와 그 표, 콜백 등록, `std::function`, `std::bind`, 멤버 함수 포인터는 값이 흐르는 곳을 따라 `dyn`. `std::thread`, `std::async`, `pthread_create`는 `spawn`, 큐와 조건 변수는 `chan`(`{T} 채널 ⇢`). 주기 스레드는 `TIMER` 커맨드. 고정 사례 `fixtures/cpp-indirect` |

합칠 때 손댄 것은 다음과 같다.

- C2-3과 C2-4가 보고서의 `adapters`를 서로 다른 모양으로 만들어서, Rust 보고서와 같은 키(`routes`, `rpcs`, `subcommands`, `unmatchedRequests`, `inlineHandlers`, `commandCollisions`)의 구조체 하나로 합침(9393969)
- 대조 스크립트의 CLI 검사가 HTTP와 gRPC 커맨드를 경로만으로 짝지어서, 맞는 라우트 2개를 놓침으로 셌음. CLI 검사는 CLI 커맨드만 보게 고침(9393969)
- C2-2를 합친 뒤 cpp-indirect 화면에서 C++ 함수 여섯 개가 C API로 나왔음. 번역 단위의 언어를 첫 선언의 언어로 정하던 것이 원인이라, C2-2가 컴파일 명령의 `-x`와 파일 확장자로 정하게 고침(e86308e)

## 2. 대조

합친 main(e86308e)의 실행 파일로 만든 데이터를 `scripts/cpp-compare.mjs`로 맞췄다. `C1`은 C1 항목만, `모든 단계`는 C2 항목까지다. 시험 전용 코드는 그래프에서 빠지므로 정답에서도 어느 단계에서나 셈하지 않는다. 그래서 cpp-mini의 C1 수가 1단계의 48, 51에서 39, 42로 줄었다.

| 대상 | C1 함수 | C1 엣지 | 모든 단계 엣지 | 커맨드 | 시험, API, 신호 | 걸린 시간, 최대 RSS |
|---|---|---|---|---|---|---|
| cpp-mini | 39/39 | 42/42 | 47/47 (spawn 2) | 6/6 | 시험 3/3, FFI 5/5 | 1.05초, 109.6MB |
| cpp-indirect | 88/88 | 52/52 | 97/97 (dyn 26, spawn 13, chan 4) | 2/2 | FFI 1/1 | 2.21초, 142.7MB |
| cpp-tests | 43/43 | 37/37 | 37/37 | 4/4 | 시험 18/18, FFI 13/13, 신호 3/3 | 1.26초, 109.9MB |
| cpp-cli | 49/49 | 65/65 | 73/73 | 31/31, 인라인 2/2 | FFI 3/3 | 0.88초, 96.4MB |
| cpp-http | 71/71 | 110/110 | 112/112 (net 2) | 36/36, 인라인 8/8, 라우트 31/31 | 시험 1/1 | 2.10초, 134.6MB |
| lz4 | 56/56 | 28/28 | 57/57 | 2/2 | FFI 100/100, 신호 1/1 | 0.39초, 76.7MB |
| leveldb | 75/75 | 42/48 | 57/63 | 2/2 | FFI 163/163 | 4.61초, 115.1MB |
| ninja | 74/75 | 30/31 | 51/52 | 21/21, 인라인 1/1 | 신호 2/2 | 6.96초, 141.1MB |

시간은 작업자들이 모두 쉬던 때 하나씩 쟀고, 부하는 1분 평균 3.9였다. 공개 저장소는 C1-2가 만든 `compile_commands.json`을 썼다.

- 커맨드 칸의 "인라인"은 핸들러 함수 없이 그 자리에서 처리하는 진입점이다. 커맨드를 만들지 않고 보고서 `inlineHandlers`에 남기며, 정답의 인라인 항목과 맞춤
- leveldb와 ninja에서 틀린 것은 1단계에서 넘어온 셋뿐이다(`EnvWrapper`의 가상 호출 6곳, ninja의 자유 `operator==`). C2가 더한 엣지와 진입점은 정답과 모두 맞음
- leveldb 시험 219개의 정답은 시험을 켠 빌드 기준이다. 위 표의 leveldb는 시험을 끈 빌드라 시험이 0개로 나와서 대조 스크립트가 실패(종료 1)로 셈. C2-2는 시험을 켠 빌드에서 219/219를 확인했음
- file-server(C2-4가 고른 cpp-httplib 저장소)는 C2-4와 C2-1이 각자 확인함: 라우트 15/15, 인라인 3/3. 한 번역 단위(`src/fsops.cpp`)가 Linux에서 컴파일되지 않아도 나머지 33개로 데이터를 만들고, 보고서 `unitsWithErrors`에 남김

## 3. Rust 데이터

| 확인 | 결과 |
|---|---|
| `scripts/check.sh` | 묶음을 합칠 때마다 PASS. 마지막은 e86308e |
| `scripts/check-desktop.sh` | C2-4 후속과 C2-1을 합친 뒤 PASS |
| uv, qdrant 데이터와 보고서 | C1을 합친 뒤의 실행 파일과 e86308e의 실행 파일이 바이트 단위로 같음 |
| 웹 화면 대조(base14) | C2-4 후속, C2-2, C2-1을 합칠 때마다 strata, synth-small, extract-mini, extract-svc, statechart-strata 모두 차이 0 |
| 고정 사례 정답 파일, 터미널 화면 파일 | Rust 고정 사례는 바뀐 파일 0(작업자들이 확인) |

작업자들도 각자 main과 자기 실행 파일로 uv, qdrant, mdBook의 데이터와 보고서가 같음을 확인했다.

## 4. 화면에서 본 것

합친 실행 파일로 cpp-http, cpp-tests, cpp-indirect 데이터를 Chromium(1440x900)으로 열고, cpp-http와 cpp-indirect는 터미널(160x50)로도 열었다.

- 커맨드 묶음 `HTTP API`, `gRPC`, `FFI`, `내부 트리거`(`TIMER`, 신호)가 Rust 데이터와 같은 모양으로 나옴. 화면에 "crate"는 0번
- cpp-indirect에서 `chan`은 "채널", `spawn`은 "별도 태스크"로 보이고, 터미널은 "비동기·네트워크 경계 17곳"을 셈
- cpp-tests와 cpp-indirect의 웹 콘솔 오류 0

## 5. 정한 것

작업자들이 물어 온 것에 이렇게 답했다. 자세한 까닭은 각 결과 문서에 있다.

- 시험 전용 코드는 Rust처럼 그래프에서 빼고 `tests`에 진입 함수로 적음
- 람다 핸들러가 저장소 함수 하나만 부르면 그 함수가 루트, 아니면 `inlineHandlers`. 람다 안의 호출은 감싼 함수의 `call`로 남김(PLAN-cpp의 람다 규칙)
- 같은 id의 커맨드는 모두 남기고 타깃이 다르면 ` (타깃)`, 같은 타깃 안이면 ` #2`
- 하위 단어 없이 제 일을 하는 부모 CLI 커맨드(`ninja -t targets`)는 커맨드로 남김. Rust는 이런 부모를 묶음으로만 둠
- 한 쌍에 엣지 종류가 여럿이면 하나만 남김(`call`, `dyn`, `spawn`, `chan` 차례)
- `{"이름", 함수}` 표의 커맨드는 `tables.rs`(C2-3), 표를 도는 코드에서 표 함수로 가는 엣지는 값 흐름(C2-1)으로 따로 만듦. `tables.rs`의 `iterated_by`로 엣지를 만들면 정답에서 틀린 엣지로 적은 셋이 생겨서임
- 바깥 라이브러리 객체에 넘긴 함수(CLI11 `callback`, httplib `Get`)는 C2-3, C2-4가 커맨드로 만들므로 엣지를 만들지 않고, 못 푼 간접 호출로도 세지 않음. `atexit` 같은 것은 못 푼 것으로 셈

## 6. 남은 것 (C3)

- 1단계에서 넘어온 것: leveldb 가상 호출 6곳, ninja 자유 `operator==`, 이미 있는 `compile_commands.json`을 쓸 때 타깃이 폴더 이름이 되는 것. CLI 경로는 main 파일 이름으로 대신하고 있어 실행 파일 이름과 다를 수 있음
- 템플릿 안의 의존 호출, 매크로 본문 안의 호출, 소멸자 엣지
- CLI: `std::map` 표, 매크로로 만든 표, 여러 함수에 흩어진 CLI11 정의, `argv[2]` 뒤의 비교
- HTTP: Beast의 `||`와 이른 반환 검사, 라우트 표, 대체 응답으로 넘긴 함수, gRPC 비동기 서버, 호스트를 보지 않는 클라이언트 요청 대조. 실제 Crow, Drogon, gRPC 저장소의 정답
- 시험: 실제 Catch2와 doctest 헤더, 공개 저장소의 `TYPED_TEST_P`와 `test_macros`, Windows `dllexport`
- 히스토리와 `diff`(지금 C/C++ 데이터는 커밋 하나뿐이고 `diff`는 `cargo nextest`를 출력함), 큰 저장소 속도
