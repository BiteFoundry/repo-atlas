# Rust 15단계 계획: Windows 실행과 실제 저장소 둘에서 나온 수정

StackBite Rust workspace와 BiteFoundry obsidian을 Windows에서 지도로 만들어 본 검토(`docs/REVIEW-stackbite-obsidian-20261127.md`, 이하 검토)에서 Rust 추출기와 공통 부분(`build`, `pack`)에서 고칠 것을 다룬다. 항목 번호(W1, A1 …)는 검토의 번호이고, 근거와 잰 값은 검토에 있다. 줄 번호는 `1aa2d8d` 기준이다.

- 범위 밖: C/C++(`atlas-cpp`)은 C3 계획(`docs/PLAN-cpp.md`)이 다룸. 대상 저장소 쪽 일(검토 T3 obsidian 코드 정리, T4 앱 7개 일괄 지도)도 넣지 않음
- 데이터 형식: `repo-atlas/1`은 바꾸지 않음. 보고서(`*.report.json`)와 `workspace.json`에 선택 항목만 더함
- 진행: 14단계처럼 묶음마다 worktree에서 나란히 하고 main에 차례로 옮김(4장). 결과는 `docs/RESULT-rust-15.md`
- 잴 곳: 고정 사례와 Linux 데이터(mdBook, uv, qdrant, 감시 넷)는 지금까지의 개발 VM. StackBite, obsidian, Windows 스모크는 이 Windows 11 PC

## 1. 지금 상태

| 항목 | StackBite | obsidian |
|---|---|---|
| Windows `build` | W1 로컬 수정 없이는 파일 0, 함수 0 | 실행 파일 커맨드 0. examples 함수 11개와 시험 헬퍼 23개가 그래프에 섞임 |
| `pack` | CRLF로 받은 템플릿에서 실패 | 같음 |
| 커맨드 | 12. 모두 실행 파일 `main`이고 그중 2개는 시험용 | 60(CLI 28, HTTP 15, MCP 17). TUI 진입점 없음 |
| 닿지 않는 함수 | 3,066 / 22,394 | 561 / 891 |
| dyn 엣지 | 3,003. 기본 구현이 있는 trait 메서드 216개에서는 0 | 0 |
| chan 엣지 | 26 | 0. 채널 메시지 타입은 5개 |
| 보고서 | 어느 프로그램에도 링크되지 않는 crate 6개(함수 508) | `unmatchedRequests` 4, `testsWithoutEntry` 1, `noDefinition` 87 |

obsidian 수치는 W1을 고치기 전 실행 파일로 만든 것이다. 커밋하지 않은 로컬 수정이 두 clone에 있고, 15-1은 이것을 가져와 시험과 함께 커밋한다.

- W1: StackBite 작업 폴더(`WorkStackBite-merge/repo-atlas-20261127/repo-atlas`)의 `crates/atlas-extract/src/index.rs`. `:160`과 `:218`에서 `relative_path.replace('\\', "/")`
- W3: `C:\Users\user\source\repo-atlas`의 `crates/atlas-pack/src/lib.rs`. 템플릿의 `\r\n`을 `\n`으로 바꾼 뒤 자리를 찾음

## 2. 여섯 묶음

| 묶음 | 검토 | 내용 | 고치는 곳 |
|---|---|---|---|
| 15-1 Windows에서 돌리기 | W1~W5 | SCIP 경로의 `\`, 0개 결과를 일찍 알림, CRLF 템플릿, rust-analyzer 찾기, Windows 스모크 | `index.rs`, `config.rs`, `lib.rs`(대조 수), `atlas-pack`, `atlas-cli/src/build.rs`, `.gitattributes`, 새 `scripts/smoke.sh`, 고정 사례 색인 examples |
| 15-2 trait 기본 구현 | A1 | 기본 구현이 있는 trait 메서드 호출도 override로 dyn 엣지 | `index.rs`(판정 함수), `lib.rs`의 trait 호출 세 곳, `fixtures/extract-generic` |
| 15-3 진입점 | E1, N2 | clap `Option<Commands>`의 `None` 분기를 커맨드로. 시험만 부르는 실행 파일은 `시험 도구` 그룹 | `adapters.rs`의 clap derive 부분, `lib.rs`의 `bin_commands`, `fixtures/extract-clap` |
| 15-4 보고서와 시험 지원 crate | N1, N3~N5 | dev 의존으로만 쓰이는 crate를 시험 지원 코드로. 보고서 칸 나누기와 닿는 함수 비율 | `workspace.rs`, `lib.rs`(`Role`, `count_calls`, 보고서), `adapters.rs`의 요청 대조 부분 |
| 15-5 채널 | A2의 1~4 | `select!` 안의 호출, SCIP 타입으로 메시지 타입 찾기, `watch` 수신 | `syntax.rs`, `adapters.rs`의 채널 부분, 새 `fixtures/extract-chan` |
| 15-6 다시 재기 | M1, T1, T2 | 15-1~15-5를 옮긴 뒤 두 저장소를 다시 재고, `diff` 시험 선택을 재고, 16단계 결정 자료를 모음 | 결과 문서만. 코드는 고치지 않음 |

## 3. 묶음별 할 것과 끝난 기준

### 15-1 Windows에서 돌리기 (W1~W5)

할 것

1. W1: 색인 입구(`Index::from_bytes`)에서 `relative_path`의 `\`를 `/`로 바꿈(로컬 수정). 그 뒤의 비교(`package_of`, `bin_commands`, examples와 benches 빼기, `tests/` 판정, `test_module_dir`, `shared_dirs`, `target_of`, `bin_of`)는 모두 `/` 경로를 받음. `Config::excluded`(`config.rs:157`)는 사용자가 `\`로 적은 `exclude`도 맞도록 비교 전에 바꿈
2. W2: 추출 첫 단계에서 색인 문서 N개 중 workspace 패키지 폴더에 드는 것 M개를 셈. M이 0이면 그 사실과 맞지 않은 경로 셋을 보이고 실패. N과 M은 `build` 요약과 보고서에 늘 적음. `validate`의 `cmd_none`은 그대로 둠(`build`가 먼저 막음)
3. W3: `.gitattributes`를 둠(`* text=auto eol=lf`, `*.scip *.wasm *.woff2 *.png binary`). `pack`의 `page()`가 템플릿의 CRLF를 LF로 바꾼 뒤 자리를 찾음(로컬 수정)
4. W4: 기본값 `rust-analyzer`가 rustup 프록시 오류(`Unknown binary 'rust-analyzer'`)로 실패하면 `rustup run 1.99.1 rust-analyzer`, 그다음 `rustup toolchain list`에서 rust-analyzer 컴포넌트가 있는 툴체인 차례로 다시 함. 쓴 명령을 요약과 보고서에 적음. 어디에도 없으면 `rustup component add rust-analyzer` 명령을 보임. `--rust-analyzer`를 준 경우는 지금처럼 그것만 씀
5. W5: `scripts/smoke.sh`. 외부 crate를 받지 않아도 되는 고정 사례 하나를 임시 폴더에 git 저장소로 만들고 커밋 둘을 쌓은 뒤 `build --last 2`, `validate`, `pack`, `diff`를 차례로 돌림. Linux와 Windows(Git Bash)에서 같은 스크립트. 히스토리 worktree와 `core.hooksPath=/dev/null`(`build.rs:319`)이 Git for Windows에서 되는지도 이것으로 확인. `tui`와 데스크톱은 범위 밖
6. 고정 사례 색인 examples(`crates/atlas-extract/examples/*-index.rs` 7개)는 색인에 홈 경로가 남았는지 `HOME`으로만 봄. Windows에서 만들 때를 위해 `USERPROFILE`도 봄

시험

- `fixtures/extract-mini`의 색인을 읽고 시험 안에서 `relative_path`의 `/`를 모두 `\`로 바꿔 추출한 데이터가 `atlas-data.json`과 바이트 단위로 같음. extract-mini에는 하위 crate 셋, `tests/store.rs`, 실행 파일 둘이 있어 `package_of`, 시험 전용 판정, "통합" 분류, 실행 파일 커맨드를 함께 봄. 색인 파일은 고치지 않음
- examples 빼기: extract-mini에 `examples/` 파일 하나를 더하고 색인을 다시 만듦. 데이터는 그대로
- `Config::excluded`에 `\` 경로
- W2: 모든 경로를 workspace 밖 폴더로 바꾼 색인이 실패하고, 문구에 경로 예시가 있음
- W3: CRLF로 바꾼 템플릿으로 `pack`한 결과가 LF 템플릿의 결과와 바이트 단위로 같음

끝난 기준

- Linux 데이터(고정 사례 정답 파일, mdBook, uv, qdrant, 감시 넷)는 바이트 단위로 그대로. 이 묶음은 Linux 데이터를 바꾸지 않아야 함
- `.gitattributes`를 넣은 뒤 `git add --renormalize .`이 바꾸는 파일이 없음
- Windows에서 `core.autocrlf=true`로 새로 clone한 폴더에서 `scripts/check.sh`와 `scripts/smoke.sh` PASS. 안 되는 단계가 있으면 이유를 적고, 이 묶음에서 고칠지 16단계로 넘길지 정함
- obsidian: `bin:bitefoundry-obsidian` 커맨드가 생김. examples 함수 0. `tests/vault_e2e.rs` 헬퍼가 그래프에서 빠지고 통합 시험이 "통합". 닿는 함수 비율을 재서 적음(검토의 추정 84~85%와 견주기만 하고 기준으로 쓰지 않음)
- obsidian `build`가 `--rust-analyzer` 없이 됨(대상 폴더 기본 툴체인에 rust-analyzer가 없는 지금 상태 그대로)
- StackBite: 로컬 수정으로 만든 검토 1장 수치와 같음

C/C++과 겹치는 곳: `.gitattributes`는 저장소 전체(C/C++ 소스와 고정 사례 포함)에 걸린다. C3-4(Windows와 macOS)를 맡은 쪽과 넣는 때를 맞춘다. W2와 W4는 Rust 경로(`--lang rust`)만 고친다.

### 15-2 trait 기본 구현 (A1)

할 것

- trait 메서드인지를 SCIP kind(`Kind::TraitMethod`)가 아니라 소유자로 판정함. 심볼에서 메서드 부분을 뗀 소유자(`…/CoordinatorHost#`)의 kind가 `Kind::Trait`이면 trait 메서드. `Index`에 판정 함수 하나를 두고 `lib.rs:400`(일반화 코드 좁히기의 자리 모으기), `:457`, `:461`이 함께 씀
- 기본 구현으로 가는 `call` 엣지는 그대로 두고(override하지 않은 타입이 그것을 씀) override마다 `dyn` 엣지(inferred)를 더함. 일반화 코드 좁히기(`generic::narrow`)와 링크 규칙(`linkable`)도 그대로 적용
- 기본 구현이 있는 연관 함수(`T::m()`, `self` 없음)의 SCIP kind를 확인해 결과 문서에 적음

고정 사례

- `fixtures/extract-generic`에 기본 구현이 있는 trait 메서드, override 둘, override하지 않는 구현 하나를 더함. 일반화 함수와 `&dyn`으로 각각 부름. 기대 엣지는 기본 구현으로 `call`, override 둘로 `dyn`. 일반화 호출은 넘긴 타입의 override만
- 색인은 `cargo run -p atlas-extract --example generic-index`(rust-analyzer 1.99.1)

끝난 기준

- 고정 사례 정답과 같음
- StackBite: 닿지 않던 override 251개가 닿음. 새로 생긴 dyn 엣지 무작위 50개를 BUILD-GUIDE 6장 방법으로 판정해 95% 이상(건너뜀은 따로 셈)
- obsidian: dyn 엣지 수. 여전히 0이면 기본 구현이 있는 trait 메서드가 몇 개인지
- Linux 데이터: 커맨드와 진입점 정답(uv 90, qdrant 224, 감시 넷)은 그대로. 엣지, 닿지 않는 함수 수, mdBook 정답 파일, 감시 기준 수치가 바뀌면 바뀐 것마다 이유. 감시 대상의 새 dyn 엣지는 층화 표본으로 판정

### 15-3 진입점 (E1, N2)

할 것

- E1: 서브커맨드 `match`에 `None` 분기가 있고 형제 분기가 맨 위 `Subcommand` enum의 `Some(…)`이면 그 분기를 커맨드로 만듦(`adapters.rs:1548-1683`)
  - 이름은 실행 파일 이름. 서브커맨드 id는 그 뒤에 단어가 붙으므로 겹치지 않음. 그룹은 `CLI`
  - 핸들러와 인라인 판정은 지금의 분기 규칙(`arm_handler_shared`)
  - 설명은 `#[derive(Parser)]`의 `about`, 없으면 핸들러 문서 주석의 첫 문장
  - 검토가 낸 안 중 핸들러 경로의 낱말(`tui`)로 그룹을 `TUI`로 고르는 것은 넣지 않음. 함수 이름으로 종류를 정하지 않는 지금 규칙과 맞지 않음. TUI로 묶어 보이려면 `atlas.toml`로 함
  - 넣지 않는 꼴: `if let Some(c) = cli.command { … } else { … }`, `cli.command.unwrap_or(…)`. 실제 저장소에서 보이면 그때 더함
- N2: 시험 코드에서만 `CARGO_BIN_EXE_<이름>`으로 부르는 실행 파일은 그룹을 `시험 도구`로 바꿈. 함수와 커맨드는 그대로 남음. 커맨드 목록에서 숨기거나 아래로 내리는 화면 변경은 16단계

고정 사례: `fixtures/extract-clap`에 `Option<Commands>`와 `None` 분기, 시험만 부르는 실행 파일과 그것을 `env!("CARGO_BIN_EXE_…")`로 부르는 통합 시험을 더함

끝난 기준

- 고정 사례 정답과 같음
- obsidian: 서브커맨드 없는 실행이 커맨드가 되고 핸들러가 `obsidian_cli::tui::run_tui`
- StackBite: 커맨드 12개 중 2개(`stackbite-outer-host-test-fixture`, `stackbite-pty-test-fixture`)가 `시험 도구`
- uv 90, qdrant 224, 감시 넷 그대로이거나 바뀐 것마다 이유

### 15-4 보고서와 시험 지원 crate (N1, N3~N5)

할 것

- N1: `cargo metadata`에서 dev 의존도 읽어 `workspace.json` 패키지의 선택 항목으로 둠. 지금 `deps`는 일반 의존만 담고, 이 항목이 없는 옛 workspace 파일은 지금처럼 읽음
  - 실행 파일, cdylib, staticlib 타깃이 없고 workspace 안에서 dev 의존으로만 쓰이는 crate의 함수는 시험 지원 코드(`Role::TestOnly`)로 둠
  - workspace 안에서 아무도 의존하지 않는 라이브러리 crate는 보고서 `unreached`에서 따로 셈(workspace 밖에서 쓰는 라이브러리). RESULT-rust-11 9장의 닫힌 세계 규칙 문제와 뿌리가 같지만 이번에는 세기만 함
- N3: 클라이언트 요청 대조(`adapters.rs:1908-1934`)에서 URL 글자에 바깥 호스트가 있는 요청은 `externalRequests`로, URL을 글자로 읽지 못해 경로가 빈 요청은 `unknownUrlRequests`로 셈. `unmatchedRequests`에는 저장소 안 라우트와 맞출 수 있는데 못 맞춘 것만 남음
- N4: 진입 함수가 없는 시험 중 저장소의 `const`, `static`, 타입을 참조하는 것을 `testsConstOnly`로 셈. `testsWithoutEntry`의 뜻은 그대로이고 그 안의 몫으로 둠
- N5: `callSites.noDefinition` 중 `#[derive]`가 만든 impl의 메서드(심볼의 impl trait가 derive할 수 있는 표준 trait이고, 그 타입 정의에 그 derive가 있는 것)를 `noDefinitionDerived`로 셈. `unresolvedCalls`와 `unresolvedCallRatio`의 정의는 그대로
- 닿는 함수 수와 비율을 보고서에 둠(`reached`, `reachedRatio`). 검토 T4의 품질 기준이 쓰는 값

N4와 N5는 기존 칸을 바꾸지 않고 몫을 더하는 쪽으로 정했다. 감시 기준 수치(`unresolvedCallPct`)와 검사 경고(`test_entry_empty`)가 그대로 남는다.

끝난 기준

- obsidian: `unmatchedRequests` 4가 `externalRequests`와 `unknownUrlRequests`로 나뉨. `testsConstOnly` 1. `noDefinition` 87 중 `noDefinitionDerived` 수
- StackBite: dev 의존으로만 쓰이는 crate 5개의 함수가 그래프에서 빠지고, `stackbite-workbite-terminal-view`는 따로 셈. 닿지 않는 함수 수의 변화
- Linux 데이터: N1이 데이터를 바꾸는 저장소마다 이유. 그 밖에는 보고서에 더한 칸만 바뀜. 감시 `adapters.*`(허용 범위 0)가 바뀌면 이유와 함께 기준 수치를 다시 만듦
- `docs/BUILD-GUIDE.md` 6장과 보고서 칸 설명

### 15-5 채널 (A2의 1~4)

할 것

1. `tokio::select!`, `futures::select!`의 토큰을 최상위 `,` 단위로 나눠 `pat = future [, if guard] => body` 분기로 읽음(`biased;`, `else =>` 포함). `future`와 `body`를 `syn::Expr`로 파싱해 호출과 조건 방문에 넣음(`syntax.rs`). 조건 라벨은 `select: events_rx.recv()`, `select: physics_tick.tick() if graph_animating` 꼴
2. 메시지 타입을 SCIP에서 얻음. 보내는 쪽은 `send` 인자 자리의 지역 심볼 시그니처, 받는 쪽은 receiver 식(`self.rx`, `events_rx`)의 필드나 지역 심볼 시그니처의 제네릭 인자. 본문 글자 정규식(`adapters.rs:1875`)은 시그니처를 얻지 못할 때만 씀. `()`를 보내는 채널은 신호 채널로 따로 셈
3. `RECV_NAMES`(`adapters.rs:101-107`)에 `changed`, `wait_for`, `borrow`, `borrow_and_update`를 더함. SCIP 심볼이 tokio `watch::Receiver`의 메서드일 때만
4. `std::thread::Builder::new().name(…).spawn(move || …)` 안의 `tx.send(…)`가 spawn 엣지와 chan 엣지로 붙는지 확인
- 넣지 않는 것: 로컬 TCP IPC(A2의 5). 16단계까지 `atlas.toml`의 `[[couplings]]`로 이음

고정 사례: 새 `fixtures/extract-chan`. extract-mini처럼 판을 고정한 tokio로 `select!` 루프, 필드에 둔 Receiver, 변수를 보내는 `send`, `()` 신호 채널, `watch`, `thread::Builder`를 씀

끝난 기준

- 고정 사례 정답과 같음
- obsidian: 메시지 타입 다섯(`CoreEvent`, `SyncCommand`, `FsSignal`, `ReaderMsg`, `FocusTarget`)마다 chan 엣지가 생겼는지, 안 생겼으면 이유. `unknownMessages` 변화
- StackBite: chan 26의 변화. 새 chan 엣지 판정
- Linux 데이터: `select!` 안 호출로 늘어난 call 엣지와 호출 지점 수, chan 엣지 변화마다 이유. 새 chan 엣지는 모두 판정(층화 표본이 chan을 전부 뽑음)

### 15-6 다시 재기와 16단계 자료

15-1~15-5를 main에 옮긴 뒤 한다. repo-atlas 코드도 대상 저장소도 고치지 않는다.

1. StackBite와 obsidian을 다시 만들고 검토 1장 표를 새 값으로 채움. 다음 단계의 기준
2. M1 `diff` 시험 선택: 검토 7장 방법대로 StackBite lane 커밋 5~10개에서 (a) `repo-atlas diff`가 고른 시험, (b) `select_tests.py`가 고른 crate의 시험 수, (c) 일부러 넣은 회귀에서 실패하는 시험 중 (a)가 놓친 것을 견줌. 놓친 것 0이 먼저이고, 그다음이 고른 수. 걸린 시간과 메모리를 적음
3. E3 자료(검토 T1, T2): `--config`로 대상 폴더 밖에 둔 `atlas.toml`을 줘서 obsidian TUI 진입점과 허브, StackBite 하위 명령 몇 개(`agent_cli/command_pages.json`에서)를 `[[commands]]`로 적음. 커맨드별 지도가 실행 파일 하나보다 쓸모 있는지 적음
4. E2 자료: obsidian `inlineHandlers`를 14-1처럼 하나씩 "규칙의 빈틈"과 "그 자리에 쓴 코드"로 나눔

끝난 기준: 위 넷의 표와 판정. 측정 환경(Windows 11, rust-analyzer 판, 대상 커밋, 시간과 메모리를 잰 방법)

## 4. 순서와 같은 파일 나누기

- 15-1을 먼저 main에 옮김. Windows에서 재는 기준은 모두 15-1이 있어야 나옴
- 15-2~15-5는 15-1과 나란히 시작할 수 있음. main에는 15-2, 15-3, 15-4, 15-5 차례로 옮김. 15-2가 앞인 까닭은 정확도 영향이 가장 크고(StackBite override 251개), M1을 그 뒤에 재야 하기 때문
- 15-6은 다섯 묶음을 모두 옮긴 뒤

같은 파일은 함수 단위로 나눈다.

| 파일 | 묶음과 맡는 부분 |
|---|---|
| `crates/atlas-extract/src/index.rs` | 15-1 경로 바꾸기(`from_bytes`), 15-2 trait 메서드 판정 함수 |
| `crates/atlas-extract/src/lib.rs` | 15-1 색인과 workspace 대조 수, 15-2 trait 호출 세 곳(`:400`, `:457`, `:461`), 15-3 `bin_commands`, 15-4 `Role` 정하기와 `count_calls`와 보고서 구조체 |
| `crates/atlas-extract/src/adapters.rs` | 15-3 clap derive(`:1548-1683`), 15-4 요청 대조(`:1908-1934`), 15-5 채널(`RECV_NAMES`, `:1166-1180`, `:1874-1905`) |
| `crates/atlas-extract/src/syntax.rs` | 15-5 `select!` |
| `crates/atlas-extract/src/workspace.rs` | 15-4 dev 의존 |
| 고정 사례 | 15-1 extract-mini, 15-2 extract-generic, 15-3 extract-clap, 15-5 extract-chan(새로) |
| `docs/BUILD-GUIDE.md` | 묶음마다 자기 절(2.2, 2.3, 6장)만 |

## 5. 16단계로 넘기는 것

| 검토 | 무엇 | 넘기는 까닭 | 정할 것이나 먼저 있어야 할 것 |
|---|---|---|---|
| E2 | 여러 문장 분기를 합성 함수로 | 13-2, 14-1, C2가 "이유 있는 인라인"으로 둔 결정을 바꿈 | 15-6의 분류. 합성 함수가 `fn_symbol_missing`에 걸리는지, 분기만 바뀐 커밋의 `diff`와 히스토리, uv와 qdrant 커맨드 수 변화 |
| E3 | 문자열 `match` 어댑터(StackBite), `[[dispatchers]]`(obsidian Action) | 손으로 적은 커맨드가 쓸모 있는지 먼저 봄 | 15-6의 T1, T2 결과 |
| A2의 5 | 로컬 TCP IPC | 직렬화 타입을 맞추는 어댑터가 필요 | 그때까지 `[[couplings]]` |
| A3 | 꺼진 `cfg` 코드 | 싼 안(이름 목록으로 따로 셈)과 큰 안(플랫폼마다 색인해 합침, 형식 변경) 중 고르기 | Windows에서 Linux target 색인이 되는지 |
| U1 | 큰 커맨드 화면, crate 요약 화면 | 화면 설계가 필요 | StackBite launcher(함수 14,077)의 첫 그리기와 클릭 시간 |
| Q1 | `repo-atlas query` | 엔진 `View`에 `callers`, `path_to`, `reach_counts`, `unreached`가 이미 있어 내보내는 일이 대부분. 출력 형식을 정해야 함 | 에이전트가 물을 질문 목록 |
| S1 | 의미 보강을 데이터에 합치기 | repo-atlas에는 보강 결과를 합치는 코드가 없음(`enrich`는 BUILD-GUIDE 2.4와 `docs/skill-draft`에만). 다시 빌드해도 남도록 본문 해시로 합치는 기능이 필요 | 보강 파일 형식 |
| 화면 | 실행 파일 그룹을 아래로, `시험 도구` 그룹 접기 | 웹과 터미널의 화면 정답이 바뀜 | 15-3의 그룹 |
| CI | Windows에서 `check.sh`와 스모크를 도는 CI | `.github/workflows`에는 손으로 돌리는 `watch.yml`뿐이고 `check.sh`를 도는 CI도 없음 | 둘지와 비용 |

T3(obsidian 코드 정리)와 T4(앱 7개 일괄 지도)는 대상 저장소 쪽 일이라 이 계획에 넣지 않는다. T4의 품질 기준이 쓰는 닿는 함수 비율 칸은 15-4가 만든다.

## 6. 규칙

- 14단계와 같음: 2026-11-11 이전 판만(crate, npm), 일반 User-Agent, 남의 저장소 코드는 커밋하지 않음, 잰 것만 씀, stop-slop-ko 검사 WARN 0, `scripts/check.sh` PASS, 커널과 시스템 설정은 바꾸지 않음
- StackBite와 obsidian의 코드, 데이터, 분석 스크립트, 정답 목록은 이 저장소에 넣지 않음. 결과 문서에는 수치와 파일:줄만
- Windows에서 잰 값에는 환경(Windows 11, rust-analyzer 판, 대상 커밋, 시간과 메모리를 잰 방법)을 적음
- 정답 파일이나 감시 기준 수치가 바뀌면 바뀐 곳을 열어 보고 이유를 결과 문서에 씀
- 고정 사례 색인은 rust-analyzer 1.99.1로 만들고 홈 경로가 남지 않았는지 확인함
