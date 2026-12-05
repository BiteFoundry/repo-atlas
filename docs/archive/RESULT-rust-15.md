# Rust 15단계 결과: Windows 실행과 실제 저장소 둘에서 나온 수정

계획: `docs/PLAN-rust-15.md`. 검토: `docs/REVIEW-stackbite-obsidian-20261127.md`. 측정은 2026-11-27, Windows 11 Home(10.0.26200) PC에서 함. Rust 1.99.1, `rust-analyzer 1.99.1 (58cf8f9c 2026-10-13)`. 시각은 KST.

대상은 검토 때와 같음.

- StackBite: WorkBite `6091b182a`의 `apps/stackbite/rust`(workspace crate 36개). `git archive`로 뽑은 사본
- obsidian: `@bitefoundry/obsidian` v0.4.8 `1a18dd4`(crate 1개). 같은 방법으로 뽑은 사본

## 진행

- 바탕 커밋 `91fa842`: `1aa2d8d` 위에 계획과 검토, W1의 SCIP 경로 `\` 바꾸기, W3의 CRLF 템플릿, 고정 사례 색인 예제의 경로 정리. 기준 수치는 이 커밋으로 잼
- 다섯 묶음을 stackbite Seat의 AGY 작업자(Gemini 4 Neon high) 다섯이 각자 git worktree(시작 커밋 `91fa842`)에서 나란히 진행함. 시작 09:19~09:23, 끝 보고 15-2 09:39, 15-1 09:41, 15-3 09:42, 15-4 09:42, 15-5 09:46. 15-2 후속 09:49
- 작업자 질문 둘에 답함
  - 15-3, 착수 전: N2는 Cargo manifest의 구조 정보만 씀(기본 feature로 만들어지지 않고 시험에서 `CARGO_BIN_EXE_`로 부르는 실행 파일). E1의 `None` 분기는 저장소 함수 호출이 있을 때만 커맨드. `syntax.rs`는 구조체에 칸을 더하는 데까지
  - 15-2, 끝난 뒤: 기본 구현 본문의 `self` 호출은 그 메서드를 override한 타입으로 잇지 않음(후속 커밋으로). 표본 정확도가 95%에 못 미치는 것은 받아들임(15-2 절)
- main이 아니라 통합 브랜치 `s15`에 15-1, 15-2, 15-3, 15-4, 15-5 차례로 합침(09:41~09:51). 계획서 4장은 main에 옮긴다고 했지만 main은 같은 PC의 다른 작업 폴더에서 C3 작업이 쓰고 있음. main에는 C3 쪽과 때를 맞춰 옮김(남은 것)
- 합칠 때 충돌 넷. 모두 두 묶음이 같은 구조체나 같은 자리에 칸을 더한 것이고, 둘 다 둠
  - `BuildReport`: 15-1의 색인 대조 수 칸과 15-4의 칸
  - `workspace.rs`: 15-3의 `default_features`와 15-4의 dev 의존
  - `adapters.rs`: 15-4의 URL 분류 함수와 15-5의 채널 함수
  - `tests/report.rs`: 15-4가 새로 쓴 시험의 `Target` 리터럴에 15-3의 `optional_feature`가 없어 컴파일되지 않음
- 15-6은 다섯을 합친 `51493d3`의 release 실행 파일로 같은 Seat 다섯이 나눠 함(10:03~). 다시 재기, M1 앞 절반과 뒤 절반, E3 자료, E2 자료
- 합친 뒤 고친 것 하나(아래). M1에서 찾음
- 13:05쯤 이 PC의 작업 세션이 끊겨 Seat 다섯이 멈춤. M1 앞 절반의 단독 재실행은 다 끝났고, 집계와 이 문서의 M1 절은 Orchestrator가 데이터에서 씀. 남은 일은 Linux 개발 VM에서 이어 감(`docs/HANDOVER-rust-15.md`)
- Linux 개발 VM의 데이터(mdBook, uv, qdrant, 감시 넷)는 이 PC에 없어 재지 못함. 묶음마다 영향을 추정만 함(남은 것)
- StackBite를 색인하는 일은 잠금 두 칸으로 한 번에 둘까지만 돌림. rust-analyzer 하나가 StackBite에 7.8GB까지 씀

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 15-1 Windows에서 돌리기 (W1~W5) | 고정 사례 정답 그대로, `.gitattributes` 뒤 renormalize로 바뀌는 파일 없음, `core.autocrlf=true` 새 clone에서 `check.sh`와 `smoke.sh`, obsidian의 실행 파일 커맨드와 examples·tests 분류, `--rust-analyzer` 없이 build, StackBite 기준과 같음 | 지킴. 고정 사례 정답과 StackBite·obsidian 데이터가 바이트 단위로 같음. 새 clone에서 fmt, clippy, golden, smoke, Rust 시험 통과. `check.sh`의 `build-viewer.sh`는 이 PC에 `wasm-bindgen 0.2.130`과 `viewer/node_modules`가 없어 돌리지 못함 |
| 15-2 trait 기본 구현 (A1) | 고정 사례, StackBite의 닿지 않던 override 251개, 새 `dyn` 엣지 표본 50개 95% | 251개 중 247개가 닿음(넷은 시험에서만 불림). 표본은 건너뜀을 빼고 92.7%라 95%를 못 맞춤. 틀림 3개와 건너뜀 7개가 모두 trait object를 좁히지 않는 기존 규칙에서 나와 받아들임. 기존 `dyn` 엣지의 같은 값은 82.4%(`RESULT-rust-10-edges.md`) |
| 15-3 진입점 (E1, N2) | 고정 사례, obsidian TUI 진입 커맨드, StackBite 시험 도구 둘 | 지킴. obsidian에 `bitefoundry-obsidian` → `obsidian_cli::tui::run_tui`(CLI). StackBite는 `bin:stackbite-outer-host-test-fixture`, `bin:stackbite-pty-test-fixture` 둘만 `시험 도구` |
| 15-4 보고서와 시험 지원 crate (N1, N3~N5) | 기존 칸의 이름·뜻·값 그대로, 새 칸, StackBite testkit | 지킴. 새 칸 8개. StackBite의 dev 의존 전용 crate 5개(함수 420개)가 그래프에서 빠지고, workspace 밖 crate 하나(82개)를 따로 셈 |
| 15-5 채널 (A2의 1~4) | 새 고정 사례, obsidian 메시지 타입 다섯, StackBite 새 `chan` 엣지 전수 판정 | 지킴. obsidian `chan` 0 → 14(타입 넷. `FocusTarget`은 받는 함수가 없음). StackBite 새 `chan` 48개 모두 맞음, 짧은 이름이 같은 타입끼리 잇던 오탐 4개 빠짐 |
| 15-6 다시 재기와 16단계 자료 | 넷의 표와 판정, 측정 환경 | M1 커밋 8개, 회귀 15개. 함수 본문이 바뀐 커밋 다섯의 회귀 11개에서 진짜 놓침 0, 고른 수는 T1 crate의 19~35%. 부르는 함수만 바뀐 커밋(35)과 시험 파일만 바뀐 커밋(3)에서 놓침. E3, E2는 각 절의 판정 |

## 합친 뒤 고친 것: 하위 폴더 workspace의 히스토리

M1의 두 작업자가 10:05, 10:06에 따로 찾음. workspace가 저장소의 하위 폴더에 있으면(StackBite는 WorkBite 저장소의 `apps/stackbite/rust`) `--commits`, `--last`, `--append`가 `could not find Cargo.toml`로 실패함. `walk_chunk`가 임시 worktree에 저장소 전체를 꺼내 놓고 그 루트를 색인했기 때문. 바뀐 파일 목록(`git diff --numstat`)도 저장소 루트에서 본 경로였음.

- `crates/atlas-cli/src/build.rs`: `walk_chunk`가 `git rev-parse --show-prefix`로 하위 폴더를 구해 임시 worktree에서도 그 폴더를 색인. `walk`의 바뀐 파일은 `git diff --numstat --relative`로 workspace 안의 것만, workspace에서 본 경로로
- 시험 `crates/atlas-cli/tests/cli.rs`의 `history_of_a_workspace_in_a_subfolder`: 같은 커밋들을 workspace가 저장소 루트에 있게 만든 저장소와 sha 말고 같은 데이터. 고치기 전 코드에서는 `cargo metadata` 실패로 떨어짐
- `docs/BUILD-GUIDE.md` 히스토리 절에 한 줄
- 커밋 `817e791`. M1은 고치기 전 실행 파일로 이미 시작해서, 커밋마다 하위 폴더만 담은 두 커밋짜리 임시 저장소를 만들어 잼(M1 절). 고친 뒤 확인: `817e791`의 release 실행 파일로 WorkBite를 따로 clone한 사본의 `apps/stackbite/rust`에서 `--commits '9b113358a^1..9b113358a'`를 바로 돌림. 통과(577초). 데이터는 M1이 임시 저장소로 만든 것과 커밋 sha, 날짜 말고 바이트 단위로 같음


## StackBite와 obsidian 전과 후

기준은 바탕 커밋 `91fa842`, 후는 다섯을 합친 `51493d3`. 둘 다 같은 SCIP(`--scip`)으로 잼. 15-6에서 SCIP 없이 끝에서 끝까지 다시 만든 데이터는 `--scip`으로 만든 것과 바이트 단위로 같음(보고서는 `rustAnalyzer` 칸 하나만 다름).

| 항목 | StackBite 전 → 후 | obsidian 전 → 후 |
|---|---|---|
| 그래프 crate | 35 → 30 | 1 → 1 |
| 파일 (색인 문서 / workspace에 드는 문서) | 1,906 (1,969 / 1,922) | 46 (47 / 47) |
| 함수 | 22,394 → 21,974 | 857 → 857 |
| 엣지 `call` / `dyn` / `spawn` / `chan` | 48,929 / 3,003 / 173 / 26 → 48,248 / 3,351 / 162 / 70 | 1,681 / 0 / 27 / 0 → 1,680 / 0 / 28 / 14 |
| 추론 엣지 (비율) | 3,062 (0.0587) → 3,454 (0.0666) | 0 → 14 (0.0081) |
| 커맨드 | 12 (실행 파일 12) → 12 (실행 파일 10, 시험 도구 2) | 61 → 62 (CLI 28 → 29) |
| 테스트 (진입 함수 없음 / 그중 상수·타입만 씀) | 9,098 (138 / -) → 9,098 (228 / 38) | 279 (16 / -) → 279 (16 / 1) |
| 닿는 함수 | 19,328 (86.31%) → 20,089 (91.42%) | 751 (87.63%) → 751 (87.63%) |
| 닿지 않는 함수 (라이브러리 / 그 아래 / 어디서도) | 3,066 (527 / 134 / 2,405) → 1,885 (488 / 124 / 1,273) | 106 (14 / 1 / 91) → 같음 |
| 그중 workspace 밖 crate | - → 82 (`stackbite-workbite-terminal-view`) | - → 0 |
| 호출 지점 (workspace / 외부 / 지역) | 180,588 (60,026 / 114,252 / 3,882) → 178,132 (59,354 / 112,634 / 3,857) | 13,055 (2,414 / 10,437 / 108) → 13,143 (2,447 / 10,490 / 108) |
| 풀지 못한 호출 (심볼 없음 / 정의 없음) | 2,428 (502 / 1,926) → 2,287 (482 / 1,805) | 96 (19 / 77) → 98 (19 / 79) |
| 정의 없음 중 derive로 생긴 것 | - → 1,533 | - → 77 |
| 풀지 못한 호출 비율 | 0.0134 → 0.0128 | 0.0074 → 0.0075 |
| 요약 없음 | 9,518 → 9,270 | 603 → 603 |
| 핸들러 후보 | 15 → 7 | 1 → 1 |
| 인라인 핸들러 | 4 → 4 (모두 `TIMER`) | 10 → 10 (CLI 7, MCP 3) |
| 모르는 메시지 / 신호 채널 | 89 / - → 45 / 9 | 2 / - → 0 / 1 |
| 못 맞춘 요청 / 외부 / URL 모름 | 1 / - / - → 0 / 0 / 1 | 4 / - / - → 1 / 0 / 3 |

검토 1장의 obsidian 수치(함수 891, 커맨드 60, 닿는 함수 37.0%)는 W1 전 실행 파일로 만든 것. W1로 `bin:bitefoundry-obsidian`이 생기고 examples와 `tests/` 헬퍼 34개가 빠져 바탕 커밋에서 이미 87.63%.

SCIP 없이 끝에서 끝까지(`rust-analyzer`는 W4 자동 찾기로 `rustup run 1.99.1 rust-analyzer`)

| | StackBite | obsidian |
|---|---|---|
| `build` | 204.5초(색인 195.4, 추출 8.4), 최대 7,833MB | 34.5초(색인 34.0, 추출 0.4), 최대 2,570MB |
| `validate` | 종료 0, 0.27초, 경고 9,499 | 종료 0, 0.03초, 경고 620 |
| `pack` | 종료 0, 1.24초, HTML 8,514,431바이트 | 종료 0, 0.29초, HTML 1,525,561바이트 |
| 데이터 / 보고서 | 43,244,025 / 225,893바이트 | 1,951,652 / 7,725바이트 |

메모리는 5초마다 `rust-analyzer*`, `cargo*`, `rustc*`, `repo-atlas*` 프로세스의 작업 집합을 더한 값의 최댓값. StackBite는 그중 `rust-analyzer` 하나가 7,775MB. obsidian 값은 그때 따로 돌던 `cargo` 둘(37MB)을 뺀 것.

### T4 품질 기준

| 기준 | StackBite | obsidian |
|---|---|---|
| 닿는 함수 비율 80% 이상 | 지킴 (91.42%) | 지킴 (87.63%) |
| 인라인 핸들러 0 | 못 지킴 (4) | 못 지킴 (10) |
| 풀지 못한 호출 비율 2% 미만 | 지킴 (1.28%. derive를 빼면 0.42%) | 지킴 (0.75%. derive를 빼면 0.16%) |
| `validate` 종료 코드 0 | 지킴 | 지킴 |

남은 인라인 핸들러는 E2 자료에서 하나씩 나눔. StackBite 넷은 `match` 분기가 아니라 `TIMER`이고 그중 셋은 오탐.

### 묶음 사이의 겹침

묶음마다 따로 잰 변화(기준과의 차이)를 더한 값과 합친 뒤의 변화를 견줌. obsidian은 그래프 항목(함수, 엣지, 커맨드, 테스트, 닿는 함수)이 모두 같고 보고서 칸 하나만 어긋남. StackBite는 두 쌍이 겹쳐 어긋남. 엣지 집합과 닿는 함수 집합을 직접 대조해 남는 차이 0까지 설명함.

- 15-2와 15-4: `dyn`, 추론 엣지, 닿는 함수가 따로 더한 값보다 7 적음. 15-2가 만든 `dyn` 537개 중 7개가 15-4가 그래프에서 뺀 testkit 둘(`stackbite-provider-hooks-testkit` 2, `stackbite-terminal-runtime-testkit` 5)의 override로 가는 엣지. 그 끝 함수 7개는 기준에서 어디서도 닿지 않던 함수라 15-2에서는 "새로 닿음", 15-4에서는 "그래프에서 빠짐"으로 두 번 셈
- 15-4와 15-5: StackBite에서 모르는 메시지가 1 덜 줄고 신호 채널이 1 적음. testkit 안의 `()` 신호 채널 하나를 15-4는 빼고 15-5는 신호로 셈. 두 저장소 모두 derive로 생긴 호출이 2 많음. 15-5가 `select!` 안에서 새로 찾은 정의 없는 호출 둘을 15-4가 derive로 셈(obsidian은 `src/daemon.rs:305`, `:306`의 `clone`)


## 15-6 M1: `diff`의 시험 선택

WorkBite에서 `apps/stackbite/rust`를 바꾼 커밋 8개. 앞 절반 넷과 뒤 절반 넷을 Seat 둘이 나눠 잼(10:03~13:10). 계획서의 순서대로 놓친 것을 먼저 보고, 그다음 고른 수를 봄.

### 방법

- 실행 파일은 `51493d3`의 release. 하위 폴더 히스토리 버그(위 절) 때문에 커밋 C마다 `C^1`, `C`의 `apps/stackbite/rust`만 담은 두 커밋짜리 임시 저장소를 만들고 `--commits HEAD~1..HEAD`로 데이터를 만든 뒤 `diff --format json`. 고친 실행 파일로 하위 폴더를 그대로 준 결과와 sha, 날짜 말고 같음(위 절)
- (a) `diff`가 고른 시험. (b) WorkBite `select_tests.py`의 T1, T2가 고른 crate의 시험 수. 지도에 있는 수와, 기준 실행에서 cargo가 실제로 돌린 수를 함께 적음
- (c) 커밋이 바꾼 함수에 회귀를 하나씩 넣고 T1의 `cargo test` 명령 그대로 돌림. `24a1d9dcd`는 바뀐 함수가 지운 것 하나뿐이라, 그 커밋으로 새로 불리게 된 함수와 부르는 함수에 넣음
  - 회귀를 넣지 않은 기준 실행과 견줌. 회귀가 일으킨 실패 = 회귀 실행에서 실패하고 기준 실행에서 통과한 시험
  - 그중 `diff`가 고르지 않은 시험은 회귀를 넣은 채, 또 뺀 채 그 시험만 `--exact --test-threads=1`로 다시 돌림. 회귀를 넣은 채 실패하고 뺀 채 통과하면 진짜 놓침, 아니면 흔들림
- 시간은 벽시계. 메모리는 자기 `repo-atlas` 프로세스 트리(rust-analyzer 포함)의 WorkingSet 합을 5초마다 잼. 뒤 절반의 앞 커밋 셋은 프로세스 트리를 가르지 못해 rust-analyzer 하나의 최댓값을 적음
- 두 절반이 동시에 돌았음. 색인은 잠금 두 칸. 시험이 남긴 자식 프로세스(시험용 `stackbite-managementd.exe`, `stackbite-launcher.exe --room-backend`)가 실행 하나를 16분 붙잡아, 11:38부터는 실행마다 정리함
- 이 PC에서는 회귀가 없어도 실패하는 StackBite 시험이 있음(launcher 39~56개, management 28개, 10개 crate 42개). 소켓 `os error 10035`, 공유 target의 시험용 실행 파일 판 차이, 실제 프로세스 식별, 병렬 실행의 시간 초과. 기준 실행과 단독 재실행으로 뺌

### 커밋별

| 커밋 | 바뀐 파일 | 바뀐 함수 (추가/수정/삭제) | (a) `diff` | 판정 | (b) T1 crate (지도 / cargo) | (b) T2 (지도) | build | 최대 메모리 |
|---|---:|---|---:|---|---|---:|---:|---|
| `9b113358a` | 1 | 6/6/0 | 517 | select | launcher (2,494 / 2,614) | 2,494 | 497.0초 | 8.44 GiB |
| `24a1d9dcd` | 2 | 0/0/1 | **0** | select | launcher (2,472 / 2,593) | 2,472 | 527.2초 | 8.42 GiB |
| `6fd8952b0` | 4 | 0/5/1 | 935 | select | launcher, management (4,858 / 5,074) | 5,944 | 502.4초 | 8.34 GiB |
| `cc4844fc9` | 19 | 7/13/10 | 2,585 | widen (hub `evidence::observe`) | 10개 (7,598 / 7,847) | 8,844 | 499.6초 | 8.81 GiB |
| `25619589f` | 1 | 0/1/0 | 873 | select | launcher (2,480 / 2,601) | 2,480 | 481.8초 | rust-analyzer 하나 8.19 GiB |
| `1e0d898b0` | 5 | 3/15/0 | 217 | select | tui (1,063 / 1,075) | 1,063 | 537.0초 | rust-analyzer 하나 8.62 GiB |
| `069c907b8` | 1 (시험 파일) | 0 | **0** | select | management (2,358 / 2,454) | 5,905 | 519.1초 | PC 전체 합 17.83 GiB만 |
| `88e9b4968` | 14 | 0 | **0** | select | 6개 (6,537 / Windows에서 돌지 않음) | 7,250 | 473.9초 | 8.21 GiB |

- 지도의 시험은 커밋마다 9,097~9,172개
- 고른 시험은 T1 crate 시험(지도)의 19~35%: `6fd8952b0` 19.2%, `1e0d898b0` 20.4%, `9b113358a` 20.7%, `cc4844fc9` 34.0%, `25619589f` 35.2%
- build 시간은 474~537초, 최대 메모리는 8.2~8.8 GiB이고 거의 다 rust-analyzer 몫
- `88e9b4968`의 바뀐 파일 14개는 모두 `#[cfg(unix)]`, `#[cfg(not(windows))]` 시험이거나 `#[cfg(windows)]` import. Windows에서는 컴파일되지 않아 회귀를 넣지 않음

### 회귀

| 커밋 / 회귀 | 넣은 곳 | 넣은 것 | 회귀가 일으킨 실패 | `diff`가 고름 | 못 고름 | 단독 재실행 뒤 진짜 놓침 |
|---|---|---|---:|---:|---:|---:|
| `9b113358a` reg1 | `native_seat_control::effects`의 stop 확정 (`effects.rs:1298`) | `write_finalized: true` → `false` | 8 | 5 | 3 | 0 |
| `9b113358a` reg2 | `native_seat_control::effects`의 세대 비교 (`effects.rs:1035`) | 세대 비교를 끔(`if false && ...`) | 5 | 4 | 1 | 0 |
| `24a1d9dcd` reg1 | `native_owner::runtime::same_state` (커밋이 새로 부르게 한 함수) | 비교 반전 | 20 | 0 | 20 | **20** |
| `24a1d9dcd` reg2 | `owner::descriptor` (부르는 함수만 바뀐 함수) | `same_state` 조건 반전 | 17 | 0 | 17 | **15** |
| `6fd8952b0` reg1 | `placed::fail_placed_request` | `"failed"` → `"pending"` | 10 | 7 | 3 | 0 |
| `6fd8952b0` reg2 | `requests::terminal_request` | `==` → `!=` | 5 | 5 | 0 | 0 |
| `cc4844fc9` r1 | `ResumeMode::as_str` (stackbite-common) | `"shell"` → `"broken_shell"` | 7 | 4 | 3 | 0 |
| `cc4844fc9` r2 | `evidence::observe` (hub 규칙의 함수) | `Running`과 `Gone` 반전 | 32 | 32 | 0 | 0 |
| `25619589f` r1 | `installed::py_text` | 늘 `None` | 25 | 22 | 3 | 0 |
| `25619589f` r2 | `installed::py_text` | 문자열 앞에 `!` | 26 | 23 | 3 | 0 |
| `1e0d898b0` r1 | `CopyMode::bind_body` | `Some(body)` 대신 `None` | 3 | 3 | 0 | 0 |
| `1e0d898b0` r2 | `waiting::reoffer_noting` | 늘 `None` | 3 | 3 | 0 | 0 |
| `1e0d898b0` r3 | `app::owner_epoch_matches` | 조건 반전 | 21 | 20 | 1 | 0 |
| `069c907b8` r1 | 시험 헬퍼 `host_wire_ids::admit` | `close_target` 검사를 뺌 | 0 | – | – | – (시험이 잡지 못한 회귀) |
| `069c907b8` r2 | 시험 헬퍼 `host_wire_ids::admit` | `close` 분기에서 오류 반환 | 3 | 0 | 3 | **3** |

- `cc4844fc9` r1은 crate를 건너는 회귀(stackbite-common → management, tui-shell). 진짜로 깨진 셋을 `diff`가 모두 고름
- `cc4844fc9` r2는 판정이 `widen`이지만 넓히기 전의 2,585개만으로 32개를 다 고름
- `25619589f`의 못 고름 셋 중 둘은 회귀 실행 때 공유 target에 시험용 실행 파일(`stackbite-managementd`, `stackbite-agent`)이 아직 없어 실패한 것. 단독 재실행에서 통과

### 판정

- 함수 본문이 바뀐 커밋 다섯(`9b113358a`, `6fd8952b0`, `cc4844fc9`, `25619589f`, `1e0d898b0`)의 회귀 11개에서 진짜 놓침 0. 고르지 않은 실패는 모두 단독 재실행에서 통과한 흔들림. 고른 수는 T1 crate의 19~35%
- 놓침은 두 경우. 둘 다 판정이 `select`라 놓쳤다는 신호가 없음
  - 부르는 함수만 바뀐 커밋(`24a1d9dcd`): `owner::same_state`를 지우고 `use super::native_owner::same_state;`로 다른 함수를 잇게 함. `owner::descriptor`의 본문 글자는 그대로. `diff`는 지운 함수 1, 엣지 추가 1과 삭제 3, 영향 커맨드 2를 내지만 시험은 0개. 시험 선택(`crates/atlas-engine/src/diff.rs`의 `Reason::New`, `Call`, `Data`)이 head 그래프에서 바뀐 함수만 출발점으로 써서, 지운 함수와 나가는 엣지만 바뀐 함수가 빠짐. 진짜 놓침 35개(reg1 20, reg2 15)
  - 시험 파일만 바뀐 커밋(`069c907b8`): `public_placed_runtime/tests.rs`의 헬퍼는 시험 전용 파일이라 그래프 함수가 아님. `diff.files`에는 그 파일이 있지만 시험 선택에 쓰지 않음(`full_run` 정규식에만 씀). 진짜 놓침 3개
- 지도에 없어 고를 수 없는 것
  - `88e9b4968`: 꺼진 `cfg` 코드(A3). Windows 지도에서 바뀐 함수 0
  - `stackbite-launcher`의 `tests/launch.rs`, `tests/native_setup.rs`는 `#![cfg(feature = "test-child")]`. 기본 feature로 색인해 통합 시험 121개가 지도에 없음. `select_tests.py`는 `--features stackbite-launcher/test-child`로 돌림
- 넷 모두 16단계로 넘김(남은 것). 15-6은 코드를 고치지 않음

## 15-6 E3 자료: 손으로 적은 커맨드 (T1, T2)

`--config`로 대상 폴더 밖에 둔 `atlas.toml`을 줌. 코드는 고치지 않음. 커맨드마다 닿는 함수, 최대 촌수, 다른 커맨드와 겹치는 정도를 셈(커맨드 핸들러가 1촌).

### obsidian (T1)

검토의 초안에서 셋을 뺌. `tui:obsidian`은 15-3이 만든 `bitefoundry-obsidian`과 같은 핸들러라 뺌. `exclude`는 W1 뒤로 examples 함수가 이미 0이라 뺌. 채널 `[[couplings]]` 둘은 15-5가 만든 `chan` 엣지가 대신함. 남은 것은 `[[commands]]` 셋(`tui:dispatch`, `tui:draw`, `tui:watcher`)과 `[[couplings]]` 둘(`daemon-ipc`, `shared-sqlite-wal`).

| 커맨드 | 닿는 함수 | `chan`을 빼면 | 최대 촌수 (`chan`을 빼면) |
|---|---|---|---|
| `bin:bitefoundry-obsidian` | 730 | 730 | 11 (11) |
| `bitefoundry-obsidian` (15-3) | 601 | 580 | 9 (9) |
| `tui:dispatch` | 601 | 408 | 14 (7) |
| `tui:draw` | 145 | 145 | 9 (9) |
| `tui:watcher` | 601 | 121 | 12 (9) |

- `tui:dispatch`, `tui:watcher`, `bitefoundry-obsidian`, `daemon run` 넷이 같은 함수 601개에 닿음. 15-5가 만든 채널이 양쪽으로 돌기 때문(`AppState::dispatch` → `try_reindex_now` → `SyncCommand` 채널 → `spawn_vault_watcher_with_options` → `process_batch` → `CoreEvent` 채널 → `tui::run_tui`)
- `chan`을 빼고 보면 크기가 갈리고 겹침도 작음(`dispatch`와 `draw` 66개, `dispatch`와 `watcher` 88개, `draw`와 `watcher` 7개)
- 채널 고리를 타지 않는 `tui:draw`(145개)만 지금 계산에서 따로 볼 만한 지도가 됨
- `AppState::dispatch_core`의 맨 위 분기 79개: 저장소 함수 호출 0개 23, 1개 36, 2개 이상 20. 오버레이 11개(`Overlay::handle`, `Overlay::draw`)는 저마다 함수 1~37개이고 채널 고리를 타지 않음

### StackBite (T2)

`agent_cli/command_pages.json`의 하위 명령 39개 중 8개를 고름. 핸들러가 서로 다르고, 크기와 분기 모양이 고루 들게 함.

| 커맨드 | 닿는 함수 | `dyn`을 빼면 | 최대 촌수 | 8개 중 이 커맨드에만 닿는 함수 |
|---|---|---|---|---|
| `stackbite-room policy-validate` | 79 | 37 | 12 | 3 |
| `stackbite-room worktrees` | 83 | 83 | 10 | 16 |
| `stackbite-room cross-send` | 92 | 92 | 9 | 9 |
| `stackbite-room close` | 121 | 121 | 10 | 41 |
| `stackbite-room send` | 160 | 160 | 11 | 88 |
| `stackbite-room start` | 244 | 202 | 14 | 88 |
| `stackbite-room report` | 836 | 66 | 20 | 5 |
| `stackbite-room context` | 964 | 202 | 21 | 132 |

- 실행 파일 하나로는 `bin:stackbite-launcher` 14,734개(35촌), `bin:stackbite-agent` 2,376개(20촌). 하위 명령으로 나누면 8개 중 6개가 79~244개(9~14촌)로 웹 화면의 그래프 상한(400개) 안에 듦
- `report`와 `context`는 827개가 겹침. 둘이 같이 부르는 `agent_cli::exact_call`의 `&dyn ControlService::call`이 같은 crate 안의 구현 여섯(클라이언트 셋, 서버 셋)으로 `dyn` 엣지를 퍼뜨려 서버 쪽 함수 약 760개를 끌어옴
- 39개를 소스에서 따라가 보니 분기 모양이 여섯 가지. 오프라인 문자열 `match` 4개, `Call::grammar`의 직접 문자열 `match` 9개, 묶음이나 접두사(`name if name.starts_with("cross-")`) 뒤 2차 분기 9개, 문자열에서 enum을 거쳐 2차 `match`(튜플 `match` 포함) 9개, 표와 `Write` enum의 한 `match` 안에서 REST 본문을 바로 만드는 것 7개(`seat_writes`, 핸들러 함수가 없음), 파서 앞에서 먼저 가로채는 것 1개
- `provider-catalog`은 플래그 가드로 핸들러가 셋으로 갈리고, `seats`는 `json!`을 그 자리에서 씀. `seat_writes` 7개와 합쳐 39개 중 8개는 핸들러 함수를 하나로 적을 수 없음

### 설정 파일이 틀렸을 때

임시 설정으로 확인함.

- 없는 함수를 `root`로 적으면 `build`가 그 커맨드를 빼고 요약과 보고서 `configMissingRoots`에 적음. 데이터에는 빠진 채로 들어가 `validate`는 아무 말이 없음
- 어댑터가 만든 커맨드와 같은 `root`를 다른 `id`로 적으면 둘 다 커맨드로 남음. 경고 없음
- 어댑터가 만든 커맨드와 같은 `id`를 다른 `root`로 적으면 어댑터 쪽이 남고 설정 쪽은 경고 없이 버려짐(`crates/atlas-extract/src/lib.rs`의 `seen_cmd`)

### 판정

- StackBite: 하위 명령 커맨드가 실행 파일 하나보다 쓸모 있음. 16단계 문자열 `match` 어댑터는 해 볼 만함. 다만 어댑터가 위 여섯 모양을 따라가야 하고(enum을 거친 2차 분기, 튜플 `match`, 접두사 가드, 가드로 갈리는 핸들러, 같은 핸들러를 나누는 or 패턴), 핸들러 함수가 없는 8개는 인라인으로 남음. `report`처럼 `dyn` 팬아웃이 커맨드를 흐리는 곳은 trait object 좁히기(15-2 절)나 화면의 직접 호출만 보기와 같이 가야 효과가 남
- obsidian: 허브 셋을 손으로 적어서는 `tui:draw` 하나만 쓸모 있음. `[[dispatchers]]`는 조건부. `Action` 95개를 다 펼치기보다 `Overlay` 11개 단위가 낫고, 호출 0개인 분기를 빼는 규칙과, 커맨드별 지도에서 간접(`chan`) 엣지를 끊어 보는 방법이 같이 있어야 함
- 설정 파일의 세 경우는 모두 조용히 넘어감. 16단계에서 경고로 바꿀지 정함

## 15-6 E2 자료: 인라인 핸들러 분류와 합성 함수 안 점검

`runs/s15`의 데이터와 대상 소스를 대조함. 새로 빌드하지 않음.

### 인라인 핸들러 14개

14-1의 기준대로 "규칙의 빈틈"(분기 안에 일을 맡는 함수가 분명히 있는데 놓침)과 "그 자리에 쓴 코드"(여러 함수를 골라 부르거나 루프와 입출력을 그 자리에 씀)로 나눔.

| 앱 | 규칙의 빈틈 | 그 자리에 쓴 코드 |
|---|---|---|
| obsidian (10) | 1: `MCP append_note` (`src/mcp.rs:344`) | 9: `vaults list`, `notes read`, `tags`, `doctor`, `alias install/uninstall/status`, `MCP read_note`, `MCP daily_note` |
| StackBite (4) | 0 | 4: 모두 `TIMER`. 그중 셋은 오탐 |

- `MCP append_note`: 일은 `append_to_note` 하나이고 나가는 흐름도 하나. 같은 `match`의 `daily_note`도 `append_to_note`를 불러 "두 분기 이상에서 쓰는 호출은 공통 단계" 규칙(`shared_calls`)에 걸리면서 핸들러 후보가 0이 됨. CLI 쪽 `notes append`는 다른 `match`라 제대로 잡힘
- `alias` 셋은 14-1의 atlassian `alias` 셋과 같은 모양
- StackBite `TIMER` 셋(`crates/provider-hooks/src/native.rs:1592`, `crates/stackbite-mgmt-base/src/http_transport.rs:242`, `crates/stackbite-terminald/src/http_server.rs:1077`)은 주기 작업이 아니라 비차단 `TcpListener::accept()` 루프가 `WouldBlock`일 때 잠깐 쉬는 `sleep`. 남은 하나(`phone_operator/serve.rs:1130`)는 50ms마다 플래그를 보다가 `Operator::stop`을 부르는 진짜 주기 작업
- obsidian 인라인 10개가 부르는 함수 가운데 지금 닿지 않는 함수는 0개(`bin:bitefoundry-obsidian`과 `mcp`가 이미 닿음). obsidian에서 E2는 닿는 비율이 아니라 커맨드별로 나눠 보이는 문제

### 반대 경우: 핸들러는 잡혔는데 분기 안의 호출이 빠진 커맨드

obsidian 커맨드 62개 전부를 봄. 분기에서 나온 커맨드 46개(CLI 29, MCP 17)마다, 가장 안쪽 분기에서 부르는 함수 중 커맨드 핸들러에서 닿지 않는 것을 셈(직접 등록한 HTTP 15개와 실행 파일 1개는 해당 없음).

| 빠진 것 | 커맨드 수 | 예 |
|---|---|---|
| 분기 안 호출 아무거나 | 37 | 준비·인자 읽기·출력 헬퍼까지 |
| 그중 도메인·동기화·저장 호출 | 22 | 아래 셋 |
| 여러 단계의 핵심 동작 | 7 | `init`(`init_starter_vault`, 설정 저장, `sync_vault`), `vaults add/use/remove`, `daily`(추가, 동기화, 읽기 여섯), `MCP list_vaults`, `MCP toggle_task` |
| 쓰기 뒤 색인 동기화(`sync_paths`, `sync_vault`) | 9 | `notes create/append/edit/delete`, `toggle-task`, MCP 넷 |
| 읽기 앞 `sync_vault` | 6 | `search`, `backlinks`, `links`, `graph`, `orphans`, `tasks` |
| 공통 단계가 아닌 호출 | 6 | 생성자와 인자 검사를 빼면 4 |

`daily`는 `append_note`와 같은 까닭으로 여섯이 모두 빠짐. 호출이 형제 분기 `Commands::Notes`에도 있어 공통 단계로 빠짐.

### 합성 함수 안(`{감싼 함수 id}::arm[{커맨드}]`) 점검

- `validate`: `fn_symbol_missing`은 `symbol`이 비었는지만 봄(`crates/atlas-model/src/validate.rs:396`, 경고). 합성 심볼 문자열을 주면 피하지만 `DATA-SCHEMA.md` 3장의 "SCIP 심볼" 뜻이 흐려짐. 합성 표식 칸을 두고 면제하면 스키마, `atlas-model`, `fixtures/validate`를 함께 고침. 요약을 채우지 않으면 `fn_summary_missing`도 그만큼 늚
- `diff`: 감싼 함수의 `code`에는 모든 분기 본문이 들어 있어 분기 하나만 고쳐도 합성 함수와 감싼 함수 둘 다 해시가 바뀜. obsidian `McpServer::dispatch_tool`은 시험 27개가 닿는 함수라 `MCP read_note` 한 줄을 고쳐도 MCP 시험 27개를 모두 고름. 감싼 함수의 `code`에서 분기를 도려내면 코드 칸의 원문이 깨짐
- 히스토리: 변경분은 함수 레코드를 통째로 비교함(`crates/atlas-extract/src/history.rs`). 위쪽 분기에 한 줄이 들면 아래 합성 함수가 모두 줄 번호 때문에 `modified`가 됨
- 엣지: arm 안 호출의 `from`을 합성 함수로 옮기고 감싼 함수 → 합성 함수 엣지 하나를 더해야 도달이 끊기지 않음. 양쪽에 같은 엣지를 두면 호출 지점 수와 허브가 두 번 셈. 옮기면 그 아래 함수가 모두 한 촌 깊어짐
- 검색: 이름 가중치(3.0)로 `tags`를 찾으면 `arm[tags]`가 실제 함수(`list_tags`, `find_by_tag`)와 같거나 위에 뜸
- 화면: 커맨드 핸들러가 합성 함수가 되어 실제 함수가 2촌으로 밀림. 코드 칸에 시그니처 없는 분기 조각이 함수처럼 보임
- uv, qdrant, 감시 넷(재지 못함, 정답 파일로 추정): "인라인이고 공통 단계가 아닌 호출이 하나 이상"인 분기만 바꾸면 uv 90 → 91(`uv python find`)이고 나머지는 그대로. 이미 핸들러가 잡힌 여러 단계 분기까지 바꾸면 공개 저장소 정답의 기존 핸들러가 여럿 바뀜

### 판정

E2(합성 함수, `Command.roots`)는 하지 않는 쪽을 권함.

- obsidian 인라인 10개는 닿는 함수를 하나도 잃지 않고, 9개는 그 자리에 쓴 코드. 합성 함수를 만들면 `validate`, `diff`, 히스토리, 검색, 화면, 공개 저장소 정답까지 비용이 퍼짐
- `Command.roots`(핸들러 여럿)는 `repo-atlas/1` 형식과 엔진, wasm, 웹, 터미널을 모두 고쳐야 하는데도 분기 안의 조건이 무엇인지는 보여 주지 못함
- 반대 경우 22개의 뿌리는 대상 코드에서 한 분기에 여러 단계를 늘어놓은 것. 대상 쪽에서 핸들러 함수로 빼면(T3) `diff`, 시험 고르기, 검색, 촌수가 모두 맞게 됨
- E2 없이 작게 고칠 것 둘을 16단계 후보로 둠. `shared_calls`가 두 분기에서 쓰는 도메인 호출(`append_to_note`)까지 공통 단계로 빼는 규칙, `TIMER`가 `WouldBlock` 대기 `sleep`을 주기 작업으로 보는 것

반대 경우 22개는 지금 지도에서 커맨드 트리가 실제 하는 일을 덜 보여 준다는 뜻이라 그대로 남는 문제로 적음(남은 것).


## 15단계 15-1 결과: Windows에서 돌리기 (W1~W5)

브랜치 `s15-1`, 커밋 `c9ac0b8`(코드와 시험), `635f5ef`(`.gitattributes`만).

### 바꾼 것

- W1: SCIP 경로의 `\`는 바탕 커밋에서 바꿈. 이 묶음은 `Config::excluded`가 비교 전에 경로와 `exclude` 항목 양쪽의 `\`를 `/`로 바꿈. 사용자가 `\`로 적은 `exclude`도 맞음
- W2: `extract` 첫 단계에서 색인 문서 수 N과 workspace 패키지 폴더에 드는 문서 수 M을 셈. N이나 M이 0이면 소스를 읽기 전에, 맞지 않은 경로 예시 셋까지와 함께 실패(`try_extract`, 종료 코드 2). 보고서 끝에 `indexDocuments`, `matchedDocuments`. 요약에 늘 `색인 문서 N 중 workspace M` 줄
- W3: `atlas-pack`의 CRLF 처리는 바탕 커밋. 이 묶음은 CRLF 템플릿과 LF 템플릿이 같은 바이트를 내는지 보는 시험과 `.gitattributes`(`* text=auto eol=lf`, `*.scip` `*.wasm` `*.woff2` `*.png`는 binary). `git add --renormalize .`로 바뀌는 추적 파일 0
- W4: `--rust-analyzer`를 주지 않았는데 기본 `rust-analyzer`가 rustup 프록시 오류(`Unknown binary 'rust-analyzer'`, `not installed for the toolchain`)나 실행 파일 없음으로 실패하면, `rustup run 1.99.1 rust-analyzer`, 그다음 `rustup toolchain list`에서 `rust-analyzer` 컴포넌트가 있는 툴체인 차례로 다시 해 봄. 어디에도 없으면 `rustup component add rust-analyzer` 안내와 함께 실패. `--rust-analyzer`로 직접 준 것은 그것만 씀. 히스토리는 첫 커밋에서 찾은 명령을 다음 커밋에 다시 씀. 실제로 돌렸으면 보고서에 `rustAnalyzer`, 요약에 `rust-analyzer: <명령>`
- W5: `scripts/smoke.sh`. 외부 crate가 없는 `fixtures/extract-generic`을 임시 git 저장소로 만들어 커밋 셋과 실패하는 `post-checkout` hook을 두고 `build --last 2`, `validate`, `pack`, `diff`, `diff --format json`을 차례로 돌림. Linux와 Windows Git Bash 공용
- `crates/atlas-cli/tests/cli.rs`의 가짜 rust-analyzer: Windows에서는 `cmd /C fake-ra.cmd`. 다른 묶음은 이 수정 전에서 시작해, `PATH`에 `sh`가 없는 PowerShell에서 `feature_options_go_to_rust_analyzer_and_into_the_data`가 실패했다고 적음

### 시험과 고정 사례

- `excluded_accepts_windows_backslashes`, `windows_backslash_scip_paths_give_the_same_data`(`extract-mini` 색인의 경로를 모두 `\`로 바꿔도 정답과 바이트 단위로 같음. 하위 crate 셋, `tests/` 통합 분류, 실행 파일 커맨드 둘이 들어 있음), `examples_files_are_excluded_from_graph`, `unmatched_index_paths_fail_early_with_samples`, `crlf_template_packs_the_same_bytes_as_lf`, `rustup_proxy_error_and_toolchain_ordering`, `build_fails_early_when_no_scip_document_matches_workspace`
- `fixtures/extract-mini`에 `crates/shop-core/examples/demo.rs`를 더하고 색인을 다시 만듦(61,022 → 63,246바이트. 새 문서, 그리고 rust-analyzer 판 글자가 `58cf8f9`에서 `58cf8f9c`로 한 글자 늚). `workspace.json`에 example 타깃과 `deps`(기존 고정 사례가 `deps`가 생기기 전 것이었음). 정답 파일은 그대로

### 잰 것

- 새 clone(`core.autocrlf=true`): `viewer/template.html`, `scripts/smoke.sh`, 정답 파일이 모두 LF로 나옴. fmt, clippy, golden, smoke(색인 17.1초) 통과. `cargo test --workspace` 184 통과, 1 실패(`cpp_build_is_the_same_with_more_processes`, 아래)
- obsidian: 기본 툴체인(`stable-x86_64-pc-windows-msvc`)에 `rust-analyzer`가 없는 사본에서 `--rust-analyzer` 없이 build가 됨. `rustup run 1.99.1 rust-analyzer`로 찾아 색인 66.8초, 추출 0.7초. 데이터는 바탕 커밋과 바이트 단위로 같음
- StackBite: 기준과 바이트 단위로 같음(추출 11.8초)

### 남은 것

- `atlas-cli` 시험 `cpp_build_is_the_same_with_more_processes`가 Windows에서 실패함. `canonicalize`가 `\\?\C:\...`를 주고 `compile_commands.json`의 `command` 문자열에 이스케이프하지 않은 `\`가 들어가 C++ 번역 단위 셋이 `AST deserialization failed`. C/C++ 범위라 고치지 않음(C3-4)
- `.gitattributes`(`635f5ef`)를 main에 넣는 때는 C3-4와 맞춤
- `check.sh`의 웹 화면 빌드 단계는 이 PC에서 돌리지 못함

## 15단계 15-2 결과: trait 기본 구현 (A1)

브랜치 `s15-2`, 커밋 `d491bd8`, 후속 `5e8c87b`.

### 바꾼 것

- `Index::is_trait_method`: SCIP kind가 `TraitMethod`인지만 보지 않고, 함수 계열이고 마지막 `#` 뒤가 메서드 하나(`…).`)이며 소유자(`…/Trait#`)의 kind가 `Trait`이면 trait 메서드. trait 자체, 연관 상수와 타입, 기본 구현 안의 중첩 함수, impl 메서드와 고유 메서드는 아님
- `crates/atlas-extract/src/lib.rs`의 세 곳(좁히기 자리 모으기, 해석 뒤 계속할지, `dyn` 엣지 만들기)을 이 판정으로 바꿈. 기본 구현으로 가는 `call`은 두고, override마다 `generic::narrow`와 `workspace::linkable`을 거친 `dyn`(추론)
- 후속: 기본 구현 `m1`의 본문에서 `self.m2()`로 `dyn`을 만들 때 `m1`을 직접 override한 타입은 뺌. 그 타입에서는 `m1`의 기본 본문이 돌지 않기 때문. 수신자가 `self`인지는 syn의 메서드 호출과 SCIP의 `SelfParam`으로 봄. 수신자가 `self`가 아니거나 기본 구현이 아닌 함수 안의 호출은 그대로

rust-analyzer 1.99.1이 적는 kind

| 심볼 | 기본 구현 | SCIP kind |
|---|---|---|
| `gen-demo` `Shape#area().` (`&self`) | 없음 | `TraitMethod` (70) |
| `gen-demo` `Shape#label().` (`&self`) | 있음 | `Method` (26) |
| `gen-demo` `Scale#factor().` (`self` 없음) | 있음 | `StaticMethod` (80) |
| StackBite `WireMessage#decode().` (`self` 없음) | 있음 | `StaticMethod` (80) |

세 색인 모두에서 `TraitMethod`인데 소유자가 `Trait`이 아닌 심볼은 0. StackBite의 trait 소유 메서드는 `TraitMethod` 858, `Method` 315, `StaticMethod` 1.

### 고정 사례와 시험

`fixtures/extract-generic`에 `Shape::label`(override 둘, 하지 않은 타입 하나), `Scale::factor`(`self` 없음), `Shape::summary`(`self.label()`을 부름. `Square`는 `summary`와 `label`을 모두 override, `Circle`은 `label`만), `Shape::peer_label`(`other.label()`을 부름)과 이들을 부르는 함수를 더하고 색인을 다시 만듦(17,220 → 26,705바이트). 시험 `defaulted_trait_method_reaches_default_by_call_and_overrides_by_dyn`.

| 호출하는 쪽 | 엣지 |
|---|---|
| `dynamic_label(&dyn Shape)` | `Shape::label` `call`, `Square`와 `Circle`의 override `dyn` |
| `generic_label<S: Shape>` (`Square`만 넘김) | `call`, `Square` `dyn` |
| `default_only_label<S: Shape>` (`Unused`만 넘김) | `call`만 |
| `scaled<S: Scale>` | `Scale::factor` `call`, `Square` `dyn` |
| `Shape::summary` | `call`, `Circle` `dyn`만 |
| `Shape::peer_label` | `call`, `Square`와 `Circle` `dyn` |

### 잰 것

- StackBite(14.1초, 최대 1,817MB): `dyn` 3,003 → 3,501. 새로 537개, 기준에 있던 잘못된 엣지(기본 구현이 `self.m2()`로 `m1`을 override한 타입에 잇던 것) 39개가 빠짐. 닿는 함수 19,328 → 20,183
- 닿지 않던 override 251개 중 247개가 닿음. 남은 넷(`<TracedJournal<J> as LaunchJournal>::launch_owner`, `<RoutedJournal as LaunchJournal>::launch_owner`, `<InstalledLifecycle<'_> as Lifecycle>::start`, `<NativeRuntime as Runtime>::provider_context`)은 프로덕션 코드에서 불리지 않고 시험에서만 직접 불림. 후속 전에는 이번에 뺀 불가능한 `self` 엣지로만 닿았음
- 새 `dyn` 표본 50개(1차 543개에서 seed `20261125`, `runs/15-2/edge-sample-50.md`): 1차 맞음 38, 건너뜀 8, 틀림 4. 후속에서 표본을 새로 뽑지 않고 빠진 엣지만 표시함. #12가 빠져 남은 49개 중 맞음 38, 건너뜀 8, 틀림 3. 건너뜀을 빼면 92.7%, 남은 전체로 77.6%
- 95%를 못 맞춘 까닭: 틀림 3개와 건너뜀 7개가 모두 `&dyn Trait`, `Arc<dyn Trait>` 수신자를 좁히지 않는 기존 규칙(BUILD-GUIDE 2.1)에서 나옴. 15-2의 판정 오류는 없음
- trait object 팬아웃 크기: 전체 `dyn` 3,501개 중 구현 둘 이상으로 퍼지는 호출 지점이 759곳, 엣지 2,351개(67.2%). 호출자 시그니처에 `dyn <Trait>` 매개변수가 있는 것만 1,222개(34.9%). 구조체 필드(`Arc<dyn Runtime>` 등)를 거친 것까지 세면 표본 50개 중 42개
- obsidian: 데이터가 바이트 단위로 같음. workspace에 trait 선언이 없음(보고서의 `traitDeclarations` 14는 `extern` 블록의 FFI 선언)

### 남은 것

- trait object가 만들어지는 자리(`Box::new`, `Arc::new`, `as &dyn Trait`)를 따라가 좁히기와 래퍼(`TracedJournal`, `GenerationScopedHost`, `ResilientFence`, `Blocked`) 계층 좁히기는 16단계 후보
- mdBook(`CommandExt::arg_dest_dir` 같은 기본 구현이 있음), uv, qdrant, 감시 대상의 `dyn`이 조금 늘거나 줄 수 있음(추정). 개발 VM에서 잼


## 15단계 15-3 결과: 진입점 (E1, N2)

브랜치 `s15-3`, 커밋 `c9f0d30`.

### 바꾼 것

- `workspace.rs`: `Target`에 선택 칸 `optional_feature`(false면 쓰지 않음, 옛 `workspace.json`도 읽힘). `cargo metadata`의 `required-features` 중 패키지의 `default`를 재귀로 펼친 집합(`dep:`와 `crate/feat`는 빼고, 순환은 막음)에 없는 것이 하나라도 있으면 true
- `lib.rs`: `test_bin_exes`가 시험 코드(`tests/`, out-of-line `#[cfg(test)]` 파일, 그래프 밖 함수 안)의 문자열과 매크로 인자에서 `CARGO_BIN_EXE_<이름>`을 모음. `bin_commands`는 `optional_feature`이고 시험에서 불리는 실행 파일을 `시험 도구` 그룹으로 둠. 함수와 `bin:<이름>` 커맨드는 그대로
- `syntax.rs`: `Arm`에 `pat_none`, `pat_some`(참조, 괄호, or 패턴, `Option::` 경로 포함), `ClapType`에 `about`
- `adapters.rs`: 맨 위 `Subcommand` enum을 고르는 `match`에서 `None` 분기가 (1) 그래프 함수 안이고 빌더나 중첩 분기가 아니며 (2) 같은 `match`의 `Some(…)` 분기가 그 enum을 고르고 (3) 저장소 함수 호출이 하나 이상이면 `CLI` 커맨드. 이름은 그 enum을 품은 `Parser`의 이름(없으면 실행 파일 이름), 설명은 `about`, 없으면 핸들러 문서 주석 첫 문장. 핸들러와 인라인 판정은 기존 분기 규칙. 하위 명령 묶음을 거르는 범위를 `1..`에서 `2..`로 바꿔 이름이 한 단어인 `None` 커맨드가 걸러지지 않게 함
- `docs/BUILD-GUIDE.md` 2.2

### 고정 사례와 시험

- `fixtures/extract-clap`: `about`이 없는 `InteractiveCli`(`name = "tool-tui"`)와 여러 문장 `None` 분기(`resolve_site` 다음 `interactive_mode`), `required-features = ["test-fixture"]`인 실행 파일 `tool-fixture`와 그것을 `env!("CARGO_BIN_EXE_tool-fixture")`로 부르는 통합 시험. 색인을 다시 만듦
- `clap.rs`: `tool` → `ops::status`(설명 "Works on items"), `tool-tui` → `ops::interactive_mode`(설명은 문서 주석 "Runs the interactive mode."), `toolx`의 `None => Ok(())`는 커맨드가 아님. CLI 커맨드 23 → 26. `bin:tool`은 `실행 파일`, `bin:tool-fixture`는 `시험 도구`
- `workspace.rs`의 `optional_feature_targets`, `syntax.rs`의 `clap_holders`, `subcommands_and_exports`

### 잰 것

- obsidian: 커맨드 61 → 62. 새 커맨드 `bitefoundry-obsidian`(CLI, 핸들러 `obsidian_cli::tui::run_tui`, 등록 `src/cli.rs:617`, 설명은 `Parser`의 `about`). 이 커맨드에서만 닿는 함수 580개(15-5 전). `bin:bitefoundry-obsidian`은 `tests/vault_e2e.rs:667`에서 `CARGO_BIN_EXE_`로 불리지만 `required-features`가 없어 `실행 파일` 그대로. 함수, 엣지, 테스트, 닿는 함수는 그대로
- StackBite: `bin:stackbite-outer-host-test-fixture`와 `bin:stackbite-pty-test-fixture`(둘 다 `required-features = ["native-test-fixture"]`)가 `시험 도구`로. 통합 시험에서 `CARGO_BIN_EXE_`를 쓰는 다른 실행 파일 8개는 `required-features`가 없어 `실행 파일` 그대로
- 저장소 호출이 없어 건너뛴 `None` 분기: `extract-clap` 1(`toolx`), obsidian 0, StackBite 0(`Subcommand` derive가 없음)

### 남은 것

- tokio-console의 `match args.subcmd`에 `None` 분기가 있고 그 안에서 저장소 함수를 부르면 `tokio-console` CLI 커맨드 하나가 생길 수 있음(추정). uv와 qdrant는 `Option<Commands>` 꼴이 아니라 그대로일 것(추정). 개발 VM에서 잼
- `시험 도구` 그룹을 화면에서 접거나 아래로 내리는 일은 16단계(웹과 터미널 화면 정답이 바뀜)

## 15단계 15-4 결과: 보고서와 시험 지원 crate (N1, N3~N5)

브랜치 `s15-4`, 커밋 `d820c85`.

### 바꾼 것

기존 보고서 칸의 이름, 순서, 뜻은 그대로 두고 칸을 끝에 더함.

- N1: `Package`에 선택 칸 `dev_deps`. `cargo metadata`에서 dev 의존을 모음
  - `dev_only_crates`: 실행 파일·cdylib·staticlib 타깃이 없고 workspace 안에서 dev 의존으로만 쓰이는 crate. 그런 crate만 일반 의존으로 쓰는 crate도 함께. 이 crate의 비시험 함수는 `Role::TestOnly`(그래프, crate 목록, 허브, 호출 지점에서 빠지고 시험 진입 함수 찾기에서는 지나감)
  - `outside_workspace_crates`: 그런 타깃이 없고 일반 의존으로도 dev 의존으로도 이어지지 않는 라이브러리 crate. 그 함수 수와 crate 이름을 `unreached.outsideWorkspace`, `outsideWorkspaceCrates`에
  - `dev_deps`가 없는 옛 `workspace.json`은 전과 같이 동작
- N3: HTTP 요청의 URL 리터럴 호스트가 루프백(`localhost`, `127.*`, `0.0.0.0`, `[::1]` 등)이나 `{변수}`가 아니면 `adapters.externalRequests`, URL을 읽지 못해 경로가 비면 `unknownUrlRequests`. `unmatchedRequests`에는 저장소 라우트와 맞출 수 있는데 못 맞춘 것만 남음
- N4: `testsConstOnly`. 진입 함수가 없는 시험 중 비시험 파일의 const, static, 타입을 참조하는 것. `testsWithoutEntry`의 뜻은 그대로
- N5: `callSites.noDefinitionDerived`. 정의 없는 호출 중 workspace 타입에 붙은 `#[derive]`(`cfg_attr` 안 포함, 표준 trait 아홉)로 생긴 메서드 호출. `unresolvedCalls`와 비율의 정의는 그대로
- T4: `reached`(함수 수 - 닿지 않는 함수 수), `reachedRatio`
- `docs/BUILD-GUIDE.md` 6장

### 시험

`workspace.rs`의 `dev_only_and_outside_workspace_crates`(dev 전용 crate, 그것만 쓰는 하위 crate, 실행 파일이 함께 있는 crate, 라이브러리만 있는 workspace에서 자기 testkit이 거꾸로 의존하는 경우, 옛 `workspace.json`), `adapters.rs`의 `urls_and_routes`에 URL 분류 사례, 새 `tests/report.rs`(손으로 만든 SCIP으로 N1, N3, N4, N5, `reached`, 옛 `workspace.json`). 고정 사례와 정답 파일은 그대로.

### 잰 것

- StackBite(추출 17.3초): dev 의존 전용 crate 다섯, 함수 420개가 빠짐(`stackbite-connect-testkit` 135, `stackbite-provider-hooks-testkit` 72, `stackbite-terminal-pty-windows-testkit` 34, `stackbite-terminal-runtime-testkit` 101, `stackbite-test-support` 78. 마지막은 provider-hooks-testkit의 일반 의존). 그래프 crate 35 → 30
  - 핸들러 후보 15 → 7(`stackbite_connect_testkit::relay_fixture::*` 8개가 빠짐)
  - 진입 함수 없는 시험 138 → 228. testkit 함수만 진입 함수로 잡던 시험 90개(`stackbite-management` 67, `stackbite-launcher` 21, `stackbite-mgmt-base` 2)가 드러난 것. 그중 상수·타입만 쓰는 것은 38
  - workspace 밖 crate: `stackbite-workbite-terminal-view`(88개 중 `library` 6, 나머지 82)
  - 정의 없는 호출 1,803 중 derive 1,531(84.9%). 남은 272 중 약 159는 `macro_rules!`가 만든 newtype의 `clone`, `default`(소스 항목이 매크로 호출이라 세지 않음)
  - 못 맞춘 요청 1 → 0. `crates/stackbite-launcher-kit/src/update_artifact/http.rs:229`가 URL 모름으로
- obsidian: 데이터는 바이트 단위로 같음
  - 못 맞춘 요청 4 → 1. 남은 하나는 `src/updater.rs:100` `GET /repos/{repo}/releases/latest`. URL이 `{api_base}` 템플릿이고 `"https://api.github.com"`은 두 단계 위 호출자(`src/updater.rs:62`)에 있으므로 외부로 가려내지 못함. 경로가 빈 셋(`:274`, `:294`, `:318`)은 URL 모름
  - 상수·타입만 쓰는 시험 1(`tui::tests::test_windows_mouse_capture_mode_bits`). 나머지 15개는 `tests/vault_e2e.rs`에서 CLI 프로세스를 띄우는 시험
  - 정의 없는 호출 77 중 derive 75. 남은 둘은 `<Self as clap::CommandFactory>::command()`

### 남은 것

- 외부 호스트가 호출자 인자로 들어오는 요청(obsidian `updater.rs`)은 호출자 인자를 따라가거나 `atlas.toml`에 외부 요청으로 적는 방법이 있음. 16단계에서 정함
- uv와 qdrant에 dev 의존 전용 crate가 있으면 함수 수와 닿지 않는 함수가 줄고, N3로 `unmatchedRequests` 기준이 바뀔 수 있음(추정). 개발 VM에서 잼

## 15단계 15-5 결과: 채널 (A2의 1~4)

브랜치 `s15-5`, 커밋 `9121696`.

### 바꾼 것

- `syntax.rs`: `tokio::select!`, `futures::select!`, `futures::select_biased!`의 토큰을 분기(`biased;`, `pat = future [, if guard] => body`, `else`, `complete`, `default`)로 읽어 future, 가드, 본문을 식으로 방문. 본문 범위에 조건 라벨 `[select: <future>]`, `[select: <future> if <guard>]`, `[select: else]` 등. `named_type`이 enum의 구조체 변형(`CoreEvent::VaultIndexed { .. }`)에서 enum 이름을 읽음
- `adapters.rs`
  - 메시지 타입을 SCIP에서 먼저 읽음. 보내는 쪽은 인자의 지역·필드·심볼 시그니처, 그다음 송신자 receiver의 제네릭 인자. 받는 쪽은 receiver 식의 지역·필드 시그니처의 제네릭 인자. 시그니처가 없을 때만 본문 정규식
  - 보내는 쪽과 받는 쪽을 짧은 이름이 아니라 SCIP 타입 심볼로 맞춤. 다른 모듈의 같은 이름 타입(`Item`, `Command`, `Job`, `QueuedFrame`)이 섞이지 않음
  - `()` 메시지는 엣지를 잇지 않고 `adapters.signalChannels`로 셈(0이면 생략)
  - `tokio::sync::watch::Receiver` 심볼일 때만 `changed`, `wait_for`, `borrow`, `borrow_and_update`를 받기로 봄(`watch::Sender::borrow`, `RefCell::borrow`는 아님)
- `docs/BUILD-GUIDE.md` 2.3

### 고정 사례와 시험

새 `fixtures/extract-chan`(tokio `=1.53.3`, 2026-11-11 전 의존 7개를 고정): `select!` 루프(`biased;`, 가드, `else`), 구조체 필드의 `Receiver`, 지역 변수 송신, `()` 신호 채널, `watch::Receiver`와 `watch::Sender::borrow`, `std::thread::Builder::new().name(..).spawn(..)`의 `spawn`과 `chan`, 이름이 같은 비공개 타입(`alpha::Ping`, `beta::Ping`). 함수 21, `call` 18, `chan` 7, `spawn` 2. 색인 생성기 `examples/chan-index.rs`, 시험 `tests/chan_input.rs`, `tests/chan.rs`, `syntax.rs`의 `select_macros_extract_calls_and_conditions`, `adapters.rs`의 `channel_signatures_and_watch_receiver`. 기존 고정 사례와 정답 파일은 그대로.

### 잰 것

obsidian(1.4초): `chan` 0 → 14. `select!` 안 호출이 들어 호출 지점 +88, `call` -1과 `spawn` +1(`select!` 안 `handle_client`), `select:` 조건 6개. 모르는 메시지 2 → 0, 신호 채널 1(`src/daemon.rs:385` `shutdown_tx.send(())`). 닿는 함수는 그대로.

| 메시지 타입 | `chan` | 이어진 것 |
|---|---|---|
| `CoreEvent` | 6 | `process_batch`, `check_external_db_changes`, `run_full_sync` → `run_daemon_foreground`, `run_tui` |
| `SyncCommand` | 4 | `SyncController::{reindex_now, try_reindex_now, switch_vault, try_switch_vault}` → `spawn_vault_watcher_with_options` |
| `FsSignal` | 2 | `register_native_watcher` → `recv_native_signal`, `drain_pending_native_signals` |
| `ReaderMsg` | 2 | `TerminalEventReader::resume` → `recv`, `try_recv` |
| `FocusTarget` | 0 | 보내는 쪽(`src/sync.rs:165`)은 읽음. 받는 쪽 `_focus_rx`(`src/sync.rs:366`)를 비시험 코드 어디서도 읽지 않아 받는 함수가 없음 |

StackBite(12.1초): `chan` 26 → 70. 새 엣지 48개를 모두 소스로 판정해 48개 맞음(`runs/15-5/stackbite-chan-judgement.md`). 빠진 4개는 서로 다른 crate의 `Item`, `Job`을 잇던 오탐. 모르는 메시지 89 → 46, 신호 채널 10, `select!` 13곳(호출 지점 +87), 닿는 함수 +1(`next_claim`).

### 남은 것

- 남은 모르는 메시지 46개는 `bool`(`watch::Sender<bool>`), `Vec<u8>`, `Result`, `Option`, 제네릭 `T` 같은 흔한 타입. 서로 다른 채널을 잇지 않으려고 엣지를 만들지 않음. `watch<bool>`을 신호 채널로 셀지는 16단계에서 정함
- `next_claim`(`driver_owner_wait_tests.rs:146`)은 `#[cfg(test)]` 안 `#[path]` 파일인데 그래프 함수로 남음. 기존 분류 문제(15-5 범위 밖)
- tokio-console과 rust-playground는 `select!`와 `watch`, `mpsc`를 써서 호출 지점, 조건, `chan`, 모르는 메시지가 바뀔 것(추정). 감시의 `adapters.*` 허용 범위가 0이라 개발 VM에서 다시 재고 새 `chan` 엣지를 판정한 뒤 기준을 바꿈


## 합친 뒤 확인

`817e791`에서 함.

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `node scripts/golden.mjs --check` 통과(고정 사례 7개와 hash 49)
- `cargo test --workspace` 197 통과, 1 실패(`cpp_build_is_the_same_with_more_processes`. 15-1 때부터 Windows에서 실패하던 C/C++ 시험, 15-1 절과 C3-4). 15-1의 새 clone에서는 184 통과였고, 늘어난 13은 묶음들이 더한 시험
- 15-6의 다시 재기에서 SCIP 없이 끝에서 끝까지 만든 StackBite와 obsidian 데이터가 `--scip`으로 만든 것과 바이트 단위로 같음

### 개발 VM에서 (2026-11-27)

`8519af5`(s15)를 이 저장소의 개발 VM(8코어, 31GB)에서 확인함. 시각은 UTC. Rust 1.99.1, `rust-analyzer 1.99.1 (58cf8f9 2026-10-13)`, `wasm-bindgen 0.2.130`. `viewer/node_modules`는 main 작업 폴더의 것을 복사함(`viewer/package-lock.json`이 같음).

- `scripts/check.sh` PASS(04:30~04:35, 끝날 때 부하 평균 3.3). fmt, clippy, `cargo test --workspace` 198 통과 0 실패, `build-viewer.sh`로 다시 만든 `viewer/dist`가 그대로, golden. Windows에서 실패하던 `cpp_build_is_the_same_with_more_processes`도 통과
- `scripts/smoke.sh`는 처음에 실패함(종료 1). 출력 전체는 아래 두 줄
  ```
  On branch main
  nothing to commit, working tree clean
  ```
  smoke.sh(15-1)는 `fixtures/extract-generic`의 `main.rs`에서 `println!("{}", a + b + c + d + e);`를 sed로 바꿔 세 번째 커밋을 만듦. 15-2가 이 줄을 `a + b + c + d + e + f as u32`로 바꿔 sed가 아무것도 바꾸지 못하고 `git commit`이 실패함. 15-1의 새 clone은 15-2를 합치기 전이라 통과했음. sed 패턴을 지금 줄에 맞추고, 바꾸지 못하면 그렇다고 알리고 멈추게 함. 고친 뒤 통과
- uv, qdrant, mdBook: 14단계와 같은 SCIP(`w10-5/uv.scip`, `w11-3/qdrant.scip`, `mdbook.scip`). 전은 main `7546bba`의 실행 파일로 만든 데이터(Rust 쪽은 14단계 끝 main과 바이트 단위로 같음). 셋 모두 데이터가 바뀜(아래 표). 커맨드는 셋 모두 그대로이고 진입점은 uv 90/90, qdrant 224/224, 놓침 0, 핸들러 다름 0, 더 찾음 0
- 감시 넷(`node scripts/watch.mjs --edge-sample`, 저장소를 새로 받음): 넷 모두 바뀐 수치가 있어 종료 1. 진입점은 14/14, 22/22, 11/11, 9/9이고 놓침 0. 색인은 mdbook 25.8초, rust-playground 49.1초, tokio-console 24.6초, rustypaste 26.7초
- 새 엣지 판정: 감시 넷의 새 엣지 15개(`chan` 10, `dyn` 4, `spawn` 1)를 모두 소스로 봄. 모두 맞음. uv의 `chan` 3개와 qdrant의 `chan` 23개(메시지 타입 일곱)도 보내는 곳과 받는 곳을 소스에서 확인함. 엣지 표본(`--edge-sample`, 1,541개 중 무작위 50개와 층화 70개)은 작업 폴더에만 두고 따로 판정하지 않음
- 까닭을 확인한 뒤 `watch/baseline.json`을 이번 결과로 고침(`--reuse --update`). 고친 뒤 넷 모두 기준 안(종료 0). 정답 목록(`watch/expected`, `watch/large`)은 고치지 않음

| 대상 | 바뀐 것 | 까닭 |
|---|---|---|
| uv | `dyn` 1,102 → 1,224(새로 137, 빠짐 15), `chan` 0 → 3, 호출 지점 +36, 모르는 메시지 11 → 5, 닿지 않는 함수 1,889 → 1,715, 진입 함수가 늘어난 시험 1, 못 맞춘 요청 1 → 0 | 15-2: 새 `dyn` 중 114개는 기본 구현이 있는 trait 메서드의 override로, 23개는 기본 구현도 `self`도 없는 trait 함수 8개(`Cacheable::from_aligned_bytes`, `OptionsMetadata::record`, `Pep508Url::parse_url` 등)의 구현으로 감. 뒤의 것은 rust-analyzer가 `StaticMethod`로 적어 전에는 trait 메서드로 보지 않았음(`is_trait_method`가 소유자 kind로 판정). 빠진 15개는 기본 구현 `DistributionMetadata::version_id`가 `self.version_or_url()`로 `version_id`를 override한 타입에 잇던 것(15-2 후속). 15-5: `chan` 셋(`PathBuf` 둘, `ManagedPythonInstallation` 하나)과 `select!` 안 호출. 15-4 N3: `generate_sysconfig_mappings.rs:114`가 URL 모름으로 |
| qdrant | 함수 16,192 → 16,188, crate 31 → 30, `call` 26,000 → 25,992, `dyn` 7,932 → 9,182(새로 1,328, 빠짐 78), `chan` 4 → 27, `net` 46 → 47, 모르는 메시지 20 → 8, 신호 채널 6, 진입 함수 없는 시험 170 → 156, 닿지 않는 함수 4,359 → 3,767, 못 맞춘 요청 5 → 0 | 15-4 N1: dev 의존 전용 crate `dataset`(함수 4, `call` 3)이 빠짐. 새 칸 `outsideWorkspace`는 6(`trififo`). 15-2: 새 `dyn` 중 360개는 기본 구현 override, 968개는 `self` 없는 trait 함수(`Metric::preprocess` 108, `UniversalRead::kind` 97, `ReadPipeline::new` 90 등)의 구현. 기본 구현이 있는 메서드의 override로 가던 `call` 5개가 `dyn`이 됨. 빠진 `dyn` 78개는 15-2 후속. 진입 함수가 바뀐 시험 68개는 모두 이 `dyn`과 `dataset`에서 나옴. 15-5: `chan` 23, `select!` 안의 gRPC `health_check`가 `net`으로, 조건 라벨이 바뀐 엣지 3. 15-4 N3: 못 맞춘 요청 넷이 URL 모름으로, 하나는 `dataset`과 함께 빠짐 |
| mdBook | `dyn` 32 → 33 | 15-2: `preprocessor_should_run` → `<CmdPreprocessor as Preprocessor>::supports_renderer`(기본 구현의 override). 감시의 mdbook도 같은 엣지 하나이고 조건 엣지 +1, 추론 엣지 비율 6.17 → 6.34 |
| rust-playground | `chan` 0 → 3, 호출 지점 764 → 781, 모르는 메시지 6 → 5, 추론 엣지 비율 13.64 → 15.29 | 15-5: `Handle::start_request`, `end_request` → `Database::task`(`Message`의 구조체 변형), `CacheTx::get` → `cache_task`(`oneshot::Sender`를 보내는 채널, `select!` 안에서 받음) |
| tokio-console | `chan` 0 → 7, `spawn` 2 → 3, `call` 685 → 684, `dyn` 52 → 55, 조건 엣지 183 → 203, 호출 지점 2,841 → 2,882, 모르는 메시지 3 → 0, 닿지 않는 함수 365 → 250 | 15-5: `<Server as Instrument>`의 메서드 다섯 → `Aggregator::run`(`Command`), `Recorder::record` → `record_io`(`Event`), `watch_details_stream` → `main`(`TaskDetails`). `main`의 `select!` 안 `tokio::spawn(watch_details_stream(..))`이 `call`에서 `spawn`으로, 조건 라벨 18개가 새로 붙음. 15-2: `TableList::render`(`self` 없음)의 구현 셋. 15-4 N1: `console-subscriber`(35)를 workspace 밖 crate로 셈 |
| rustypaste | 모르는 메시지 1 → 0 | 15-5: `mpsc::channel::<Config>()`의 타입을 읽음. 보내는 곳(`src/main.rs:105`)과 받는 곳(`:160`, `:162`)이 모두 `main` 안이라 엣지는 없음 |

- 15-3: tokio-console의 `match args.subcmd`에서 `None` 분기는 `None => {}`라 저장소 함수 호출이 없어 커맨드가 생기지 않음(15-3 절의 추정과 다름). uv와 qdrant도 커맨드가 그대로
- M1 `88e9b4968`을 Linux에서 다시 재는 일은 하지 않음. WorkBite가 이 VM에 없음


## 남은 것

### main에 옮기기

- 개발 VM에서 C3가 들어간 main(`7546bba`)에 `s15`(`f26fce0`까지)를 합침. 합침 커밋 `88ff2e1`, 충돌 없음. `watch/baseline.json`은 양쪽이 고쳤고 Rust 넷은 s15, C/C++ 다섯은 main의 값이 그대로 들어감
- `.gitattributes`(`635f5ef`): C3-4는 이 파일을 건드리지 않음. C3가 더하거나 바꾼 파일 120개에 CR이 없고, 바이너리는 `viewer/dist/atlas.wasm`뿐. 합친 트리에서 `git add --renormalize .` 뒤 바뀌는 파일 0
- 합친 결과에서 확인
  - `scripts/check.sh` PASS(시험 219 통과, 0 실패), `scripts/check-desktop.sh` PASS, `scripts/smoke.sh` PASS
  - uv, qdrant, mdBook의 데이터와 보고서가 s15 실행 파일의 것과 바이트 단위로 같음
  - C/C++ 고정 사례 일곱(`cpp-mini`, `cpp-core`, `cpp-indirect`, `cpp-tests`, `cpp-cli`, `cpp-http`, `cpp-precise`, `--no-cache`)과 감시 다섯(lz4, leveldb, ninja, curl, rocksdb)의 데이터와 보고서가 main 실행 파일의 것과 바이트 단위로 같음
- Windows PC의 main 작업 폴더에 남은 `crates/atlas-pack/src/lib.rs`의 커밋하지 않은 수정은 그 PC에서 정리할 몫. 같은 CRLF 처리가 바탕 커밋 `91fa842`에 들어 있음
- C/C++ 감시 다섯은 main 실행 파일로도 기준과 달랐음(종료 1). 기준은 C3-3(`53e9f17`)이 `1aa2d8d` 위에서 썼고, 그 뒤 C3-1, C3-2, C3-5가 합쳐졌기 때문. 바뀐 항목은 정답 대조의 프로그램 이름(C3-2), 가상 호출의 `dyn`, 미해결 호출(leveldb 159 → 54, ninja 1,424 → 181, rocksdb 81,580 → 35,191)과 그에 따른 엣지 수
- rocksdb 정답 엣지가 71/75였던 것은 정답 파일 쪽 문제였음. 표본 11, 13, 21, 25번에서 override가 있는 가상 메서드 자신의 정의로 가는 엣지를 `call`로 적었음. C3-2가 leveldb 19번, 25번과 `fixtures/cpp-core`에 쓴 규칙(`dyn`)을 나란히 진행한 C3-3이 받지 못한 것. `watch/cpp/rocksdb.json`에서 넷을 `dyn`으로 고쳐 75/75. 추출기 코드는 고치지 않음
- 그 뒤 main 실행 파일(`a8573b0`)로 C/C++ 다섯의 기준을 고침(`--reuse --update`). 고친 뒤 감시 아홉 모두 기준 안(종료 0)

### 재지 못한 것

- Linux 개발 VM에서 잴 것은 모두 잼("합친 뒤 확인"의 개발 VM 절). 남은 것은 아래
- Windows에서 `check.sh`의 웹 화면 빌드(`wasm-bindgen 0.2.130`, `viewer/node_modules`가 없음). 개발 VM에서는 통과
- Windows에서 `cpp_build_is_the_same_with_more_processes` 실패(C3-4). 개발 VM에서는 통과
- M1 `88e9b4968`의 Linux 지도(A3 자료). WorkBite가 개발 VM에 없어 재지 않음
- 감시 엣지 표본 120개(무작위 50, 층화 70) 판정

### 16단계로 넘기는 것

계획서 5장의 표에 15단계에서 나온 것을 더함.

| 무엇 | 15단계에서 나온 것 | 정할 것이나 먼저 있어야 할 것 |
|---|---|---|
| E2 여러 문장 분기를 합성 함수로 | 15-6 E2 자료. 하지 않는 쪽을 권함 | 하지 않을지 정함. 한다면 `symbol` 뜻, `diff`의 이중 변경, uv 90 → 91 |
| 분기 안 호출이 커맨드 트리에서 빠짐 | obsidian 커맨드 62개 중 22개(여러 단계의 핵심 동작 7) | 대상 쪽 정리(T3)로 둘지, 지도에서 보여 줄 다른 방법이 있는지 |
| `shared_calls` 규칙 | 두 분기에서 쓰는 도메인 호출까지 공통 단계로 뺌(`MCP append_note`, `daily`) | 빈도 말고 무엇으로 가를지. uv, qdrant, 감시에 미치는 영향 |
| `TIMER` 오탐 | StackBite `WouldBlock` 대기 `sleep` 셋 | 주기 작업과 대기를 가르는 조건 |
| E3 문자열 `match` 어댑터, `[[dispatchers]]` | 15-6 E3 자료. StackBite는 쓸모 있음, obsidian은 조건부 | 여섯 분기 모양 중 어디까지 따라갈지 |
| 채널 고리 | 양쪽으로 도는 채널 때문에 obsidian 커맨드 넷이 같은 함수 601개에 닿음 | 커맨드별 지도에서 간접 엣지를 끊어 보는 방법(엔진 또는 화면) |
| trait object 좁히기 | StackBite `dyn` 3,501개 중 67%가 구현 둘 이상으로 퍼지는 호출. `report`, `context` 커맨드를 흐림 | trait object가 만들어지는 자리 따라가기, 래퍼 계층 |
| 설정 파일 경고 | 없는 `root`, 같은 `root` 다른 `id`, 같은 `id` 다른 `root`가 모두 조용히 넘어감 | `validate` 경고로 둘지 |
| 외부 요청의 호출자 인자 | obsidian `updater.rs`의 `{api_base}` | 호출자 인자 따라가기, 또는 `atlas.toml`에 적기 |
| `watch<bool>` 신호 | StackBite 모르는 메시지 46개 중 일부 | 신호 채널로 셀지 |
| `#[cfg(test)]` 안 `#[path]` 파일 | StackBite `next_claim`이 그래프 함수로 남음 | 분류 규칙 |
| 시험 선택의 출발점 | M1 `24a1d9dcd`: 지운 함수와 나가는 엣지만 바뀐 함수에서 시작하지 않아 진짜 놓침 35, 판정은 `select` | 지운 함수의 호출자, 엣지가 바뀐 함수를 출발점에 넣을지. 넣으면 고른 수가 얼마나 늘지 |
| 시험 파일 수정 | M1 `069c907b8`: 시험 전용 파일의 헬퍼만 바뀌면 0개를 고름, 놓침 3 | 바뀐 시험 파일(모듈)의 시험을 고르는 규칙 |
| feature로 닫힌 시험 | `stackbite-launcher` `test-child` 통합 시험 121개가 지도에 없음 | crate별 시험 feature를 `atlas.toml`에서 줄지 |
| A2의 5, A3, U1, Q1, S1, 화면, CI | 계획서 5장 그대로 | 계획서 5장 그대로 |
