# C/C++ 3단계 결과 (C3)

C/C++ 지원의 마지막 단계다. 다섯 묶음을 Paseo 작업자 다섯이 main 1aa2d8d에서 함께 시작해 나눠 만들었고, 다 끝난 뒤 차례로 합쳤다. 묶음별 자세한 내용은 `docs/result-cpp3/C3-1.md`부터 `C3-5.md`까지에 있다.

## 1. 합친 것

| 묶음 | 커밋 | 내용 |
|---|---|---|
| C3-4 다른 OS와 문서 | 20819a9 | Windows와 macOS에서 libclang 찾기(`libclang.rs`), MSVC(`cl.exe`, `clang-cl`) 컴파일 명령을 clang 옵션으로 옮김, 응답 파일 `@file`, Windows 경로를 `/`로 같게(`paths.rs`). `docs/OS-SUPPORT.md`, README의 C/C++ 사용법 |
| C3-3 큰 저장소와 감시 | 53e9f17, 56122df | 합치기의 이차 시간 셋을 없앰, 파싱 프로세스가 큐에서 큰 파일부터 가져감, 단위마다 결과를 보냄, `ATLAS_CPP_PROFILE`. 감시에 C/C++ 대상과 curl, RocksDB 정답 |
| C3-1 히스토리와 diff | 2d2f371 | C/C++ 저장소의 `--commits`, `--last`, `--append`. 번역 단위마다 파싱 캐시(기본으로 켬, `--no-cache`, `--cache-dir`). `diff`와 터미널 화면이 C/C++ 데이터에는 ctest 명령을 보임. 고정 사례 `fixtures/cpp-history` |
| C3-2 정확도 | 57bccb5, 11ac980 | 멤버 포인터를 거친 가상 호출, 클래스 안 `friend` 연산자, 템플릿 안의 의존 호출(`conf: inferred`), 이미 있는 `compile_commands.json`일 때 configure만 해서 CMake 타깃 이름을 얻음. 고정 사례 `fixtures/cpp-precise` |
| C3-5 진입점 남은 모양 | 0d8f829, 2658701 | C2에서 넘어온 CLI, HTTP, 시험 모양 17가지. 저장소에 들어 있는 헤더 전용 라이브러리(CLI11, cxxopts, Crow, cpp-httplib)를 함수 목록에서 뺌. cxxopts(Catch2), crow_example1(Crow), grpc-cpp-async(gRPC 비동기)의 정답 |

합칠 때 손댄 것은 다음과 같다.

- `atlas-cli/src/main.rs`: C3-4의 libclang 다시 실행 함수와 C3-1의 히스토리 옵션 구조체가 같은 자리에 들어가 둘 다 남김
- `parse.rs`: C3-3의 단계별 시간 재기와 C3-1의 include 목록 모으기가 같은 자리였음. include 목록은 파싱 결과를 버리기(`drop(parsed)`) 전에 모아야 해서 그 앞에 둠. `Tu`의 새 필드(C3-1의 `includes`, `missing_include`, C3-5의 `vendored`)는 모두 남김
- `scripts/cpp-compare.mjs`: C3-2의 `compareProgramNames`와 C3-5의 `compareCollisions`를 둘 다 부름. 충돌 줄은 앞 표의 한 줄로 나오게 만들어져 있어 먼저 부름
- `watch/cpp/README.md`: C3-3과 C3-2가 모두 8장을 더해서 C3-2 것을 9장으로 바꿈
- 캐시 키(3d7ce7b): C3-1의 캐시 키에 C3-5가 더한 공개 경로(`Scope.public`)가 없었음. vendored 판단이 이 값으로 바뀌므로 `[cpp] public`만 바꾸면 예전 파싱 결과를 다시 쓰게 됨. 키에 넣고 시험을 더함. C3-1과 C3-4의 단위 시험이 만드는 `Scope`에도 새 필드를 채움(이것 때문에 처음 `check.sh`가 컴파일 오류로 실패했음)

## 2. 대조

합친 main(3d7ce7b)의 실행 파일로 만든 데이터를 `scripts/cpp-compare.mjs`로 맞췄다. 고정 사례는 `--no-cache`로 만들었다.

| 대상 | C1 함수 | C1 엣지 | 모든 단계 엣지 | 커맨드 | 시험, API, 라우트 |
|---|---|---|---|---|---|
| cpp-mini | 39/39 | 42/42 | 47/47 | 6/6 | 시험 3/3, FFI 5/5 |
| cpp-indirect | 88/88 | 52/52 | 97/97 | 2/2 | FFI 1/1, 간접 호출 곳 34/34 |
| cpp-tests | 43/43 | 37/37 | 37/37 | 4/4 | 시험 24/24, FFI 13/13, 신호 3/3 |
| cpp-cli | 86/86 | | 128/128 | 57/57, 인라인 4/4 | FFI 3/3 |
| cpp-http | 104/104 | | 169/169 | 54/54, 인라인 8/8 | 라우트 45/45, 충돌 5/5, 시험 1/1 |
| cpp-precise (새) | 35/35 | | 38/38 | 4/4 | |
| lz4 | 56/56 | 28/28 | 57/57 | 2/2 | FFI 100/100 |
| leveldb | 75/75 | 44/44 | 59/59 | 2/2 | FFI 163/163 |
| ninja | 75/75 | 31/31 | 52/52 | 21/21, 인라인 1/1 | |
| curl (새) | 156/156 | 24/24 | 30/30 | 2/2 | FFI 100/100 |
| cxxopts (새) | 2/2 | 0/0 | 0/0 | 2/2 | 시험 53/53 |
| crow_example1 (새) | 4/4 | 0/0 | 0/0 | 8/8, 인라인 20/20 | 라우트 5/5, 충돌 2/2 |
| grpc-cpp-async (새) | 5/5 | 0/0 | 4/4 (net 4) | 8/8 | 라우트 3/3 |

cpp-cli, cpp-http, cpp-precise의 C1 함수 칸은 모든 단계의 함수 수다(이 셋의 정답은 C2, C3 항목이 섞여 있어 단계별로 따로 적지 않음).

- C2 끝에서 틀렸던 셋이 모두 맞음: leveldb 가상 호출 6곳(C1 엣지 42/48에서 44/44), ninja 자유 `operator==`(함수 74/75에서 75/75)
- leveldb 정답에서 엣지 4개를 뺐음. `EnvWrapper`의 메서드가 `target_->`로 같은 이름의 메서드를 부르는 곳이 자기 자신으로 가는 `dyn`이었음. Rust 추출기도 C/C++의 직접 재귀도 자기 자신 엣지를 만들지 않아 그 규칙에 맞춤(C3-2)
- leveldb 모든 단계 대조는 여전히 종료 1이다. 시험 219개의 정답이 시험을 켠 빌드 기준이고 이 빌드는 시험을 껐기 때문(RESULT-cpp-2와 같음)
- lz4는 Makefile 빌드라 프로그램 이름을 몰라 실행 파일 커맨드가 `lz4cli`로 나옴. 타깃이 CMake 것이 아니면 실패로 세지 않음
- RocksDB(1,912/1,912 함수, 75/75 엣지)는 다시 돌리지 않았다. 한 번에 6분 넘게 걸려서 C3-3이 잰 값을 그대로 적음
- 시간(합친 실행 파일, 다른 검사와 함께 돌아 1분 부하 평균 최대 6.7): lz4 0.38초, leveldb 7.07초, ninja 6.80초, curl 8.44초(`--jobs 8`), cxxopts 5.87초, crow_example1 9.80초, grpc-cpp-async 6.94초

캐시: lz4, leveldb, ninja를 빈 캐시로 한 번, 다시 한 번 만들었다. 첫 번째는 모두 파싱(12, 39, 35), 두 번째는 모두 캐시에서 가져옴(파싱 0). 두 데이터 모두 캐시 없이 만든 데이터와 바이트 단위로 같다.

## 3. Rust 데이터와 검사

| 확인 | 결과 |
|---|---|
| `scripts/check.sh` | 3d7ce7b에서 PASS |
| `scripts/check-desktop.sh` | 3d7ce7b에서 PASS |
| uv, qdrant 데이터와 보고서 | C2를 끝낸 main(9346b5c)의 출력과 바이트 단위로 같음 |
| 웹 화면 대조(base14) | strata, synth-small, extract-mini, extract-svc, statechart-strata 모두 차이 0 |
| Rust `diff` 출력 | cargo nextest 그대로(C3-1이 strata, synth-small, extract-svc에서 main과 바이트 단위로 같음을 확인) |

작업자들도 각자 main과 자기 실행 파일로 uv, qdrant, mdBook의 데이터와 보고서가 같음을 확인했다.

## 4. 큰 저장소 (C3-3)

| | C3 전 | C3 뒤 | 부하 |
|---|---|---|---|
| RocksDB `--jobs 8` 전체 | 526초 | 377~383초 | 0.6~1.8 / 2.8~8.7 |
| RocksDB `--jobs 8` 합치기 | 136초 | 4.5~4.8초 | |
| RocksDB `--jobs 4` 파싱 프로세스 메모리 합 | 3,569MB | 1,802~1,841MB | |
| curl `--jobs 4` 전체 | 10.3~11.1초 | 7.0~8.0초 | 2.5~3.8 |

RocksDB 파싱 시간의 90%는 libclang 자체다(`clang++ -fsyntax-only`로 `db_impl.cc` 하나에 11.6초). 본 프로세스의 최대 메모리는 1.89GB로 그대로다.

## 5. Windows 실행 파일

합친 main(3d7ce7b)으로 다시 만들었다: `/tmp/claude-1001/-home-clouddesk-projects/24d62844-df98-41ba-8d84-cc57fac861d0/scratchpad/c3win/repo-atlas.exe`, 11,992,064바이트, sha256 `3190e9bb4e197cdebe04a38ca53561a0687a127a390fa809e5bc3dd3e263b221`. 이 VM에는 Windows가 없어 실행하지 못했다. 시험 단계는 `docs/OS-SUPPORT.md`에 있다.

## 6. 작업자들이 정한 것

질문 창을 쓰지 말고 가장 가까운 선택을 하고 적으라고 했다. 정한 것 중 알아 둘 것은 다음과 같다.

- 소멸자 호출과 `delete`는 엣지를 만들지 않음. Rust의 `Drop`과 같음. 소멸자 본문 안의 호출은 엣지(C3-2)
- 매크로 본문의 호출은 매크로를 쓴 함수의 엣지이고 줄은 쓴 줄(C3-2)
- 템플릿 매개변수 타입 객체의 호출은 이름만으로 잇지 않고 못 푼 것으로 셈(C3-2)
- C/C++ 히스토리는 커밋을 차례로 돌림. Rust처럼 `--jobs`로 커밋을 나눠 돌리면 조각마다 첫 커밋을 다 파싱해야 해서 캐시의 이득이 줄기 때문(C3-1)
- 캐시는 `$TMPDIR/repo-atlas-cpp-cache`에 두고 기본으로 켬. 실행 파일의 해시가 키에 들어가 다른 빌드의 결과는 쓰지 않음(C3-1)
- MSVC 명령은 `--driver-mode=cl`로 넘기지 않고 clang 옵션으로 옮김. 나머지 코드가 clang식 `-I`, `-x`를 읽고 Linux에서 시험할 수 있어서(C3-4)
- 이미 있는 `compile_commands.json`을 쓸 때 CMake 타깃 이름은 임시 폴더에 configure만 해서 얻음. 사용자 빌드 폴더에는 쓰지 않음. 빌드마다 약 2초 더 걸림(C3-2)

## 7. 남은 것

- Windows, macOS에서 실제로 돌린 것은 없음. 사용자가 `docs/OS-SUPPORT.md`의 Windows 단계를 돌려 봐야 함
- 템플릿 안 의존 기반 클래스의 초기화(`: View<Char>(p, n)`)는 libclang에서 호출 식이 아니라 엣지 없음
- `std::map` 표에 담긴 함수로 가는 엣지
- 소스 파일 하나는 타깃 하나에만 들어감. 같은 파일을 여러 타깃이 쓰는 저장소(cxxopts의 시험 하나, crow_example1의 blueprint 타깃)는 정답에서 범위 밖
- 헤더 전용 라이브러리는 넷만 알아봄. doctest `TEST_CASE_TEMPLATE`
- 큰 저장소에서 본 프로세스 메모리, curl 하나로 묶은(unity) 파일에서 간접 호출 수집이 7초 걸림
- 캐시 폴더가 저절로 줄지 않음. 이름이 `.in`으로 끝나지 않는 `configure_file` 입력만 바뀐 커밋은 configure를 다시 하지 않음
- 대조 스크립트의 "실행 파일 커맨드 이름" 표가 시험 전용 `main`(cpp-http의 `shop_route_test`)도 셈해서 10개 중 9개로 나옴. 실패로 세지는 않음
