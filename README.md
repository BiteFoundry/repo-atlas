# Repo Atlas

Rust와 C/C++ 저장소(Go, Python, TypeScript/JavaScript, Tcl 추출기도 있음)의 정적 호출 그래프를 만들어 외부 커맨드별 E2E 경로, 촌수, 커밋별 diff와 영향 범위를 보여 주는 지도. 같은 데이터를 오프라인 HTML 하나, 터미널(`tui`), 데스크톱 앱으로 보고, 에이전트는 MCP 서버(`repo-atlas mcp`)로 읽으며, `atlas-harness`가 그 데이터로 리팩터링·성능 최적화 에이전트를 돌린다. 예시 데이터는 가상의 저장소 strata이고, `repo-atlas build`로 실제 저장소의 데이터를 만든다.

## 사용법

### 1. 준비

npm으로 프리빌드 바이너리 설치 (Linux x64/arm64, Windows x64/arm64, macOS arm64/x64):

```
npm install -g @bitefoundry/repo-atlas        # repo-atlas, atlas-harness 설치
npx -y @bitefoundry/repo-atlas --help         # 전역 설치 없이 바로 실행
```

소스에서 직접 빌드하려면:

```
git clone https://github.com/bitefoundry/repo-atlas.git && cd repo-atlas
cargo build --release                 # target/release/repo-atlas (뷰어와 글꼴이 실행 파일 안에 들어감), target/release/atlas-harness
```

- Rust는 `rust-toolchain.toml`이 1.99.1로 고정하고, `rust-analyzer`와 `rust-src` 컴포넌트를 함께 받는다. 다른 폴더에서 쓰려면 `rustup component add rust-analyzer`로 PATH에 `rust-analyzer`가 있게 한다
- 지도로 만들 저장소는 `cargo check --all-targets`가 통과해야 한다. build.rs가 코드를 만드는 저장소(prost, tonic)는 그 도구(`protoc` 등)도 있어야 한다
- 메모리와 시간: rust-analyzer 색인이 거의 전부다. Rust 59만 줄(uv, qdrant)에서 커밋 하나에 6~10분, 메모리 7~9GB. 감시 대상 같은 작은 저장소(mdBook, tokio-console 등)는 20~40초
- C/C++ 저장소는 libclang(배포판 clang 18의 `libclang-18.so.1`)이 있어야 하고, 기본으로 하는 Mono-IR(LLVM IR에서 템플릿·람다 호출을 되찾음)에 `clang`과 `clang++`이 PATH에 있어야 한다(`--no-ir`이면 없어도 됨). CMake 저장소는 `cmake`(ninja가 있으면 씀)도. Makefile 저장소는 `bear -- make`로 `compile_commands.json`을 만들어 둔다

### 2. 내 저장소의 지도 만들기

```
./target/release/repo-atlas build ~/src/myrepo --out myrepo.json --report myrepo.report.json
./target/release/repo-atlas pack myrepo.json --out myrepo.html
```

- `build`는 색인, 추출, 검사를 한 번에 한다. 끝에 함수, 엣지, 커맨드 수와 경고(닿지 않는 함수, 핸들러를 못 찾은 진입점 등)를 보인다. `--report`는 같은 수치를 JSON으로 씀
- `pack`이 만든 HTML 하나를 브라우저로 연다. 네트워크 없이 열리고 외부 요청을 하지 않는다. 파일만 건네면 다른 사람도 볼 수 있음
- 같은 저장소를 다시 만들 때 색인을 다시 하지 않으려면, 한 번 만든 SCIP 파일을 `--scip <파일>`로 준다(`rust-analyzer scip <폴더> --output <파일>`로 만듦)
- 기본이 아닌 cargo feature 아래 코드도 보려면 `--features a,b`, `--all-features`, `--no-default-features`. 어떤 feature로 색인했는지 데이터에 남음
- C/C++ 저장소: 폴더에 `Cargo.toml`이 없고 `compile_commands.json`(폴더나 `build/`)이나 `CMakeLists.txt`가 있으면 같은 `build`가 libclang으로 만든다(`--lang cpp`로 정할 수도 있음). 컴파일 명령이 없으면 CMake를 임시 폴더에 configure만 하고, 타깃은 CMake의 실행 파일과 라이브러리. 만드는 것: 직접 호출, 가상 호출(`dyn`), 간접 호출(함수 포인터와 그 표, 콜백, `std::function`, 스레드, 큐), Mono-IR로 되찾은 템플릿·람다 호출, 암시적 소멸자 호출, 진입점 어댑터(HTTP, gRPC, CLI, 시험, 공개 API, `main`마다 실행 파일 커맨드), 비호출 참조 색인(`refs`), 함수의 `semHash`/`semLines`/`depHash`, 호출 지점의 `loopDepth`. 자세한 것은 `docs/BUILD-GUIDE.md` 2.8
- 진입점을 자동으로 찾는 프레임워크: axum, actix-web, tonic(단항과 스트리밍 RPC), clap(빌더와 derive), MCP 서버(직접 만든 JSON-RPC의 `tools/call`과 `#[serde(tag = "method")]` enum, rmcp `#[tool]`과 손으로 만든 `ToolRoute`, `with_async_tool`), wasm_bindgen, 주기 작업(타이머 루프), 실행 파일의 `main`. 다른 프레임워크(warp, rocket, poem 등)를 쓰면 커맨드가 비어 보이므로 아래 `atlas.toml`의 `[[commands]]`로 진입점을 직접 적는다

#### C/C++ 저장소

필요한 것은 libclang과 `clang`/`clang++`(Mono-IR용, `--no-ir`이면 없어도 됨), 그리고 CMake 저장소는 `cmake`(ninja가 있으면 씀), CMake가 아닌 저장소는 `compile_commands.json`이다. Makefile 저장소는 `bear -- make`로 이 파일을 만들어 `--compile-commands`로 준다. 같은 `build` 명령이 폴더를 보고 C/C++로 만든다.

```
# Linux (Ubuntu): apt install libclang-18-dev clang cmake ninja-build
./target/release/repo-atlas build ~/src/mycpp --out mycpp.json
bear -- make && ./target/release/repo-atlas build . --compile-commands compile_commands.json --out mycpp.json

# Windows: winget install LLVM.LLVM Kitware.CMake Ninja-build.Ninja, Visual Studio Build Tools(C++)
# "x64 Native Tools Command Prompt for VS 2022"에서
repo-atlas.exe build C:\src\mycpp --out mycpp.json

# macOS: xcode-select --install 또는 brew install llvm cmake ninja
./target/release/repo-atlas build ~/src/mycpp --out mycpp.json
```

- libclang은 실행할 때 불러온다. 없으면 C/C++ build만 OS마다 무엇을 설치할지 안내하고 멈춘다. 찾지 못하는 곳에 있으면 `LIBCLANG_PATH=<폴더>`
- Windows의 `cl.exe`, `clang-cl` 컴파일 명령도 읽는다. Visual Studio 생성기는 `compile_commands.json`을 만들지 않으므로 Ninja로 configure한다. 데이터의 파일 경로와 id는 OS와 상관없이 `/`로 나눈 상대 경로
- OS마다 시험한 것, 될 것으로 보는 것, Windows에서 시험하는 순서는 `docs/OS-SUPPORT.md`. 추출 규칙은 `docs/BUILD-GUIDE.md` 2.8

큰 저장소: 컴파일 명령 만들기, 나눠 파싱하기, 본문 없이 만들기

```
# Makefile 저장소: make -n 로그에서 compile_commands.json을 만들고 점검
make -n > make.log && repo-atlas cdb generate . --log make.log --out compile_commands.json
synmake -n -echo | repo-atlas cdb generate . --log - --out compile_commands.json
repo-atlas cdb audit compile_commands.json --dir .

# 러너 4대가 번역 단위를 넷으로 나눠 같은 캐시 폴더를 채운 뒤, 한 번 평소대로 빌드
repo-atlas build . --compile-commands compile_commands.json --cache-dir /shared/atlas-cache --shard 0/4   # 1/4, 2/4, 3/4도
repo-atlas build . --compile-commands compile_commands.json --cache-dir /shared/atlas-cache --out mycpp.json

# 소스 본문을 담지 않는 데이터
repo-atlas build . --no-code --out mycpp.json
```

- `cdb generate <폴더> --log <파일|-> --out <파일>`: GNU make `-n` 출력(`-`면 표준 입력)의 컴파일 명령을 `compile_commands.json`으로 씀. `--path-map from=to`, `--arg <인자>`, `--cwd <폴더>`, `--config <atlas.toml>`. `cdb audit <파일> [--dir <폴더>] [--path-map from=to]`는 이미 있는 파일의 경로, 중복, 표준, 없는 파일을 점검함. `--semantic`(v0.9.0)은 나뉜 `-D`, 남은 따옴표, 언어와 표준의 어긋남 같은 함정을 설정마다 몇 개씩 파싱해 확인함
- `cdb slice <atlas> --command <id|라벨>… --cdb <전체 CDB> --out <부분 CDB>`: 커맨드에서 닿는 함수의 번역 단위만 담은 CDB를 씀. `--depth <N>`은 핸들러에서 N홉까지, `--report <빌드 보고서>`는 닿은 헤더를 포함하는 번역 단위까지, `--include-files <목록 파일>`은 한 줄에 하나씩 적은 파일을 더함. `cdb units <폴더> --compile-commands <CDB>`는 `build`가 고를 번역 단위를 JSON 배열로 출력함
- `build --diagnostics-out <파일>` / `update --diagnostics-out <파일>`: C/C++의 모든 번역 단위에서 나온 오류를 한 줄에 하나씩 JSON으로 씀. 보고서의 `errors`는 처음 20건만 담음
- `build --progress-jsonl <파일>`(v0.9.0): 빌드의 진행을 JSONL로 씀. 단계의 시작과 끝, 마지막의 `done`이나 `error`는 모든 언어에서, 파싱한 번역 단위와 PCH의 수(`parse_progress`, `pch_progress`)는 C/C++에서만 나옴. `--overwrite`를 주어도 진행 기록이 아닌 파일은 덮어쓰지 않음
- `gate <atlas> --report <보고서> --prev-report <이전 보고서> --max-new-unit-errors 0 --max-new-failed-units 0`: 전부터 있던 C/C++ 오류는 두고, 새로 생긴 오류와 파싱 실패만 종료 코드 1로 막음
- `migrate --atlas <옛 atlas> --report <그 빌드 보고서> --out <파일>`: 0.5.3 이하 C/C++ 데이터에 `update`와 하네스가 쓰는 `compileConfig.units`를 다시 색인하지 않고 채움. 옵션은 `docs/BUILD-GUIDE.md` 2.8
- `atlas-harness prepare <폴더> --config <v2.toml> --out <사본>`: 저장소 밖을 가리키는 링크가 있는 소스를 `baseline = "prepared"`로 쓸 수 있는 사본으로 만듦. `docs/P4-RSI-GUIDE.md` 2.1
- `build --cache-errors`: `#include`를 찾지 못했거나 파싱에 실패한 C/C++ 번역 단위의 결과도 캐시에 두고 다시 씀
- `build --max-rss <크기>` / `update --max-rss <크기>`: C/C++ 색인의 메모리 소프트 상한(`24G`, `512MiB`, `1.5G`. 단위는 1024의 거듭제곱). Linux에서만 동작하고 다른 OS에서는 경고 후 무시함
- `build --shard K/N --cache-dir <폴더>`: 번역 단위 중 `i % N == K`인 조각만 파싱해 캐시에 넣고 끝남(`0 <= K < N`). 데이터를 쓰지 않고 검사도 하지 않으며, `--report`를 주면 보고서만 씀. 모든 조각이 같은 `--cache-dir`과 같은 빌드 옵션을 써야 하고, 마지막의 평소 `build --cache-dir <폴더>`가 캐시에서 읽어 데이터를 만듦. `--no-cache`, 히스토리 옵션(`--append`, `--commits`, `--last`), C/C++가 아닌 언어와는 함께 쓸 수 없음
- `build --no-code`: 모든 함수의 `code`를 비우고 선언부(`signature`), 정적 지표(`metrics`), 본문 해시(`hash`)만 남김. 모든 언어에서 되고, 언어 브리지를 합친 뒤에 지움. `validate`, `pack`, `diff`, `mcp`(시그니처와 hotspots 지표 포함)는 그대로 되고, `pack`의 화면과 `tui`는 코드 칸이 비어 보임. 이 데이터를 기준으로 한 `update`는 delta도 본문 없이 만듦. 엣지의 분기 조건(`cond`, `sites[].cond`)은 소스의 조건 글자 그대로 남음. 함수 이름, 선언부, 요약, 파일 경로는 남으므로 접근이 제한된 저장소의 데이터는 파일 권한을 소스와 같은 범위로 두고(예: `chmod 640`), 파싱 캐시 폴더(`--cache-dir`)에는 본문이 그대로 있으니 같은 권한으로 둠. 형식은 `docs/DATA-SCHEMA.md` 18장
- `build --no-ir` / `update --no-ir`: Rust와 C/C++의 히스토리 없는 빌드에서 LLVM IR 2차 컴파일(Mono-IR)을 건너뛰는 빠른 색인. 히스토리 옵션(`--commits`, `--last`, `--append`)과는 함께 쓸 수 없음. C/C++는 람다·템플릿 간접 호출을 좁히지 않고, 보고서에 `irComplete: false`가 기록되며 캐시 키가 기본 빌드와 분리됨. IR이 있고 없음에 따라 간접 호출 엣지가 달라지므로 `update`에는 기준 데이터를 만든 `build`와 같은 값을 줌
- `build --fast-pch` / `atlas.toml`의 `[cpp] fast_pch = true`: C/C++ 대규모 저장소에서 공통 프로젝트 헤더 클러스터 PCH를 자동 생성해 콜드 색인을 가속함(기본 `build`는 무손실 재귀 선두 접두어 PCH만 사용). 매크로 격리 검사를 통과한 헤더만 클러스터에 포함하며, PCH 적용 중 오류가 난 TU는 원본 명령으로 1회 자동 재시도함. 캐시 키는 기본 빌드와 분리됨

### 3. `atlas.toml` (선택)

저장소 폴더에 두면 `build`가 읽는다(`--config`로 다른 파일). 모두 선택이고 모르는 키는 오류.

```toml
exclude = ["crates/xtask/"]           # 지도에서 뺄 경로 접두어 (표 머리글보다 앞에 둠)

[repo]
name = "myrepo"                       # 화면에 보일 이름

[[commands]]                          # 어댑터가 못 찾는 진입점
id = "reload"
group = "내부 트리거"
verb = "TIMER"
label = "설정 다시 읽기"
root = "myrepo::config::reload_loop"  # 핸들러 함수 경로

[ui]
start = { command = "GET /health" }   # 처음 열 때 고를 커맨드
samples = ["설정은 어디서 읽나?"]      # 검색 예시

[index]
features = ["self-update"]            # 명령줄의 --features 등이 있으면 그것이 앞섬
```

- 그 밖에 `[policy]`(바뀌면 테스트 전체를 돌릴 경로), `[[couplings]]`(호출 그래프에 보이지 않는 데이터 결합)가 있다. 형식은 `crates/atlas-common/src/config.rs` 맨 위 주석

C/C++ 저장소의 사내 커맨드 등록 함수는 `[[cpp.command_registrars]]`로 알려 준다. 여러 번 쓸 수 있다.

```toml
[[cpp.command_registrars]]            # registry.add("report_timing", "설명", &report_timing_cmd)
function = "app::Registry::add"       # 등록 함수 이름. *는 임의의 문자열
name_arg = 0                          # 커맨드 이름 인자의 위치
handler_arg = 2                       # 핸들러 함수 인자의 위치
```

- 인자 위치는 0부터 센다. 멤버 함수 호출의 `this`는 세지 않는다
- `function`에 `::`가 있으면 이름공간과 클래스를 붙인 한정 이름과, 없으면 함수 이름만 비교한다(어느 이름공간이나 클래스에 있어도 맞음). 여러 항목이 맞으면 먼저 적은 것을 쓴다
- 이름 인자는 문자열 리터럴, 리터럴로 펼쳐지는 `#define`, 괄호나 캐스트(`(char*)"name"`, `static_cast` 등)로 감싼 리터럴, 리터럴로 초기화한 `const char*` 변수를 읽는다. 실행 중에 정해지는 변수, `std::string` 생성자 인자, `const char k[]` 배열은 읽지 않고 `INFO  surfaces: 비리터럴 등록/참조 N건은 정적 추출에서 제외됨`의 N에 더한다
- 인자 위치가 범위를 벗어나거나 핸들러를 저장소 함수로 풀 수 없으면(람다, `std::bind`, 함수 포인터 변수, 색인하지 않은 함수) 메시지 없이 빠지고 N에도 들어가지 않는다
- 찾은 등록은 `base.commands`의 커맨드(`id = "tcl:cmd:<이름>:<파일>:<줄>"`, `group = "Tcl"`, `verb = "CMD"`, `label = <이름>`, `root = <핸들러>`)와 `surfaces`의 `kind = "tcl_command"` 레코드가 된다

### 4. 화면 보기

웹 화면(pack HTML):

- 왼쪽 커맨드 목록: HTTP 라우트, gRPC 메서드, CLI 서브커맨드, 내부 트리거. 커맨드마다 닿는 함수 수와 최대 촌수
- 가운데 탭: 그래프 지도(커맨드 범위와 전체 저장소, crate별 영역, 끌어서 이동, 휠로 확대, 미니맵), 호출 트리(조건 라벨, 함수마다 코드 펼치기), 영향 범위(커밋 비교), 상태 차트(데이터에 있을 때)
- 노드를 누르면 그 함수로 오는 경로와 부르는 쪽이 강조되고, 오른쪽에 함수 상세(커맨드별 촌수, 직접과 간접, 호출 관계, 코드)
- 위쪽 검색: 함수 이름, 경로, 문서 주석(`///`), 요약으로 찾음(BM25). 결과마다 가장 가까운 커맨드와 촌수
- 촌수: 커맨드 핸들러가 1촌이고 가장 짧은 호출 경로의 단계 수. 채널, 별도 태스크(spawn), 네트워크를 건너면 "간접"
- 점선 엣지는 타입으로 확정하지 못한 연결(trait 호출 등). 점선 테두리 노드는 라이브러리가 부르는 trait 구현(`Display::fmt` 등)이라 어느 커맨드에서도 닿지 않아도 버려진 코드가 아님

데스크톱 앱과 터미널:

```
./desktop/target/release/repo-atlas-desktop myrepo.json   # JSON이나 pack HTML을 엶 (빌드는 아래 "데스크톱 앱")
./target/release/repo-atlas tui myrepo.json               # 터미널. ? 키로 키 목록, o 키로 같은 화면을 브라우저로
```

- 터미널 주요 키: Tab으로 칸 옮기기, `t` 호출 트리, `i` 영향 범위, `/` 검색, `c` 코드 전체, `r` 비교할 커밋 고르기, `[` `]` 앞뒤 커밋, `d` 비교 켜고 끄기, `y` 다시 돌릴 테스트의 nextest 명령 복사, `s` 상태 차트, `q` 끝내기

### 5. 커밋 사이의 변화 보기

```
./target/release/repo-atlas build ~/src/myrepo --last 10 --out myrepo.json     # 최근 커밋 10개를 히스토리로
./target/release/repo-atlas build ~/src/myrepo --append myrepo.json            # 그 뒤 새 커밋만 붙임 (CI용)
./target/release/repo-atlas diff myrepo.json                                   # 마지막 커밋의 영향 범위와 다시 돌릴 테스트
./target/release/repo-atlas diff myrepo.json --base <sha> --head <sha> --format json
```

- 히스토리는 커밋마다 임시 worktree에서 다시 색인하므로 커밋 수만큼 오래 걸린다. `--jobs N`은 N개를 동시에 색인(메모리도 N배)
- 화면은 마지막 커밋을 바로 앞 커밋과 비교한 상태로 열린다. 바뀐 함수, 영향받는 커맨드와 경로, 다시 돌릴 테스트가 보임

### 6. 상태 차트 (선택)

TLA+ statechart 산출물(`SPEC.tla`, `graph.dot`, `report.md`)과 action에서 구현 함수로 가는 `trace.json`이 있으면 `build ... --statechart <폴더>`로 넣는다. 이미 만든 데이터에는 `build --data myrepo.json --statechart <폴더>`. 형식은 `docs/BUILD-GUIDE.md` 4장, 예시는 `fixtures/statechart-strata/`.

### 7. 막힐 때

| 증상 | 확인할 것 |
|---|---|
| `rust-analyzer`를 찾지 못함 | `rustup component add rust-analyzer`, PATH |
| 색인이 실패하거나 함수가 거의 없음 | 대상 폴더에서 `cargo check --all-targets`가 통과하는지, build.rs에 필요한 도구(`protoc` 등) |
| 커맨드가 없거나 적음 | 위 "자동으로 찾는 프레임워크"에 없는 것이면 `atlas.toml`의 `[[commands]]`. 핸들러를 못 찾은 진입점은 `--report`의 `adapters.inlineHandlers`에 줄로 나옴 |
| feature를 켜야 보이는 코드가 없음 | `--features`나 `[index]` |
| 닿지 않는 함수가 많다는 경고 | 라이브러리가 부르는 trait 구현은 따로 셈(`validate`의 `fn_library_called`). 나머지는 실제로 쓰지 않는 코드이거나 매크로, `cfg` 아래 코드 |
| 메모리가 모자람 | rust-analyzer가 큰 저장소에서 7~9GB를 씀. `--jobs`는 1로 |

## 명령과 옵션

```
cargo build --release
./target/release/repo-atlas validate fixtures/strata/atlas-data.json
./target/release/repo-atlas diff fixtures/strata/atlas-data.json      # 마지막 커밋의 영향 범위와 테스트
./target/release/repo-atlas pack fixtures/strata/atlas-data.json      # repo-atlas.html 생성
./target/release/repo-atlas tui fixtures/strata/atlas-data.json       # 터미널에서 보기 (? 키로 도움말)
./target/release/atlas-harness triage myrepo.json --mode perf         # 리팩터링·성능 최적화 후보 큐(triage/run)
./scripts/check.sh                                                    # CI와 같은 확인 전부
```

실제 저장소에서 만들기:

```
./target/release/repo-atlas build ~/src/mdbook --out mdbook.json      # rust-analyzer scip으로 색인한 뒤 추출하고 검사
./target/release/repo-atlas pack mdbook.json --out mdbook.html
```

- Rust 1.99.1 (`rust-toolchain.toml`이 고정). 정답 파일 확인에 Node 18 이상
- 뷰어를 고칠 때만: `rustup target add wasm32-unknown-unknown`, `cargo install wasm-bindgen-cli --version 0.2.130 --locked`
- `validate --format json`: 검사 결과를 JSON으로 출력 (CI용). 종료 코드는 0 통과, 1 데이터 오류, 2 사용법이나 파일 문제
- `diff --base <sha> --head <sha>`: 두 커밋 비교. sha는 앞부분만 적어도 됨. 기본은 마지막 커밋과 그 바로 앞 커밋. 출력은 판정, 걸린 규칙, 영향받는 커맨드와 경로, 다시 돌릴 테스트와 이유, `cargo nextest` 명령
- `diff --format json`: 정답 파일(`golden/diffs.json`)의 비교 항목 형식에 `nextest` 명령 문자열을 더한 것 (CI용)
- `build <폴더>`: cargo workspace에서 데이터를 만든다. 대상은 `cargo check --all-targets`가 통과하는 상태여야 하고, `rust-analyzer`가 PATH에 있어야 함(이 저장소의 툴체인에는 컴포넌트로 들어 있음). `--scip <파일>`은 이미 만든 색인을 씀, `--report <파일>`은 수치 보고서를 JSON으로 씀, `--name`은 화면에 보일 이름. 폴더에 `atlas.toml`이 있으면 읽음(`--config`로 다른 파일)
- `build`는 저장소 밖 trait의 구현 메서드(`impl Display`의 `fmt` 등)에 trait 경로(`libTrait`)를 적음. 라이브러리 코드가 부르는 함수라서 validate, 웹 화면, `tui`는 어느 커맨드에서도 닿지 않는 함수를 "라이브러리가 부르는 구현"과 나머지로 나눠 보이고, `fn_unreachable` 경고는 나머지만 셈. 자세한 것은 `docs/DATA-SCHEMA.md` 3장과 8장
- `build --last <N>`, `build --commits <A..B>`: 커밋 히스토리를 넣음. 기준 커밋과 그 뒤 first-parent 커밋마다 임시 worktree에서 다시 색인하므로 커밋 수만큼 오래 걸림. 대상 폴더는 git 저장소여야 함
- `build --append <파일> [--to <커밋>]`: 히스토리가 있는 데이터에 마지막 커밋 뒤 first-parent 커밋만 색인해 붙임(CI용). 결과는 `--commits`로 한 번에 만든 것과 같음. `--out`이 없으면 그 파일을 고쳐 씀. 거부하는 경우와 새 커밋이 없을 때는 `docs/BUILD-GUIDE.md` 2.7
- `build --statechart <폴더>`: TLA+ statechart 산출물(`SPEC.tla`, `graph.dot`, `report.md`)과 `trace.json`으로 상태 차트를 넣고, 구현 함수가 없거나 어느 커맨드에서도 닿지 않는 action을 보고함. 데이터만 있으면 `build --data <파일> --statechart <폴더>`. 화면에 `상태 차트` 탭이 생김(같은 두 상태 사이 전이는 서로 다른 쪽으로 휘어 그림). 형식은 `docs/BUILD-GUIDE.md` 4장
- `build --features <a,b>`, `--all-features`, `--no-default-features`: 이 cargo feature로 색인함(옵션이 없으면 기본 feature). rust-analyzer와 그것이 빌드 스크립트에 돌리는 `cargo check`에 넘기고, 데이터의 `index`와 보고서, 요약에 적음. `atlas.toml`의 `[index]`로도 주고 명령줄이 앞섬. 히스토리와 `--append`도 같은 설정으로 색인하고, `--append`는 기존 데이터와 설정이 다르면 거부함(`docs/BUILD-GUIDE.md` 2.7)
- `build <폴더> --lang cpp`, `--compile-commands <파일>`: C/C++ 저장소에서 만듦(`--lang`이 없으면 폴더를 보고 고름). `--jobs <N>`은 번역 단위를 나눠 파싱할 프로세스 수(기본 코어 수, 16까지). `atlas.toml`의 `[cpp]`에 `compile_commands`, `cmake_args`, `build_dir`, `exclude`. 히스토리 옵션(`--commits`, `--last`, `--append`)은 Rust와 같고 커밋마다 필요할 때만 configure함. 파싱 결과 캐시(`--cache-dir`, `--no-cache`)로 바뀌지 않은 번역 단위는 다시 파싱하지 않음. `diff`는 C/C++ 데이터에서 ctest 명령을 보임. `--scip`, feature 옵션은 받지 않음. `docs/BUILD-GUIDE.md` 2.8
- `build --no-code`, `build --shard K/N`, `cdb generate|audit|slice|units`: 본문 없는 데이터, 캐시를 나눠 채우기, `compile_commands.json` 만들기, 점검, 자르기. 위 "C/C++ 저장소"
- `cache prune [--dry-run] [--all] [--cache-dir <폴더>] [--format json]`: 더는 읽지 않는 C/C++ 파싱 캐시 항목(옛 형식, 실행 파일 해시가 든 v0.7 열쇠, 옛 추출 버전)과 PCH 매니페스트를 지움. `.pch`, 뒤 판이나 다른 libclang의 항목, 임시 파일, 캐시가 아닌 파일은 남김. `--all`은 `.pch`와 지금 쓰는 것까지 지우고, 캐시 파일이 아닌 것이 섞여 있으면 아무것도 지우지 않음
- `cache stats|verify|inspect`(v0.9.0): 캐시를 고치지 않고 크기와 남은 PCH(`stats`), 깨진 항목(`verify [--deep]`, 있으면 종료 코드 1), 번역 단위마다 캐시가 맞지 않는 까닭(`inspect <폴더> --compile-commands <파일>`)을 보임
- `ingest-coverage <atlas> --input <파일|폴더> [--format auto|json|llvm-cov|lcov] -o <coverage.json>`: 테스트 커버리지를 사이드카로 만듦. LCOV는 v0.9.0부터 읽음. 테스트가 없는 함수에는 MCP가 그 까닭(`zeroTestsReason`)을 답함
- `ingest-profile <atlas> --input <파일>… -o <metrics.json>`: 프로파일을 지표 사이드카로 만듦. `perf script` 텍스트(RHEL 8의 perf 4.18 포함)와 Valgrind 3.16의 DHAT v1(`aps`)도 읽음. `--root <함수|커맨드>`는 그 함수 아래의 호출 사슬만 집계함(`folded`, `perf script`, `firefox`, `dhat`). `folded`·`perf-script`에서는 외부 리프 상위 3개 심볼(`externalCallees`, v0.10.0)을 함께 기록함. `perf.data` 바이너리를 주거나 유효한 기록이 0건인 입력이 있으면 사이드카를 쓰지 않고 종료 코드 2
- `update <기준 파일> <저장소> --out <delta.json>`: 기준 데이터와 지금 작업 트리의 차이만 담은 delta를 만듦. Rust와 C/C++ 데이터에서 되고(기준 데이터의 언어를 따름), `--no-ir`는 기준을 만든 `build`와 같은 값으로 줌. `mcp --delta`와 `diff-data --delta`가 읽음. 형식은 `docs/DATA-SCHEMA.md` 12장
- `build --jobs <N>`: 히스토리(`--commits`, `--last`, `--append`)에서 커밋 N개를 동시에 색인함(기본 1). 커밋마다 따로 색인하므로 결과는 같고, rust-analyzer가 N개 떠서 메모리도 N배(uv에서 하나에 약 7GB). 히스토리용 임시 worktree는 대상 저장소의 target 폴더를 같이 써서 의존성의 빌드 스크립트와 proc-macro를 커밋마다 다시 빌드하지 않음
- `pack --out <파일>`: 출력 경로. 기본은 현재 폴더의 `repo-atlas.html`
- `pack --encoding json`: 데이터를 압축 없이 넣음 (디버깅용)
- `tui <파일>`: 터미널 화면. 왼쪽부터 커맨드 목록, 가운데 칸(호출 트리 또는 영향 범위), 선택한 함수(촌수, 경로, 호출하는 곳과 대상, 바뀐 코드, 코드). 웹 화면처럼 마지막 커밋을 바로 앞 커밋과 비교한 상태로 열림. `r`로 비교할 커밋을 고르고, `o`로 같은 커맨드, 함수, 비교 구간의 웹 화면(그래프 지도)을 브라우저로 엶(처음 한 번 임시 폴더에 패킹함, `BROWSER`로 브라우저 지정). 키보드로만 다루고, 폭이 110칸보다 좁으면 한 칸씩 보임. `?`로 키 목록. 비교 구간을 바꾸면(히스토리에서 고르기, `[` `]`, `d`) 계산은 다른 스레드에서 하고, 그동안 머리줄에 "계산 중"이 보이며 다른 키도 받음. 계산 중에 구간을 또 바꾸면 새 계산을 바로 시작하고 앞 계산은 다음 단계에서 멈춤. 계산 중에 옮긴 커서(커맨드 목록, 트리, 함수 칸, 영향 범위)는 결과가 와도 같은 커맨드, 경로, 링크에 남음. 데이터에 상태 차트가 있으면 `s`로 상태, 전이와 구현 함수, 구현 함수가 없는 action, 버그 경로를 봄. 전이나 함수에서 Enter를 누르면 구현 함수를 가장 많이 품은 커맨드의 호출 트리로 가고, 그 전이의 구현 함수에 `[action]` 표시가 붙음
- `node scripts/watch.mjs`: 공개 저장소 아홉(`watch/targets.json`. Rust 넷: mdbook, rust-playground, tokio-console, rustypaste. C/C++ 다섯: lz4, leveldb, ninja, curl, rocksdb)을 고정한 커밋에서 `build`로 돌리고 수치를 `watch/baseline.json`과 비교함. 종료 코드는 0 기준 안, 1 바뀐 수치, 2 오류. `--update`로 기준을 다시 씀. CI는 `.github/workflows/watch.yml`(손으로 돌릴 때만). 자세한 것은 `docs/BUILD-GUIDE.md` 7장
- `pack --template viewer/template.html`: 실행 파일 안의 뷰어 대신 저장소의 템플릿과 `viewer/dist/`를 씀. 템플릿을 고친 뒤 다시 빌드하지 않고 확인할 때

뷰어(`viewer/template.html`, `viewer/dist/`)와 글꼴은 빌드할 때 실행 파일에 들어간다. 템플릿을 고쳤으면 `cargo build`로 다시 빌드한다.

### MCP 서버 (에이전트용)

```
./target/release/repo-atlas mcp myrepo.json --report myrepo.report.json      # 데이터 하나
./target/release/repo-atlas mcp --data main=a.json --data rel=b.json         # 여러 데이터를 이름 붙여 한 서버에
```

- stdio MCP 서버(한 줄에 JSON-RPC 메시지 하나). 도구는 읽기 전용 11개: `atlas_search`(함수 찾기), `atlas_trace`(한 함수나 여러 함수의 호출자, 피호출자, 커맨드에서의 경로), `atlas_path`(두 함수 사이의 경로와 그 길의 분기 조건), `atlas_symbol`(함수 레코드), `atlas_graph_diff`(두 데이터의 그래프 차이), `atlas_coverage`(그래프 합계와 풀리지 않은 호출), `atlas_impact`(바꿀 때 닿는 범위와 위험 점수), `atlas_tests_for`(닿는 테스트), `atlas_hotspots`(먼저 리팩터링할 함수 순위), `atlas_refs`(타입, 필드, 전역 변수, 열거자, 매크로를 참조하는 함수), `atlas_smells`(구조적 코드 스멜 아홉 가지: `god_function`, `hub`, `module_cycle`, `duplicate`, `unreached`, `global_state`, `nested_loop`, `loop_hot_op`, `redundant_call`)
- 선택 파일: `--report`(빌드 보고서), `--delta`(`update`가 만든 개인 작업 공간), `--coverage`(`ingest-coverage`), `--metrics`(`ingest-profile`, `ingest-history`). 파일이 바뀌면 다음 호출부터 다시 읽음
- `--repo <폴더>`: 지금 체크아웃. 답의 함수마다 그 파일이 색인 때와 같은지(`freshness`: `unchanged`, `modified`, `unknown`)를 호출마다 파일을 읽어 데이터의 `fileHashes`와 비교해 알림
- `--data NAME=PATH`를 되풀이하면 데이터마다 슬롯이 생김. 도구의 `snapshot` 인자로 슬롯을 고르고(없으면 첫 슬롯), 답의 `snapshot.name`이 답한 슬롯을 말함. 사이드카 옵션과 `--repo`는 첫 슬롯에만 적용되고, `atlas_graph_diff`는 `baseSnapshot`, `headSnapshot`으로 두 슬롯을 비교함
- 도구별 인자와 답, 사이드카 형식은 `docs/DATA-SCHEMA.md` 12~17장

### atlas-harness (리팩터링·성능 에이전트 하네스)

```
./target/release/atlas-harness triage myrepo.json --mode struct                         # 후보 큐를 JSON으로
./target/release/atlas-harness triage myrepo.json --mode perf --metrics metrics.json --exclude-prefix vendor/
./target/release/atlas-harness run ~/src/myrepo --mode struct --agent claude --atlas myrepo.json
./target/release/atlas-harness run ~/src/myrepo --mode perf --agent codex --model <이름> --bench-bin mybin
./target/release/atlas-harness run ~/src/myrepo --mode struct --agent-cmd "my-agent --stdin"
./target/release/atlas-harness run ~/src/myrepo --mode struct --agent claude --resume   # 끊긴 실행을 이어서
./target/release/atlas-harness report ~/src/myrepo                                      # 마지막 실행의 결과 표
./target/release/atlas-harness status ~/src/myrepo                                      # 실행이 어디까지 갔는지 (읽기만 함)
```

- `triage <atlas.json> --mode struct|perf [--metrics <metrics.json>] [--limit <N>] [--exclude-prefix <경로>]…`: 고칠 후보 함수를 골라 JSON으로 냄. `struct`는 `god_function`, `hub`, `duplicate` 스멜과 hotspot 상위, `perf`는 프로파일 상위 함수(`--metrics`: `repo-atlas ingest-profile`이 만든 사이드카)와 `nested_loop`, `loop_hot_op`, `redundant_call` 스멜. `--limit` 기본 10. `--brief`는 후보마다 근거와 가설, 부수 효과, 테스트를 붙이고 `--format markdown`은 같은 내용을 문서로 냄
- `run <저장소> --mode struct|perf --agent claude|codex|agy [--model <이름>] [--effort low|medium|high|xhigh|max] [--atlas <atlas.json>] [--resume]`: 후보마다 git worktree에서 에이전트를 돌리고 게이트 넷을 통과한 변경만 커밋함. 저장소의 작업 트리는 건드리지 않음. `--atlas`가 없으면 `--atlas-cmd`(기본 `repo-atlas build .`)로 만듦. 대상은 cargo workspace, 또는 `repo.lang`이 `c`나 `cpp`인 데이터의 CMake 저장소
- `--agent claude|codex`는 그 worktree의 기준 데이터로 `repo-atlas mcp`를 에이전트에 붙여 띄움(`repo-atlas`가 PATH에 있어야 함). `agy`는 MCP 없이 프롬프트 파일을 읽게 함. 다른 에이전트나 직접 만든 래퍼는 `--agent-cmd "<명령>"`: 셸(`sh -c`, Windows는 `cmd /C`)로 worktree에서 실행하고 프롬프트를 표준 입력으로 줌. `--agent`와 `--agent-cmd`는 하나만 줌
- `--resume`: `<저장소>/.atlas-harness/log.jsonl`의 마지막 실행을 그 worktree에서 이어 감. 이미 끝난 후보(커밋됨, 마지막 게이트인 전체 테스트와 그래프 비교에서 실패, 시도 횟수를 다 씀)는 건너뜀
- `run`의 그 밖 옵션: `--max-attempts`(기본 3), `--target <함수 id>`, `--readonly-prefix`, `--test-cmd`, `--extra-check`. `--mode perf`는 `--bench-bin`(hyperfine), `--bench-cmd`, C/C++의 `--gbench`(google/benchmark) 중 하나로 고치기 전후를 재고, `--min-speedup-pct`(기본 5)만큼 빨라지지 않은 변경은 버림
- `report <저장소|log.jsonl> [--run <branch>]`: 실행 기록에서 후보별 표(시도 수, 결과, 커밋이나 실패한 게이트, 속도 향상, 메모리, 걸린 시간)와 요약을 Markdown으로 냄. `--run`이 없으면 마지막 실행
- `status <저장소|상태 폴더> [--run <ID>] [--format text|json]`(v0.9.0): 실행이 남긴 파일만 읽어 어디까지 갔는지 보임. `run --config <설정> --progress-jsonl <파일>`은 진행 이벤트를 JSONL로 씀. 둘 다 holdout은 드러내지 않음. `docs/P4-RSI-GUIDE.md` 4
- `triage`와 `run`의 `--coverage <coverage.json>`(v0.9.0): `repo-atlas ingest-coverage`가 만든 사이드카의 테스트를 후보와 프롬프트에 씀
- v2 하네스 처리량·수율 확장(v0.10.0): 스트리밍 트리 복사/해시/동결, `execution.compiler_cache_dir`(`ccache`), `execution.fast_test`, `rsi.build_concurrency`, `rsi.carry_over_on_error`, `rsi.reprofile_on_promote`, `externalCallees` 컨텍스트 노출. `docs/P4-RSI-GUIDE.md` 2.7
- v2 운영·비용·학습 확장(v0.11.0–v0.12.0): `atlas-harness init`, `execution.agent_timeout_seconds`, 스트리밍 `agent.log`, MCP `--metrics`/`--coverage` 자동 연동, `.git` 격리, `--effort`, `rsi.max_cost_usd`·`rsi.max_tokens` 및 예산 상향 `--resume`, 결정론적 diff-digest 학습 메모리, v2 탈진 후보 필터링·토너먼트 전략 로테이션. `docs/P4-RSI-GUIDE.md` 2.8–2.9

## 데스크톱 앱 (`desktop/`)

같은 웹 화면을 OS의 웹뷰(Linux WebKitGTK, macOS WKWebView, Windows WebView2)로 띄우는 Tauri 2 앱. 페이지는 `repo-atlas pack`이 만드는 것과 같고, 계산도 웹뷰 안의 WebAssembly 엔진이 한다. Tauri가 가져오는 crate가 400개가 넘어서 `desktop/`은 따로 workspace를 두고, 루트의 `cargo build`와 `check.sh`에는 들어가지 않는다.

```
sudo apt install libwebkit2gtk-4.1-dev libxdo-dev                      # Debian, Ubuntu
cargo build --release --manifest-path desktop/Cargo.toml
./desktop/target/release/repo-atlas-desktop fixtures/strata/atlas-data.json
./scripts/check-desktop.sh                                            # 형식, clippy, 빌드
```

- 여는 파일: atlas JSON(검사한 뒤 메모리에서 패킹) 또는 `repo-atlas pack`이 만든 HTML. 인자가 없으면 창에서 고르고, 창에 끌어다 놓아도 열림. 열지 못하면 이유를 창에 보임
- 파일 메뉴: 열기(Ctrl+O, 파일을 고르는 화면으로 감), 최근 파일(마지막으로 연 8개, 없어진 파일은 흐리게), 다시 불러오기(Ctrl+R, 보고 있는 파일을 다시 읽음), 끝내기(Ctrl+Q)
- 최근 파일 목록은 앱 설정 폴더(Tauri의 `app_config_dir`, Linux는 `~/.config/dev.repo-atlas.desktop/recent.json`)에 JSON으로 둠. 인자, 끌어다 놓기, 최근 파일로 연 파일이 들어감. 고르는 화면의 "파일 열기" 단추로 고른 파일은 웹뷰가 경로를 주지 않아 들어가지 않음
- 페이지는 앱 주소(`atlas://localhost/`, Windows는 `http://atlas.localhost/`)로 메모리에서 내보냄
- JSON 파일에서 만든 페이지는 OS 캐시 폴더(Tauri의 `app_cache_dir`, Linux는 `~/.cache/dev.repo-atlas.desktop/pages/`)에 파일 경로마다 하나씩 둠. 같은 파일(경로, 크기, 수정 시각)을 같은 빌드의 앱으로 다시 열면 읽기, 검사, 패킹을 건너뜀. 키가 달라진 페이지는 그 경로를 다시 열 때 지움. 폴더는 페이지 16개, 1GB를 넘지 않게 가장 오래전에 쓴 페이지부터 지움(시험용으로 `REPO_ATLAS_CACHE_PAGES`, `REPO_ATLAS_CACHE_BYTES`). 폴더를 지워도 됨
- 설치 파일(`.deb`, `.dmg`, `.msi`)은 만들지 않음. Linux에서만 빌드하고 확인함
- `REPO_ATLAS_PROBE`, `REPO_ATLAS_PROBE_OUT`: 시험용. 페이지마다 스크립트를 돌리고, 값이 나오면 그 값과 시각을 파일에 쓰고 끝냄

## 뷰어의 계산 엔진

뷰어는 `crates/atlas-engine`을 WebAssembly로 컴파일해 쓴다(`crates/atlas-wasm`). 데이터는 엔진이 들고, `viewer/src/engine.ts`는 화면이 묻는 함수, 엣지, 커맨드를 하나씩 받아 화면이 쓰는 객체로 바꾼다. 줄 단위 코드 비교(`lineDiff`)만 TypeScript에 남아 있다.

화면 코드는 `viewer/src/app/`(TypeScript strict, Solid). 상태는 `store.ts`의 signal이고, 패널(커맨드 목록, 커맨드 머리글, 함수 상세, 영향 범위, 히스토리, 검색 결과)은 Solid 컴포넌트(`panels.tsx`)로 그린다. 호출 트리(`tree.ts`)와 그래프 지도(`graph.ts`)는 길거나 SVG라서 직접 그리고, `actions.ts`가 다시 그린다. 노드 250개나 엣지 800개를 넘는 지도는 `mapcanvas.ts`가 canvas에 그리고, SVG에는 누르기와 키보드, 설명 풍선을 위한 노드만 남긴다. 묶기는 `viewer/build.mjs`(esbuild, esbuild-plugin-solid)

```
./scripts/build-viewer.sh    # viewer/dist/engine.js, app.js, atlas.wasm
```

- 엔진이나 `viewer/src/`를 고쳤으면 이 스크립트를 돌리고 `viewer/dist/`를 함께 커밋한다. 그래야 `cargo build`에 Node와 wasm 도구가 필요 없다
- 같은 소스면 같은 바이트가 나온다(경로는 `--remap-path-prefix`로 지움). `check.sh`가 다시 만들어 보고 다르면 실패한다
- `pack`은 wasm을 gzip+base64로 넣고, 뷰어는 시작할 때 풀어서 연다
- 데이터는 묶은 형식(`atlas_model::packed`)으로 넣는다. 구조(문자열 표, 열 배열, 나머지는 JSON)가 gzip+base64 하나, 코드 본문은 함수 256개씩 따로 압축한 묶음들. 엔진이 구조를 바로 읽고, 본문 묶음은 그 안의 함수를 처음 보여 줄 때 푼다

## 확인 (`scripts/check.sh`)

- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`
- `scripts/build-viewer.sh`를 다시 돌려 `viewer/dist/`가 그대로인지
- `cargo test`가 보는 것: 해시 사례(`fixtures/hash`), 검사 코드별 사례(`fixtures/validate`), 모든 fixture의 정답 파일(스냅샷, 비교, 검색), 검사를 통과한 데이터는 항상 타입 있는 레코드로 읽힌다는 성질, CLI 종료 코드와 출력
- `node scripts/golden.mjs --check`: 뷰어의 엔진(`viewer/dist/`)이 낸 결과가 정답 파일과 같은지
- oracle: 방금 빌드한 `repo-atlas`로 이 저장소 자신의 데이터를 만들고(추출이 60초를 넘으면 실패) `node scripts/oracle.mjs`가 rustc MIR의 workspace 직접 호출이 그 데이터의 엣지에 모두 있는지 대조함

CI는 `.github/workflows/ci.yml`(PR과 `main` 푸시): Linux에서 `check.sh`, 라이선스 고지 확인, `scripts/eval_ab.test.py`. Windows에서 `cargo test --workspace`. macOS(`macos-15`)에서 `repo-atlas`와 `atlas-harness`의 릴리스 빌드. Linux에서 `check-desktop.sh`.

릴리스는 `.github/workflows/release.yml`: `vX.Y.Z` 태그를 푸시하면 `repo-atlas`와 `atlas-harness`를 담은 6개 플랫폼 아카이브(`x86_64`/`aarch64-unknown-linux-gnu`, `x86_64`/`aarch64-pc-windows-msvc`, `aarch64`/`x86_64-apple-darwin`)를 GitHub Release와 npm(`@bitefoundry/repo-atlas`)에 올림. Linux 실행 파일은 `cargo-zigbuild`로 glibc 2.28을 타깃해 AlmaLinux 8 / RHEL 8 이상에서 돎(`scripts/verify-glibc.mjs` 및 `almalinux:8` 컨테이너 스모크 검증 포함). Linux와 macOS 실행 파일은 DWARF만 떼고 함수 심볼 표(Linux는 `.symtab`)를 남겨 프로파일러가 함수 이름을 보여 주며, Windows의 PDB는 GitHub Release에 `repo-atlas-<태그>-<타깃>-symbols.zip`으로 따로 올림. 손으로 돌리면(`workflow_dispatch`) 게시 없이 빌드·검증만 함.

## 라이선스 고지

실행 파일(`repo-atlas`, `repo-atlas-desktop`)과 pack HTML에 들어가는 남의 것과 그 라이선스는 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)에 있다. 글꼴(JetBrains Mono, Space Grotesk, OFL-1.1, 본문은 `vendor/fonts/OFL.txt`), 화면 스크립트에 묶인 npm 패키지(solid-js 등), crate 목록.

- `node scripts/third-party-notices.mjs`: `cargo metadata`(두 workspace와 wasm 대상), `viewer/package-lock.json`, 글꼴 파일의 name 표에서 다시 만듦. 의존성을 바꾸면 돌림
- `node scripts/third-party-notices.mjs --check`: 파일이 지금 의존성과 다르면 실패

## 정답 파일

- 계산(촌수, diff, 영향 범위, 테스트 선택, 검색)의 구현은 `crates/atlas-engine` 하나. 뷰어는 같은 코드를 WebAssembly로 돌린다
- `cargo run -p atlas-engine --example golden`: `fixtures/<이름>/golden/` 아래 정답 파일을 새로 씀. 엔진 동작을 일부러 바꿨을 때만 돌리고, 바뀐 정답은 diff로 확인한 뒤 `scripts/build-viewer.sh`로 뷰어 엔진도 다시 만듦
- 정답 파일이 있는 fixture는 일곱 개: `strata`(손으로 쓴 예시), `synth-small`(합성 함수 120개, 커밋 8개), `extract-mini`, `extract-svc`, `extract-chan`(추출기가 만든 데이터), `cpp-synth`(손으로 만든 C++ 데이터), `statechart-strata`(상태 차트). `synth-small`은 strata에 없는 경우를 담음: 함수 삭제, 커맨드 추가와 삭제, 공백만 바뀐 수정, 공통 유틸, 데이터 결합으로만 닿는 커맨드
- `node scripts/make-validate-cases.mjs`: 검사 코드별 사례를 다시 만듦. 기대 코드는 이 스크립트에 손으로 적고, `cargo test`가 검사기와 대조
- `node scripts/rehash.mjs <파일>`: 해시 규칙을 바꾼 뒤 데이터의 해시를 다시 계산

## 규모 확인

```
cargo run --release -p atlas-model --example synth -- /tmp/synth.json   # 함수 5.6만, 엣지 20만, 커밋 100 (109MB)
/usr/bin/time -v ./target/release/repo-atlas validate /tmp/synth.json
cargo run --release -p atlas-model --example validate_time -- /tmp/synth.json   # 검사만(파싱 뺀 것)의 시간
/usr/bin/time -v ./target/release/repo-atlas diff /tmp/synth.json --format json > /dev/null
node scripts/scale-real.mjs --work ~/scale   # 큰 실제 저장소(uv, Rust 59만 줄)를 받아 단계마다 시간과 최대 메모리를 잼
node scripts/scale-real.mjs --work ~/scale --target qdrant   # 두 번째 대상(qdrant, actix-web와 tonic, Rust 59만 줄). protoc이 있어야 함
```

MCP 서버의 속도와 크기:

```
python -B scripts/eval_perf.py --exe target/release/repo-atlas --atlas myrepo.json \
    --report myrepo.report.json --iters 20 --out perf.json
# startup=70.3ms rss=11.3MB search_p95=0.3ms trace_p95=0.2ms symbol_p95=0.2ms refs_p95=0.1ms smells=n/a ms_per_tu=n/a peak_rss=n/a
```

- 재는 것: 데이터 크기(바이트, 함수와 엣지 수, `refs`가 차지하는 비율, `noCode`), 서버 시작 시간(실행부터 `initialize`와 `tools/list`의 답까지)과 서버 프로세스의 상주 메모리(Linux `/proc`, Windows `GetProcessMemoryInfo`, 그 밖에는 없음), 서버가 `tools/list`로 알려 주는 모든 도구의 지연 시간(첫 호출 `coldMs`, 그 뒤 `p50Ms`, `p95Ms`). 도구가 9개인 예전 실행 파일에서도 됨
- 서버가 읽은 바이트(Linux `/proc/<pid>/io`, 그 밖에는 `null`): 시작할 때 `startupReadBytes`, 도구마다 첫 호출 뒤의 합계 `readBytesTotal`과 호출당 `readBytesPerCall`. `validateMs`는 같은 데이터에 `repo-atlas validate`를 돌린 시간
- 게이트(걸리면 종료 코드 1): `--gate-io`는 `readBytesTotal`이 0보다 큰 도구가 있을 때(`--report`를 주면 `atlas_coverage`는 뺌), `--gate-startup-io`는 `startupReadBytes`가 데이터 크기의 2.5배를 넘을 때(`build`가 쓴 JSON에만 씀), `--gate-latency`는 `atlas_search`, `atlas_trace`, `atlas_symbol`, `atlas_refs`의 p95가 10ms를 넘거나 서버 시작이 `validateMs`의 1.5배를 넘을 때(큰 데이터와 릴리스 빌드용)
- `--report`(C/C++ `build --report`)를 주면 단계별 시간, 번역 단위당 파싱 시간(`msPerTu`), 빌드의 최대 메모리도 적음
- 한 줄 요약과 JSON을 냄. `--out`이 없으면 JSON은 stdout, 요약은 stderr. Python 3 표준 라이브러리만 씀. 종료 코드 2는 서버를 못 띄웠거나 답이 끊겼거나 `validate`·Linux I/O 카운터 읽기가 실패한 것

`scale-real.mjs`는 고정한 커밋을 이 저장소 밖에 받고 `build`, `validate`, `pack`, 히스토리와 `--append`, 터미널(`timing` example), headless Chromium, 데스크톱 앱을 차례로 재서 표를 보임. `watch/large/<대상>-expected.json`이 있으면 진입점을 그 목록과 맞춤. `--steps jobs --jobs 2`는 히스토리를 `--jobs 2`로 다시 만들어 견주고, `--steps index`는 rust-analyzer 설정마다 색인 시간과 데이터를 견줌. `--features <a,b>`는 모든 `build`에 같은 feature 옵션을 넘기고 결과를 따로 씀(`docs/BUILD-GUIDE.md` 7.6). 결과와 측정값은 `docs/archive/RESULT-rust-10.md`의 10-3(uv)과 `docs/archive/RESULT-rust-11.md`의 11-3(qdrant)

## 폴더

| 경로 | 내용 |
|---|---|
| `crates/atlas-model` | 데이터 형식, 본문 해시, 커밋 재생, 검사 |
| `crates/atlas-engine` | 최단 경로, 촌수, diff, 영향 범위, 테스트 선택, 검색, 그래프 지도에 그릴 것(400개에서 자르기, crate로 접기). 정답 파일을 쓰는 example |
| `crates/atlas-layout` | 그래프 지도의 계층 배치: 층, 교차 줄이기, crate 영역 열, 엣지 경로 |
| `crates/atlas-extract` | 추출: SCIP 색인, `cargo metadata`, 소스(syn)에서 함수, 호출과 trait 엣지, 테스트, 공통 유틸을 만들고, 어댑터로 커맨드(axum, actix-web, tonic 단항과 스트리밍, clap, wasm_bindgen, 주기 작업 TIMER)와 경계 엣지(mw, spawn, chan, net), 조건 라벨을 붙임 |
| `crates/atlas-cpp` | C/C++ 추출: 컴파일 명령 찾기와 CMake configure, CMake File API 타깃, libclang으로 함수, 직접·가상·간접 호출, LLVM Mono-IR로 되찾는 템플릿·람다 호출, 암시적 소멸자, 진입점 어댑터(HTTP, gRPC, CLI, 시험, 공개 API, `main`), 비호출 참조(`refs`), `semHash`/`semLines`/`depHash`, 호출 지점의 `loopDepth`, 파싱 캐시와 히스토리, Python·Tcl 다리 |
| `crates/atlas-go` | Go 추출(tree-sitter-go) |
| `crates/atlas-py` | Python 추출 |
| `crates/atlas-tcl` | Tcl 추출 |
| `crates/atlas-ts` | TypeScript, JavaScript 추출 |
| `crates/atlas-cli` | `repo-atlas` 실행 파일: `build`, `validate`, `diff`, `diff-data`, `tui`, `pack`, `mcp`, `update`, `gate`, `cdb`, `cache`, `ingest-coverage`, `ingest-profile`, `ingest-history` |
| `crates/atlas-harness` | `atlas-harness` 실행 파일: 후보 큐(`triage`), worktree에서 에이전트를 돌리고 게이트를 통과한 변경만 커밋(`run`), 실행 결과 표(`report`), 진행 상태(`status`) |
| `crates/atlas-pack` | 오프라인 HTML 한 장 만들기(뷰어, 엔진, 데이터, 글꼴). `pack`과 데스크톱 앱이 같이 씀 |
| `crates/atlas-tui` | 터미널 화면(ratatui). 키 입력별 화면 정답 파일은 `tests/screens/`, 다시 쓰기는 `UPDATE_SCREENS=1 cargo test -p atlas-tui` |
| `crates/atlas-wasm` | 뷰어용 엔진 바인딩. 결과는 데이터 안 레코드의 위치로 돌려줌 |
| `desktop/` | 데스크톱 앱(Tauri 2). 따로 workspace, `Cargo.lock`도 따로 |
| `viewer/template.html` | 화면의 HTML과 CSS. 저장소 데이터 없음 |
| `viewer/src/` | 엔진 어댑터(`engine.ts`), 데이터 타입(`schema.ts`), 화면(`app/`). TypeScript strict |
| `viewer/dist/` | 빌드 결과: `engine.js`, `app.js`, `atlas.wasm`. 커밋함 |
| `fixtures/strata/` | 예시 데이터 (가상), 검색 질문, 정답 파일 |
| `fixtures/synth-small/` | 합성 데이터와 정답 파일 (`synth` example로 만듦: `-- fixtures/synth-small/atlas-data.json 120 8`) |
| `fixtures/extract-mini/` | 추출 고정 사례: 작은 workspace(axum, clap, tokio), `atlas.toml` 예시, 정규화한 색인, 정답 데이터와 정답 파일. `cargo run -p atlas-extract --example mini-index`로 다시 만듦 |
| `fixtures/extract-svc/` | 어댑터 고정 사례: tonic gRPC 서버(단항과 스트리밍 메서드, 주기 작업)와 actix-web 앞단(생성 코드를 커밋해 protoc 없이 빌드), 정규화한 색인, 정답 데이터와 정답 파일. `cargo run -p atlas-extract --example svc-index`로 다시 만듦 |
| `fixtures/extract-generic/` | 엣지 규칙 고정 사례: 표준 라이브러리만 쓰는 workspace. 일반화 함수의 dyn 엣지 좁히기와 `?`에서 `From` 구현으로 가는 엣지를 `tests/generic.rs`가 확인. 정규화한 색인. `cargo run -p atlas-extract --example generic-index`로 다시 만듦 |
| `fixtures/extract-clap/` | clap derive 이름 고정 사례: 표준 라이브러리만 쓰는 workspace(derive 이름만 흉내 낸 `clap-shim`). 중첩 서브커맨드, flatten, 여러 곳에서 쓰는 enum, argv[0]로 고르는 커맨드 줄 둘을 `tests/clap.rs`가 확인. 정규화한 색인. `cargo run -p atlas-extract --example clap-index`로 다시 만듦 |
| `fixtures/extract-builder/` | clap 빌더 이름 고정 사례: 표준 라이브러리만 쓰는 workspace(빌더 API 이름만 흉내 낸 `clap-shim`). 정의와 분기의 중첩, 다른 함수의 분기, `if let … subcommand_matches` 사슬, 표로 부르는 묶음, argv[0]로 고르는 커맨드 줄 둘을 `tests/builder.rs`가 확인. 정규화한 색인. `cargo run -p atlas-extract --example builder-index`로 다시 만듦 |
| `fixtures/extract-mcp/` | MCP 어댑터 고정 사례: 표준 라이브러리만 쓰는 workspace. 직접 만든 JSON-RPC 서버, `#[serde(tag = "method")]` enum으로 받는 서버, rmcp 꼴의 도구 라우터(속성 매크로는 아무것도 바꾸지 않는 로컬 proc-macro)와 손으로 만든 라우트(rmcp 타입은 `tools/sdk.rs`의 흉내). `tests/mcp.rs`가 확인. 정규화한 색인. `cargo run -p atlas-extract --example mcp-index`로 다시 만듦 |
| `fixtures/cpp-core/` | C/C++ 고정 사례: CMake 프로젝트(라이브러리 하나, C++ 실행 파일, C 실행 파일), 표준 라이브러리만. 가상 함수, 오버로드, 템플릿, 람다, `static` 함수, 한정한 호출. 손으로 쓴 정답(`expected.json`)을 `crates/atlas-cpp/tests/core.rs`가 컴파일 명령과 CMake configure 두 길로 대조 |
| `fixtures/cpp-mini/` | C/C++ 고정 사례: 표준 라이브러리만 쓰는 CMake 프로젝트(C 라이브러리 타깃 하나, C++ 타깃 셋). 클래스와 가상 함수, 오버로드, 템플릿, 람다, `std::thread`, 함수 포인터 표, argv 분기, `extern "C"` API, 시험 매크로 흉내. 손으로 쓴 정답 `expected.json`, 대조는 `scripts/cpp-compare.mjs`. 공개 저장소 정답은 `watch/cpp/` |
| `fixtures/cpp-synth/` | C++ 데이터 고정 사례: 손으로 만든 `lang: cpp` 데이터(CMake 타깃 다섯, 커밋 셋)와 엔진 정답 파일, 터미널 화면 파일. 화면 말("타깃")과 C/C++ 코드 강조를 확인 |
| `fixtures/cpp-indirect/` | C/C++ 간접 엣지 고정 사례(C2-1): 함수 포인터와 그 표, 콜백, `std::function`, 스레드(`spawn`), 큐와 조건 변수(`chan`), 주기 스레드. 손으로 쓴 정답 `expected.json` |
| `fixtures/cpp-tests/` | C/C++ 시험과 공개 API 고정 사례(C2-2): gtest, Catch2, doctest 흉내 헤더, CTest, `extern "C"` API, 신호 처리기. 손으로 쓴 정답 |
| `fixtures/cpp-cli/` | C/C++ CLI 고정 사례(C2-3): getopt, argv 분기, 커맨드 표, CLI11과 cxxopts 흉내 헤더. 손으로 쓴 정답 |
| `fixtures/cpp-precise/` | C/C++ 정확도 고정 사례(C3-2): 멤버 포인터를 거친 가상 호출, 값 객체, 클래스 안 `friend` 연산자, 템플릿 안의 의존 호출, 매크로 본문의 호출, 소멸자. 손으로 쓴 정답 |
| `fixtures/cpp-http/` | C/C++ HTTP와 gRPC 고정 사례(C2-4): cpp-httplib, Crow, Drogon, Boost.Beast, gRPC 흉내 헤더. 손으로 쓴 정답 |
| `fixtures/cpp-history/` | C/C++ 히스토리 고정 사례(C3-1): `make-repo.sh`가 `steps/`의 파일로 커밋 다섯의 git 저장소를 만듦(본문 변경, 헤더 변경, 문서만, 새 파일과 `CMakeLists.txt` 변경). 커밋마다 손으로 쓴 정답(configure 여부, 다시 파싱할 번역 단위 수, 바뀐 함수, 영향, 시험, 판정, ctest 명령) `expected.json` |
| `fixtures/statechart-strata/` | 상태 차트 고정 사례: strata 기준 스냅샷 사본, 손으로 쓴 statechart 산출물과 `trace.json`(`statechart/`), 정답(`expected.json`)과 정답 파일 |
| `fixtures/hash/`, `fixtures/validate/` | 해시 정규화 사례, 검사 코드별 사례 |
| `scripts/lib/hash.mjs` | 함수 본문 해시의 JS 구현 (검사 사례 생성용) |
| `scripts/golden.mjs` | 뷰어 엔진과 `hash.mjs`를 정답 파일과 대조 |
| `watch/questions/` | 검색 질문 세트(질문마다 정답 함수)와 적중률 스크립트 `eval.mjs`. 지금 것은 에이전트가 쓴 임시 세트 |
| `scripts/build-viewer.sh` | `viewer/dist/` 만들기 |
| `scripts/check.sh` | 확인 명령 묶음 |
| `scripts/check-desktop.sh` | 데스크톱 앱의 형식, clippy, 빌드 |
| `scripts/watch.mjs`, `watch/` | 실제 저장소 감시: 대상 목록, 기준 수치, 비교 스크립트 |
| `scripts/scale-real.mjs` | 큰 실제 저장소의 단계별 시간과 메모리 측정 |
| `scripts/eval_perf.py` | MCP 서버의 시작 시간, 메모리, 도구별 지연 시간과 데이터 크기 측정 |
| `.github/workflows/ci.yml` | PR과 `main` 푸시의 CI: Linux `check.sh`, Windows 시험, macOS 빌드, 데스크톱 확인 |
| `.github/workflows/release.yml` | 태그 푸시로 Linux, Windows, macOS 실행 파일 아카이브를 만들어 GitHub Release에 올림 |
| `.github/workflows/watch.yml` | 실제 저장소 감시 CI(손으로 돌릴 때만) |
| `vendor/` | JetBrains Mono, Space Grotesk 라틴 글꼴 (OFL-1.1, 본문은 `vendor/fonts/OFL.txt`) |
| `CHANGELOG.md` | 릴리스별 변경 내역과 호환성 안내 |
| `THIRD-PARTY-NOTICES.md` | 라이선스 고지 (아래 "라이선스 고지") |
| `scripts/third-party-notices.mjs` | `THIRD-PARTY-NOTICES.md` 만들기 |
| `docs/DATA-SCHEMA.md` | 데이터 형식 |
| `docs/BUILD-GUIDE.md` | 실제 저장소로 만드는 방법 |
| `docs/OS-SUPPORT.md` | 지원 OS와 플랫폼별 참고 |
| `docs/AGENT-PROMPT.md` | MCP `instructions`를 전달하지 않는 하네스의 에이전트에 붙여 넣는 프롬프트: 도구 선택, 답을 읽는 규칙, 리팩터링 검증 순서 |
| `docs/skills/repo-atlas/` | 에이전트 스킬(`SKILL.md`): MCP 서버 띄우기, 리팩터링 순서, 해석 규칙, `atlas-harness`, HTML 지도 명령 |
| `docs/archive/` | 과거 개발 단계별 계획·결과·RCA 기록 |

## 템플릿을 고치면서 보기

템플릿은 파일로 바로 열면 데이터가 없다는 안내만 나온다. http로 띄우면 데이터를 따로 읽는다.

```
python3 -m http.server 8000
# http://localhost:8000/viewer/template.html?data=../fixtures/strata/atlas-data.json
```

이 방식은 글꼴을 CDN에서 받으므로 글꼴만 인터넷이 필요하다. 엔진은 `viewer/dist/atlas.wasm`을 읽는다. 오프라인 확인은 패킹한 파일로 한다.
