# C/C++ 지원 계획 (C1~C3)

Rust 추출기(`atlas-extract`)와 같은 데이터(`repo-atlas/1`)를 C와 C++ 저장소에서 만든다. 엔진, 웹, 터미널, 데스크톱, 패킹, 검사는 그대로 쓴다. 새로 만드는 것은 추출기다.

## 1. 정한 설계

- 색인: 배포판 clang 18의 libclang을 `clang` crate(2.1.0, `clang-sys` 1.9.1, `runtime` 기능으로 실행할 때 불러옴)로 읽는다. 사용자가 2026-11-26에 scip-clang 0.4.1(2026-10-22 배포, sha256 `a434d26a…59046`)을 쓰는 것을 승인했다. 심볼, 참조, override 관계를 이것으로 얻을지는 C1-1이 정확도와 코드 양을 보고 고르고 결과 문서에 적는다. libclang이 없으면 C/C++ 빌드만 안내와 함께 실패하고 Rust 빌드는 영향이 없다
- 새 crate `crates/atlas-cpp`. `repo-atlas build <폴더>`가 `Cargo.toml`이 있으면 Rust, 없고 `compile_commands.json`이나 `CMakeLists.txt`가 있으면 C/C++로 감(`--lang rust|cpp`로 고름)
- 컴파일 명령: `--compile-commands <파일>`, 폴더의 `compile_commands.json`, `build/compile_commands.json` 차례로 찾고, 없으면 `CMakeLists.txt`를 `cmake -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON`으로 configure만 함. Makefile 저장소는 사용자가 `bear -- make`로 만들어 줌(문서에 적음)
- 타깃: CMake File API의 실행 파일과 라이브러리가 데이터의 `crates`. CMake가 아니면 맨 위 폴더 단위
- 함수 id: 사람이 읽을 수 있고 커밋 사이에 바뀌지 않게. `타깃::이름공간::클래스::메서드`, 같은 이름이 둘 이상이면 매개변수 타입을, 내부 연결(`static`) 함수가 겹치면 파일 경로를 붙임. 같은 함수는 여러 번역 단위에서 보여도 하나(USR로 합침)
- 엣지: 직접 호출은 `call`, 가상 함수 호출은 저장소 안 override마다 `dyn`. 람다와 블록 안의 호출은 Rust 클로저처럼 감싼 함수의 것
- 남의 저장소 코드는 커밋하지 않음. 고정 사례는 합성 코드. 공개 저장소의 정답 목록(진입점 이름과 핸들러)은 Rust의 `watch/large`처럼 커밋할 수 있음

## 2. 단계

| 단계 | 묶음 | 내용 |
|---|---|---|
| C1 기반 | C1-1 색인과 그래프 | `atlas-cpp`: 컴파일 명령 찾기와 CMake configure, libclang으로 함수, 직접 호출, 가상 호출, 본문 코드와 해시(Rust와 같은 정규화), 타깃. `build`에 연결. `main`마다 실행 파일 커맨드. `atlas.toml`의 C/C++ 설정(`[cpp]`: 컴파일 명령 파일, CMake 인자, 제외 경로) |
| | C1-2 고정 사례와 실제 저장소 | 합성 C++/C 고정 사례(CMake, 표준 라이브러리만: 클래스와 가상 함수, 오버로드, 템플릿, 람다, `std::thread`, 함수 포인터 표, argv 분기, `extern "C"` API, 시험 매크로 흉내)와 손으로 쓴 정답. 공개 저장소 셋(C 하나, C++ CMake 하나, CLI나 HTTP가 있는 C++ 하나)을 2026-11-11 이전 커밋으로 고정하고 컴파일 명령을 만들어 진입점 정답과 호출 30개 표본 정답을 씀. 대조 스크립트 |
| | C1-3 화면과 형식 | 선택 항목 `repo.lang`(`rust`, `c`, `cpp`. 없으면 rust). C/C++ 데이터에서 웹, 터미널, 데스크톱의 "crate" 말을 "타깃"으로, 코드 강조를 C/C++로. 손으로 만든 C++ 데이터 고정 사례(엔진 정답 파일, 화면 정답). `docs/DATA-SCHEMA.md` |
| C2 진입점과 간접 엣지 | C2-1 간접 엣지 | 함수 포인터 대입과 표, 콜백 등록, `std::function`, `std::thread`/`std::async`/`pthread_create`(`spawn`), 큐와 조건 변수(`chan`) |
| | C2-2 시험과 공개 API | gtest, Catch2, doctest 시험. `extern "C"`와 공개 헤더의 API(FFI 그룹), 신호 처리기 |
| | C2-3 CLI | `getopt`/`getopt_long`, argv 문자열 비교 사슬, `{"이름", 함수}` 커맨드 표, CLI11, cxxopts |
| | C2-4 HTTP와 gRPC | cpp-httplib, Crow, Drogon, Boost.Beast 라우트. gRPC C++ 생성 서비스의 override |
| C3 마무리 | C3-1 히스토리와 diff | 커밋마다 configure와 색인(캐시), C/C++ 데이터의 히스토리 스냅샷과 `diff`. `diff`와 화면의 시험 명령을 C/C++에서는 ctest로 |
| | C3-2 정확도 | C1에서 넘어온 것(leveldb 가상 호출 6곳, 자유 `operator==`), 템플릿 안의 의존 호출, 매크로 본문 안의 호출, 소멸자 엣지, 이미 있는 `compile_commands.json`을 쓸 때의 CMake 타깃 이름 |
| | C3-3 큰 저장소와 감시 | 큰 공개 저장소 둘의 속도와 메모리를 재고 줄임. 감시(`scripts/watch.mjs`)에 C/C++ 대상 |
| | C3-4 다른 OS와 문서 | Windows와 macOS: libclang 찾기, MSVC(`cl`, `clang-cl`) 컴파일 명령, 경로 표기. Windows 실행 파일. README와 BUILD-GUIDE의 C/C++ 사용법 |
| | C3-5 진입점 남은 모양 | C2에서 넘어온 CLI(`std::map` 표, 매크로 표, 흩어진 CLI11, `argv[2]` 뒤), HTTP(Beast의 `||`와 표, gRPC 비동기 서버), 실제 Catch2, doctest, Crow, gRPC 공개 저장소 정답 |

## 3. C1 끝난 기준

- C1-1: 자기 고정 사례에서 함수, 엣지, 실행 파일 커맨드가 손으로 쓴 정답과 같음. 데이터가 `validate`를 통과하고 웹과 터미널에서 열림. Rust 데이터(고정 사례, uv, qdrant, mdBook, 감시 넷)는 바이트 단위로 그대로
- C1-2: 고정 사례와 정답, 공개 저장소 셋의 고정 커밋, 컴파일 명령 만드는 법, 정답 목록, 대조 스크립트
- C1-3: `repo.lang`이 없는 데이터는 화면과 정답 파일이 그대로. C++ 데이터 고정 사례의 화면 정답
- 합친 뒤: C1-2의 고정 사례와 공개 저장소 셋을 C1-1의 실행 파일로 돌려 대조하고 표로 적음(진입점은 `main`만, 호출 표본 30개)

## 4. 규칙

- 14단계와 같음: 2026-11-11 이전 판만(crate, npm, 받는 저장소), 일반 User-Agent, 남의 저장소 코드는 커밋하지 않음, 잰 것만 씀, stop-slop-ko 검사 WARN 0, `scripts/check.sh` PASS, 커널 설정은 바꾸지 않음
- 바깥 바이너리를 받아 실행하지 않음. 도구는 배포판 패키지(clang 18, cmake, ninja, bear는 설치함)와 crate만. 예외는 사용자가 승인한 scip-clang 0.4.1 하나

## 5. C3 끝난 기준

- C3-1: C/C++ 저장소를 커밋 여럿으로 만들고 `diff`가 영향 범위와 ctest 명령을 보임. 커밋마다 다시 색인하지 않도록 캐시가 듦
- C3-2: leveldb, ninja의 C1 정답이 모두 맞음. lz4, ninja의 C3 매크로 항목이 맞음. 이미 있는 `compile_commands.json`으로도 CMake 타깃 이름이 나옴
- C3-3: 큰 공개 저장소 둘을 잰 수치(시간, 메모리, 부하)와 줄인 것. 감시가 C/C++ 대상을 돌림
- C3-4: Windows와 macOS에서 쓰는 법과 이 VM에서 확인한 것, 확인하지 못한 것. Windows 실행 파일. 문서
- C3-5: 넘어온 모양마다 고정 사례와 정답, 공개 저장소 정답
- 모두: Rust 데이터는 바이트 단위로 그대로, `scripts/check.sh` PASS
