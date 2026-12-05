# 실제 저장소 둘을 Windows에서 돌려 본 결과와 고칠 것 (2026-11-27)

StackBite Rust workspace와 BiteFoundry obsidian을 Windows에서 처음으로 지도로 만들어 봤다. 이 문서는 두 검토 문서를 하나로 합친 것이다.

- StackBite 검토: 이 폴더의 `REVIEW-stackbite-20261127.md`
- obsidian 검토: `C:/Users/user/.gemini/antigravity-cli/brain/d5ebd4ee-0f18-4e6d-aa62-eff60c44b5dd/repo-atlas-obsidian-improvement-plan.md`

두 문서가 같은 문제를 다른 이름으로 부른 것은 하나로 묶고 번호를 새로 매겼다. 원래 번호는 부록 A에 있다. 수치는 두 데이터에서 잰 것이다. 재지 않고 코드나 규칙에서 미루어 본 것은 "추정"이라고 적었다. 줄 번호는 repo-atlas `1aa2d8d` 기준이다. obsidian 쪽 파일은 `obsidian의 src/…`처럼 저장소 이름을 붙였다.

obsidian 수치는 W1을 고치기 전 실행 파일로 만든 것이고, StackBite 수치는 W1을 로컬에서 고친 뒤 것이다.

## 0. 한눈에

| 번호 | 무엇 | StackBite에서 본 것 | obsidian에서 본 것 | 크기 | 순서 |
|---|---|---|---|---|---|
| W1 | Windows SCIP 경로의 `\` | 파일 0, 함수 0 | 실행 파일 커맨드 없음, examples 함수 11개와 시험 헬퍼 23개가 그래프에 섞임 | 두 줄 + 시험 | 1 |
| W2 | 0개 결과의 오류가 원인을 가리키지 않음 | 색인 209초 뒤 `cmd_none` | 오류 없이 틀린 데이터 | 작음 | 1 |
| W3 | CRLF로 받은 템플릿에서 `pack` 실패 | HTML을 만들지 못함 | 같음(로컬 수정으로 우회) | 작음 | 1 |
| W4 | rust-analyzer가 없는 툴체인에서 바로 실패 | 적지 않음 | 매번 `--rust-analyzer` 지정 | 작음 | 1 |
| A1 | 기본 구현이 있는 trait 메서드 호출이 override로 이어지지 않음 | override 251개가 닿지 않음 | dyn 0(관련 여부 확인 안 함) | 중간 | 2 |
| E1 | clap `Option<Commands>`의 `None =>` 분기 | 해당 없음 | TUI 진입점 없음(로컬 앱 7개 공통 모양) | 작음 | 3 |
| N1 | 어느 프로그램에도 링크되지 않는 crate | 닿지 않는 함수 375개 | 해당 없음(crate 하나) | 작음 | 4 |
| N2 | 시험용 실행 파일이 외부 커맨드로 잡힘 | 커맨드 12개 중 2개 | 해당 없음 | 작음 | 4 |
| N3~N5 | 보고서 노이즈(바깥 HTTP 요청, 상수만 보는 시험, 풀지 못한 호출 분류) | 나누어 보지 않음 | 4건, 1건, 정의 없음 87건 중 대부분 | 작음 | 4 |
| E2 | 여러 문장 분기의 핸들러(인라인) | 재지 않음 | 10건(CLI 7, MCP 3) | 중간, 정할 것 있음 | 5 |
| E3 | 값으로 나누는 분기(문자열 `match`, Action enum)를 커맨드로 못 나눔 | launcher 하나가 함수 63% | TUI 함수 300~350개가 커맨드 하나로(추정) | 중간~큼 | 5 |
| A2 | 채널과 프로세스 사이 경계 엣지 | chan 26(빠진 것은 재지 않음) | chan 0, 메시지 타입 5개 | 중간 | 6 |
| M1 | `diff`의 시험 선택을 재지 않음 | 효과를 모름 | | 측정 | 7 (A1 뒤) |
| A3 | 이번 빌드에서 꺼진 `cfg` 코드 | unix/macOS 전용 파일 35개, 심볼 없는 호출 502개 | 심볼 없는 호출 19개 | 큼 | 8 |
| U1 | 큰 커맨드 화면을 확인하지 못함 | 함수 14,077개 화면 캡처 시간 초과 | | 재야 함 | 8 |
| Q1 | 에이전트용 질의 명령이 없음 | 44MB JSON을 직접 읽음 | 파일별 도달률도 직접 계산 | 중간 | 8 |
| S1 | 의미 보강(BUILD-GUIDE 4단계) | 적지 않음 | 요약 없는 함수 630/891 | 앱마다 작업 | 8 |

- 결과를 가장 크게 바꾸는 것은 W1이다. 정확도에서 가장 큰 것은 StackBite의 A1이다
- obsidian의 도달률 37.0%(330/891)는 W1, E1, E2가 겹친 결과다(obsidian 검토의 분석)
- StackBite에서는 그려진 엣지를 표본으로 대조해 모두 맞았다(2장). obsidian은 표본 대조를 하지 않았다. 두 저장소 모두 문제는 빠진 엣지와 빠진 진입점이다

## 1. 돌린 조건과 결과 크기

| | StackBite | obsidian |
|---|---|---|
| 대상 | WorkBite 저장소 `apps/stackbite/rust`, `main` `6091b182a`와 같은 tree. workspace crate 36개 | `C:\Users\user\source\obsidian` v0.4.8(`1a18dd4`). crate 하나 |
| repo-atlas | `1aa2d8d` + W1 로컬 수정 | `1aa2d8d` + W3 로컬 수정. W1은 고치기 전 |
| rust-analyzer | 1.99.1 (58cf8f9c 2026-10-13, `rust-toolchain.toml`) | `--rust-analyzer "rustup run 1.99.1 rust-analyzer"` |
| 돌린 명령 | `build`(색인과 추출을 따로, `--scip`으로 색인 재사용), `pack` | `build`, `validate`, `pack` |
| 환경 | Windows 11, 기본 feature | Windows 11 |
| 시간, 메모리 | 색인 209.3초(`build.log`), 색인을 다시 쓰면 추출 약 10초. rust-analyzer 작업 집합 최대 7.4GB(PowerShell로 잼) | 재지 않음 |
| 크기 | SCIP 251MB, JSON 44MB, HTML 8.4MB, 보고서 238KB | JSON 2.0MB, HTML 1.5MB, 보고서 8KB |
| 파일, 함수 | 1,906, 22,394 | 47, 891 |
| 엣지 | 52,131 (call 48,929, dyn 3,003, spawn 173, chan 26) | 1,763 (call 1,736, spawn 27) |
| inferred | 3,062 (5.87%) | 0 |
| 시험 (진입 함수 없음) | 9,098 (138) | 279 (1) |
| 커맨드 | 12. 모두 실행 파일 `main` | 60. CLI 28, HTTP 15, MCP 17. 실행 파일 0 |
| 호출 지점 | 180,588: workspace 60,026, 외부 114,252, 지역 값 3,882, 풀지 못함 2,428(심볼 없음 502, 정의 없음 1,926) | 13,494: workspace 2,484, 외부 10,793, 지역 값 111, 풀지 못함 106(심볼 없음 19, 정의 없음 87). 0.79% |
| 닿지 않는 함수 | 3,066: 라이브러리 trait 구현 527, 그 아래 134, 어디서도 2,405 | 561: 라이브러리 trait 구현 19, 그 아래 15, 어디서도 527. 닿는 함수 330(37.0%) |
| 그 밖 | | 요약 없는 함수 630(70.7%), `inlineHandlers` 10, `unknownMessages` 3, `unmatchedRequests` 4 |

obsidian 파일별 도달(닿는 함수/전체, obsidian 검토가 데이터에서 셈):

| 영역 | 파일 | 닿음 |
|---|---|---|
| vault 파서 | `src/vault/parser.rs`, `frontmatter.rs` | 39/39, 16/16 |
| 업데이트, MCP | `src/updater.rs`, `src/mcp.rs` | 17/18, 16/17 |
| 저장소, vault 파일 | `src/storage/db.rs`, `src/vault/fs.rs` | 57/61, 69/79 |
| 데몬, HTTP, 동기화 | `src/daemon.rs`, `src/serve.rs`, `src/sync.rs` | 12/14, 30/36, 30/38 |
| 진입, CLI 라우터 | `src/main.rs`, `src/cli.rs` | 0/1, 0/12 |
| TUI 실행과 상태 | `src/tui.rs`, `src/ui/app.rs` | 1/27, 0/45 |
| TUI 편집기와 그리기 | `src/ui/composer.rs`, `src/ui/inline_editor.rs`, `src/ui/img_preview.rs` | 3/70, 0/44, 0/68 |
| TUI 오버레이와 나머지 UI | `toast.rs`, `theme.rs`, `graph_view.rs`, `overlays/*`, `hitmap.rs`, `sidebar.rs`, `note_view.rs`, `inspector.rs` | 0/약 180 |
| 예제, 시험 | `examples/demo_capture.rs`, `tests/vault_e2e.rs` | 0/11, 0/23 |

## 2. 맞았던 것 (고치지 않아도 되는 것)

StackBite:

- 직접 호출 엣지 무작위 400개를 코드와 대조함. 396개는 호출 이름이 바로 맞고, 나머지 4개는 `use … as`로 별칭을 붙여 부른 호출이라 맞음(400/400). 이름 검색으로는 놓쳤을 엣지임
- dyn 엣지 무작위 150개: 147개가 호출 이름과 맞음. 남은 3개 중 1개(`Prune::pass` → `SystemClock::now`, `self.clock.now()`)를 열어 맞음을 확인함. 2개는 열지 않음
- 함수가 하나도 잡히지 않은 파일은 이유가 있음: 시험 파일 614개(시험으로 따로 셈), examples와 benches 23개, unix/macOS 전용 35개(A3). vendor 45개는 제외 설정
- 닿지 않는 함수에서 `Drop`, `Display`, `From`처럼 라이브러리가 부르는 구현 527개를 따로 빼는 규칙(`libTrait`)이 맞음

obsidian:

- inferred 엣지 0, 풀지 못한 호출 0.79%
- 백엔드 파일은 대부분 닿음(1장 표). 끊긴 곳은 진입과 TUI이고, 원인은 W1, E1, E2
- 라이브러리가 부르는 구현 19개를 따로 셈(`Drop` 11, `Default` 5, `Display`, `PartialEq`, `Debug` 1씩)
- 엣지 표본 대조는 하지 않음

## 3. Windows와 build 실행

`PLAN-rust-9`, `PLAN-rust-11`은 macOS와 Windows 빌드를 범위 밖으로 둔다. 이번에 Windows에서 돌린 것은 StackBite의 `build`, `pack`과 obsidian의 `build`, `validate`, `pack`뿐이다. `diff`, 히스토리, `tui`, 데스크톱, 감시는 둘 다 Windows에서 돌리지 않았다.

### W1. SCIP 경로의 `\`

- 원인: Windows의 rust-analyzer가 SCIP `Document.relative_path`를 `crates\contract\src\lib.rs`처럼 `\`로 씀. 추출기는 이 값을 그대로 저장하고(`crates/atlas-extract/src/index.rs:160`의 `path: d.relative_path.clone()`, `:218`), workspace 쪽 경로는 `workspace.rs:75-80`의 `rel()`이 `/`로 바꿔 둠. 그 뒤 `/`를 전제한 비교가 모두 어긋남
- 같은 원인인데 저장소 모양에 따라 증상이 다름

| 비교하는 곳 | 하는 일 | StackBite (crate 36개) | obsidian (crate 하나) |
|---|---|---|---|
| `workspace.rs:177-182` `package_of` | 파일이 속한 crate를 `"{dir}/"` 접두어로 찾음 | 하위 crate 파일이 모두 빠짐. 파일 0, 함수 0과 맞음 | crate 폴더가 빈 문자열이라 지나감 |
| `lib.rs:1149-1153` `bin_commands` | 함수 파일과 bin `src_path`를 비교 | | `bin:bitefoundry-obsidian` 커맨드가 생기지 않음 |
| `lib.rs:240-243` | `benches/`, `examples/`를 뺌 | | `examples/demo_capture.rs` 함수 11개가 그래프에 섞임 |
| `lib.rs:291` | `tests/` 파일을 시험 전용으로 | | `tests/vault_e2e.rs` 헬퍼 23개가 `Role::Graph`로 들어가고, 통합 시험이 모두 "단위"로 나옴 |
| `config.rs:157-159` | `atlas.toml` `exclude` 접두어 | | `exclude = ["examples/"]`가 맞지 않음 |
| `lib.rs:200` `test_module_dir`, `lib.rs:221` `shared_dirs`, `lib.rs:854` `target_of`, `adapters.rs:425` `bin_of` | 경로로 모듈, 타깃, 실행 파일을 정함 | | `/` 전제. 영향은 재지 않음 |

- 고친 것(StackBite 작업 폴더에서만, 커밋 안 함): `index.rs:160`, `:218`에서 `relative_path.replace('\\', "/")`. 입구에서 바꾸므로 위 표의 비교가 모두 `/` 경로를 받음
- 더 할 것
  - `config.rs`의 `exclude`도 비교 전에 `\`를 `/`로 바꿈(사용자가 `\`로 적은 경우)
  - `atlas-cpp`의 경로(C3-4 계획에 있음), 히스토리 worktree 경로
- 시험: `\` 경로를 넣은 작은 SCIP 고정 사례로 단위 시험. `src\main.rs`, `examples\demo.rs`, `tests\e2e.rs`, `crates\sub\src\lib.rs`를 넣고 실행 파일 커맨드, examples 빼기, `tests/`의 시험 전용과 "통합" 분류, 하위 crate의 `package_of`, `exclude`를 확인. Linux에서도 돎
- 기대: obsidian에 실행 파일 커맨드가 생기고 examples와 시험 헬퍼가 빠짐. obsidian 검토는 도달률이 37.0%에서 84~85% 안팎이 된다고 봄(추정). 고친 뒤 다시 재서 기준으로 삼음

### W2. 0개 결과의 오류가 원인을 가리키지 않음

- 증상(StackBite): 색인 209.3초 뒤 `파일 0, 함수 0, 엣지 0 …`, `ERROR cmd_none  외부 커맨드가 하나도 없음`, `FAIL (오류 1, 경고 0)`. 진짜 원인(경로 불일치)과 다른 것을 가리킴
- 증상(obsidian): 같은 원인에서 오류 없이 틀린 데이터가 나옴
- 고칠 방향
  - 추출 첫 단계에서 "색인 문서 N개 중 workspace 파일과 맞는 것 M개"를 셈. M이 0이면 그 사실과 맞지 않은 경로 예시 셋을 보이고 바로 실패. 일부만 맞으면 경고와 비율
  - N과 M은 실패할 때만이 아니라 `build` 요약과 보고서에 늘 적음
  - `cmd_none`은 함수가 있을 때만 냄
- 시험: W1 고정 사례에서 경로를 일부러 틀리게 해 문구 확인

### W3. CRLF로 받은 템플릿

- 증상: `pack`이 `template: style 자리를 찾지 못함`으로 실패(`crates/atlas-pack/src/lib.rs:144`, `swap`). 템플릿의 자리를 `\n`까지 넣어 찾으므로 CRLF면 맞지 않음
- 원인: git 전역 설정 `core.autocrlf=true`라서 viewer 템플릿이 CRLF로 checkout됨. 저장소에 `.gitattributes`가 없음
- 이번 우회
  - StackBite: 그 clone에서만 `core.autocrlf=false`로 다시 checkout
  - obsidian: `C:\Users\user\source\repo-atlas`에서 `page()`(`lib.rs:276-281`)가 템플릿의 `\r\n`을 `\n`으로 바꾸게 고침. 커밋하지 않음
- 고칠 방향: 둘 다 함
  1. `.gitattributes`에 `* text=auto eol=lf`, 바이너리(`*.woff2`, `*.wasm`, `*.png`, `*.scip`)는 `binary`. obsidian 검토는 `*.html *.js *.css *.json`만 LF로 두는 안을 냈음. 모든 텍스트에 두는 쪽이 다른 파일까지 막음
  2. `pack`이 템플릿을 읽은 뒤 CRLF를 LF로 바꾸고 자리를 찾음. 위 로컬 수정을 CRLF 템플릿 회귀 시험과 함께 커밋
- 함수 본문 해시는 줄 끝을 공백처럼 다루므로(DATA-SCHEMA 5장) 영향 없음
- 확인할 것: CRLF checkout에서 정답 파일 비교와 `scripts/check.sh`가 통과하는지(재지 않음)

### W4. rust-analyzer가 없는 툴체인

- 증상(obsidian): 대상 폴더의 기본 툴체인(stable)에 rust-analyzer 컴포넌트가 없어 rustup 프록시가 `Unknown binary 'rust-analyzer'`로 실패. `--rust-analyzer "rustup run 1.99.1 rust-analyzer"`(`crates/atlas-cli/src/main.rs:56`)를 매번 줘야 했음
- 고칠 방향(`crates/atlas-cli/src/build.rs`)
  1. 기본값 `rust-analyzer`가 rustup 프록시 오류로 실패하면, repo-atlas가 고정한 1.99.1, 그다음 `rustup toolchain list` 가운데 rust-analyzer 컴포넌트가 있는 툴체인 차례로 찾아 `rustup run <툴체인> rust-analyzer`로 다시 함
  2. 쓴 툴체인을 요약과 보고서에 적음
  3. 어디에도 없으면 `rustup component add rust-analyzer` 명령을 보임
- 1.99.1을 먼저 찾는 까닭: rust-analyzer 판에 따라 SCIP kind가 달라질 수 있음(A1). 감시 CI도 이 저장소의 툴체인으로 돎(`.github/workflows/watch.yml`)

### W5. Windows를 지원 범위에 넣을지

Windows에서 쓰려면 고정 사례 하나로 `build → validate → pack → diff`를 도는 스모크가 있어야 한다. W1~W4는 모두 한 번 돌려 보기 전에는 깨진 줄 몰랐다. C/C++은 C3-4가 Windows를 다룰 계획이므로(`PLAN-cpp.md`), Rust 쪽도 같은 단계에서 다룰지 정한다.

## 4. 엣지 정확도

### A1. 기본 구현이 있는 trait 메서드 호출이 override로 이어지지 않음

**잰 것 (StackBite)**

- 기본 구현이 있는 trait 메서드(선언이 함수로 잡힌 것) 216개 가운데 dyn 엣지가 생긴 것이 0개. 기본 구현이 없는 trait 메서드는 806개에 dyn 엣지가 있음
- 그래서 선언에는 닿는데 override에는 닿지 않는 구현 메서드가 251개: launcher 155, remote-bridge 35, management 31, terminal-daemon 20, launcher-kit 8, provider-hooks-testkit 2
- 예
  - `CoordinatorHost::owner_archived`의 기본 구현은 `fn owner_archived(&self, _record: &Value) {}`(`stackbite-launcher-kit/src/owner_lifecycle/native_daemon/mod.rs:214`). 지도는 호출이 이 빈 함수로 간다고만 보여 줌. 실제로 도는 `<OwnerHost<'_> as CoordinatorHost>::owner_archived`(launcher)는 닿지 않음
  - `SeatRuntime::observe_status`(`stackbite-management/src/public_execution_host/interface.rs:299`) → `<HostRuntime as SeatRuntime>::observe_status`가 닿지 않음
  - `LaunchContracts::resolve_frontend`의 구현 셋(`Installed`, `NativeDefault`, `Foreground`)이 모두 닿지 않음

obsidian은 dyn 엣지가 0개다. trait 호출이 적어서인지 이 구멍 때문인지 확인하지 않았다. obsidian 데이터에서 기본 구현이 있는 trait 메서드를 세어 본다.

**원인**

rust-analyzer 1.99.1은 SCIP의 `SymbolInformation.kind`에 기본 구현이 있는 trait 메서드를 `Method`(26)로, 없는 것을 `TraitMethod`(70)로 적는다. `stackbite.scip`에서 직접 읽었다.

| 심볼 | 기본 구현 | kind |
|---|---|---|
| `CoordinatorHost#owner_archived().` | 있음 | 26 Method |
| `SeatRuntime#observe_status().` | 있음 | 26 Method |
| `RecoveryHost#terminate_all().` | 있음 | 26 Method |
| `RecoveryHost#terminate().` | 없음 | 70 TraitMethod |
| `impl#[Reassembler]reserved_bytes().`(고유 메서드) | | 26 Method |

추출기는 `Kind::TraitMethod`일 때만 구현으로 넓힌다(`crates/atlas-extract/src/lib.rs:400` 일반화 코드 좁히기의 자리 모으기, `:457`, `:461`). 기본 구현이 있으면 선언으로 가는 `call` 엣지 하나만 남는다. rust-analyzer의 kind는 코드로 정해지므로 Linux에서도 같을 것이다(추정). 그러면 uv, mdBook, qdrant, 감시 대상의 데이터에도 같은 구멍이 있다(추정, 확인할 것).

**영향**

- 닿는 함수와 닿지 않는 함수(아래 흉내 결과)
- 지도: 실제로 도는 코드 대신 빈 기본 구현을 보여 줌
- 영향 범위와 다시 돌릴 시험: override를 고쳐도 그 함수로 오는 엣지가 없어 어느 커맨드에도 닿지 않는 것으로 나옴. 시험을 덜 고르는 쪽으로 틀림(추정, M1에서 잼)

**고친 뒤 흉내** (좁히기와 링크 규칙을 빼고 엣지를 더한 것이라 최대치)

| | 지금 | 고친 뒤 |
|---|---|---|
| 닿는 함수 | 19,328 | 20,158 |
| 닿지 않는 함수 | 3,066 | 2,236 |
| 그중 라이브러리 trait 구현 제외 | 2,539 | 1,709 |
| 거기서 N1 crate와 시험 파일 제외 | 1,833 | 1,019 |

override 251개는 모두 닿게 된다.

**고칠 방향**

- trait 메서드인지를 SCIP kind가 아니라 소유자로 판정: 심볼에서 메서드 부분을 뗀 `…/CoordinatorHost#`의 kind가 `Kind::Trait`이면 trait 메서드. `Index::is_trait_method` 같은 함수 하나를 두고 세 곳(`lib.rs:400`, `:457`, `:461`)이 함께 씀
- 기본 구현으로 가는 `call` 엣지는 그대로 둠(override하지 않은 구현이 그것을 부름). 거기에 override마다 dyn 엣지(inferred)를 더함. 일반화 코드 좁히기와 링크 규칙도 같은 자리에 그대로 적용
- 연관 함수(`T::m()`, self 없음)도 소유자 판정으로 함께 처리됨. 기본 구현이 있는 연관 함수의 kind는 확인하지 않음
- kind 대신 소유자를 보면 rust-analyzer 판이 바뀌어도 덜 흔들림

**고정 사례와 확인**

- `fixtures/extract-generic`에 추가: 기본 구현이 있는 trait 메서드, override 둘, override하지 않는 구현 하나. 일반화 함수와 `&dyn`으로 각각 부름. 기대 엣지: 기본 구현으로 `call`, override 둘로 `dyn`. 일반화 호출은 넘긴 타입의 override만 남음
- StackBite: override 251개가 닿는지, 새로 생긴 dyn 엣지 무작위 50개의 정확도
- obsidian: dyn 엣지가 생기는지
- uv, mdBook, qdrant, 감시 대상: 정답 파일과 감시 기준 수치가 바뀌면 바뀐 이유를 하나씩 씀

### A2. 채널과 프로세스 사이 경계 엣지

**잰 것**

- obsidian: 채널 메시지 타입 `CoreEvent`, `SyncCommand`, `FsSignal`, `ReaderMsg`(mpsc)와 `FocusTarget`(watch)이 있는데 `chan` 엣지가 0개. 보고서 `unknownMessages` 3
- StackBite: chan 26. 빠진 것이 있는지는 재지 않음

**원인** (obsidian 검토가 코드에서 찾은 것)

1. `tokio::select!` 안의 호출을 못 봄. `syn::visit`는 매크로 토큰을 풀지 않음. 그래서 obsidian의 `run_tui`(`src/tui.rs:895`)와 `src/sync.rs`에서 `select!` 안의 `events_rx.recv()`, `cmd_rx.recv()`, `fs_rx.recv()`, `physics_tick.tick()`, `tick.tick()`, `app.dispatch(…)`가 호출과 조건에서 빠짐
2. 구조체 필드의 Receiver. obsidian의 `TerminalEventReader::recv`(`src/tui.rs:565-570`)는 `self.rx.recv().await`를 부름. 메시지 타입은 함수 본문 글자에서 정규식 `(?:Receiver|Sender|channel)\s*(?:::)?<\s*(?:[\w]+::)*(\w+)`(`adapters.rs:1875`)로 찾으므로 필드 타입(`mpsc::UnboundedReceiver<ReaderMsg>`)을 읽지 못함
3. 변수를 보내는 `send`. obsidian의 `self.focus_tx.send(target)`(`src/sync.rs:165`), `shutdown_tx.send(())`(`src/daemon.rs:385`)는 인자 타입(`c.arg_type`)이 없어 `unknownMessages`로 감. SCIP `local_info`에 `target: FocusTarget` 같은 시그니처가 있는데 쓰지 않음(`adapters.rs:1166-1180`, `1874-1905`)
4. `watch` 수신. `RECV_NAMES`(`adapters.rs:101-107`)에 `changed`, `borrow`, `borrow_and_update`가 없음
5. 로컬 TCP 데몬 IPC. obsidian `src/daemon.rs:93-112`의 `ClientOp`(`Status`, `Reindex`, `Shutdown`)는 HTTP나 gRPC가 아닌 loopback TCP JSON-Lines라서 `send_rpc`에서 데몬 핸들러로 가는 엣지가 없음

**고칠 방향**

1. `select!`(`tokio::select!`, `futures::select!`)의 토큰을 최상위 `,` 단위로 나눠 `pat = future [, if guard] => body` arm으로 읽음. `future`와 `body`를 `syn::Expr`로 파싱해 호출과 조건 방문에 넣음(`crates/atlas-extract/src/syntax.rs`). 조건 라벨은 `select: events_rx.recv()`, `select: physics_tick.tick() if graph_animating` 꼴
2. 메시지 타입을 SCIP에서 얻음. 보내는 쪽은 인자 자리의 지역 심볼 시그니처, 받는 쪽은 receiver 식(`self.rx`, `events_rx`)의 필드나 지역 심볼 시그니처에서 제네릭 인자를 읽음. `()`를 보내는 채널은 신호 채널로 따로 표시
3. `RECV_NAMES`에 `changed`, `wait_for`, `borrow`, `borrow_and_update`를 더함
4. obsidian의 `std::thread::Builder::new().name(…).spawn(move || …)`(`src/tui.rs:531-555`)에서 `spawn` 엣지와 그 안의 `tx.send(ReaderMsg::…)` 채널 엣지가 붙는지 단위 시험으로 확인
5. IPC는 당분간 `atlas.toml`의 `[[couplings]]`로 이음(T1). 나중에 `serde(tag = "type")` 직렬화 타입으로 맞추는 어댑터를 검토

- 기대: obsidian의 채널 다섯이 `chan` 엣지로 이어지고 `unknownMessages`가 3에서 0~1(추정)
- 확인: StackBite chan 26이 바뀌는지, 감시 대상의 기준 수치

### A3. 이번 빌드에서 꺼진 `cfg` 코드

- 잰 것
  - StackBite: Windows 색인에서 unix/macOS 전용 파일 35개에 함수가 하나도 없음. 이름 자리에 심볼이 없는 호출 502개(`callSites.noSymbol`. `lib.rs:123` 주석대로 대부분 꺼진 `cfg` 코드)
  - obsidian: 심볼 없는 호출 19개. obsidian 검토는 대부분 `#[cfg(unix)]` 분기로 봄
- 예: `strip_deleted`(`stackbite-launcher-kit/src/lifecycle_control/process.rs:218`)는 `#[cfg(target_os = "linux")]` 블록에서만 불리는데 "어디서도 닿지 않음"으로 나옴
- StackBite는 Windows 전용과 Unix 전용 코드가 많아서 크게 맞음. 한 플랫폼 지도로는 정리 후보를 고를 수 없음
- 고칠 방향(두 단계)
  1. 싼 것: syntax tree에서 꺼진 `cfg` 아래 항목과 블록을 찾아 그 안의 호출 이름을 모음. 닿지 않는 함수 중 이름이 그 목록에 있으면 "다른 빌드에서 불릴 수 있음"으로 따로 셈. 엣지는 만들지 않음(이름만 보고 엣지를 만들지 않는 규칙을 지킴)
  2. 큰 것: 대상 플랫폼마다 색인해서 합침. `[index]`에 `targets`를 두고 rust-analyzer `cargo.target`으로 색인. 함수 id가 같으면 하나로 합치고 함수와 엣지에 `platforms` 선택 항목을 둠(DATA-SCHEMA 변경)
- 확인할 것: Windows에서 Linux target 색인이 되는지(빌드 스크립트와 proc-macro는 호스트에서 돎). 안 되면 플랫폼마다 그 OS에서 색인해 합침

## 5. 진입점

### E1. clap `Option<Commands>`의 `None =>` 분기

- 잰 것: obsidian의 `src/cli.rs:616-621`

  ```rust
  match cli.command {
      None => {
          let vault = resolve_active_vault(&cfg, cli.vault.as_deref())?;
          let storage = Storage::open_default()?;
          tui::run_tui(cfg, vault, storage).await
      }
      Some(Commands::Vaults { action }) => ...
  ```

  clap derive 어댑터(`adapters.rs:1561-1583`)는 `Some(Commands::…)` arm만 모으고 같은 `match`의 `None` arm을 보지 않음. 그래서 TUI 진입점이 없음
- obsidian 검토에 따르면 로컬 BiteFoundry 앱 7개(`obsidian`, `teams`, `outlook`, `onenote`, `sharepoint`, `atlassian`, `notion`)가 모두 `Option<Commands>` + `None => tui::run_tui(…)` 모양. 다른 여섯은 이번에 지도를 만들지 않음
- W1만 고쳐도 실행 파일 커맨드가 생겨 TUI에 닿지만, `main → cli::run` 아래에 TUI, CLI 28개, HTTP, MCP가 함께 들어가 TUI 경로만 따로 볼 수 없음
- 고칠 방향(`adapters.rs:1548-1683`): 서브커맨드 `match`(`match_at`)에 `None`(`Option::None`) arm이 있고 형제 arm이 맨 위 `Subcommand` enum의 `Some(…)`이면 그 arm을 커맨드로 만듦
  - id: 실행 파일 이름. 서브커맨드 id는 그 뒤에 단어가 붙으므로 겹치지 않음
  - 핸들러: 지금의 arm 핸들러 규칙(`arm_handler_shared`). obsidian은 `obsidian_cli::tui::run_tui`
  - 그룹: 핸들러 경로에 `tui`가 있으면 `TUI`, 아니면 `CLI`(obsidian 검토의 안). 이름으로 고르는 규칙이라 받아들일지 정할 것
  - 설명: `#[derive(Parser)]`의 `about`이나 핸들러 문서 주석의 첫 문장
  - 화면: 커맨드 목록에서 실행 파일 그룹을 아래로 두고 TUI, CLI, HTTP API, MCP를 먼저 보임
- 고정 사례: `fixtures/extract-clap`에 `Option<Commands>`와 `None` arm을 더함

### E2. 여러 문장 분기의 핸들러

- 잰 것: obsidian `inlineHandlers` 10

| 커맨드 | 자리(obsidian) | 분기 모양 |
|---|---|---|
| `MCP read_note` | `src/mcp.rs:225` | `read_note_projected`, `load_note_content`, `load_note_detail` 세 갈래 이른 반환 |
| `MCP append_note` | `src/mcp.rs:344` | `resolve_note_path` → `safe_vault_path` → `append_to_note` → `sync_paths` 뒤 `json!`(마지막 값은 `rel_path`만 씀) |
| `MCP daily_note` | `src/mcp.rs:426` | `ensure_daily_note`와 조건부 `append_to_note` 이른 반환 |
| `tags` | `src/cli.rs:1178` | `if/else`로 `find_by_tag`와 `list_tags` |
| `doctor` | `src/cli.rs:1379` | 진단 호출 여럿(`native_obsidian_config_path`, `merged_vaults`, `detect_graphics_caps` 등)을 그 자리에서 JSON으로 |
| `vaults list` | `src/cli.rs:624` | 클로저 안에서 `sync_vault`, `note_count` |
| `notes read` | `src/cli.rs:881` | `--json`, `--full`, 짧은 출력 세 갈래 |
| `alias install`, `uninstall`, `status` | `src/shell_alias.rs:562`, `:687`, `:772` | `cmd_alias`의 세 분기를 모두 그 자리에서 처리 |

- 반대 경우: obsidian 검토는 `init`의 핸들러가 하위 단계 `upsert_vault` 하나로 잡혀 앞뒤 초기화 단계가 트리에서 잘린다고 봄
- 지금 규칙: `docs/BUILD-GUIDE.md` 2.2. 13단계 13-2의 `block_handler`(`adapters.rs:699-841`)와 14-1의 `let` 따라가기. 마지막 식이 저장소 함수를 부르면 그 함수, 마지막 식이 호출이 아닌데 공통 단계가 아닌 저장소 함수를 골라 부르면 인라인, 그 밖에는 마지막 값이 어느 `let`의 호출에서 왔는지 따라감. 커맨드의 `root`가 함수 하나라서 생긴 규칙. C/C++(C2)도 같은 결정을 함(람다가 저장소 함수 하나만 부르면 그 함수, 아니면 `inlineHandlers`)
- 안 (obsidian 검토)
  1. 분기를 합성 함수로 만듦(obsidian 검토가 권함): id `{감싼 함수 id}::arm[{커맨드}]`, 파일과 줄과 코드는 그 arm의 범위, 엣지는 arm 안의 호출과 조건. 커맨드 `root`가 이 함수. 공통 단계를 뺀 저장소 호출이 하나 이상이면 만들고, `init`처럼 도메인 호출이 둘 이상이고 반환 흐름이 여럿이면 이것으로 올림. 데이터 형식, 엔진, 화면은 그대로
  2. `Command.roots: Vec<String>`: 형식, 엔진, 화면, wasm을 모두 고침. arm의 조건과 코드가 보이지 않음
- 기대(안 1, 추정): `inlineHandlers` 10 → 0, MCP 17 → 20, CLI 28 → 35
- 정할 것: 안 1은 13-2와 C2가 "이유 있는 인라인"으로 둔 결정을 바꾼다. 정하기 전에 확인할 것
  - 합성 함수에는 SCIP 심볼이 없음. `validate`의 `fn_symbol_missing` 경고(DATA-SCHEMA)에 걸리는지
  - arm만 바뀐 커밋의 `diff`와 히스토리, 검색 결과
  - 감시 대상과 uv, qdrant의 커맨드 수 변화(13-2는 uv 90, qdrant 224를 맞춤)
- 대상 저장소 쪽 대안: MCP 도구 셋을 핸들러 메서드로 빼기(T3)

### E3. 값으로 나누는 분기를 커맨드로 못 나눔

두 저장소 모두 실행 중 값(문자열이나 enum)으로 핸들러를 고르는 `match`가 진입점 노릇을 한다. 지금 어댑터는 clap, HTTP, MCP처럼 알려진 프레임워크 모양만 커맨드로 나눈다. 그래서 커맨드 하나가 저장소 대부분을 품는다.

**StackBite: 손으로 짠 CLI 분기**

- 잰 것: 어댑터 결과가 routes 0, rpcs 0, subcommands 0, exports 0, timers 0. 커맨드 12개가 모두 실행 파일 `main`. `stackbite-launcher` 하나가 함수 14,077개(전체의 63%)에 닿고 최대 35촌
- 지도가 "거미줄"로 보인 큰 이유가 이것이다. repo-atlas의 핵심인 커맨드별 지도가 StackBite에서는 실행 파일 단위로만 나옴
- 분기 모양
  - 문자열 → enum: `"start" => Self::Start`(`crates/stackbite-management/src/agent_cli/launch_commands/mod.rs:71`). 그 enum을 다시 `match`
  - 문자열 → 정적 표: `"policy-register" => &POLICY_REGISTER`(`agent_cli/seat_writes.rs:191`)
  - 문자열 arm 안에서 바로 처리: `"inbox" => { … }`(`agent_cli/route.rs:834`)
  - launcher: `native_dispatch::dispatch(&route, &argv, …)`(`crates/stackbite-launcher/src/main.rs:158`)

**obsidian: TUI Action 분배 함수**

- W1과 E1을 고친 뒤에는 `tui::run_tui` → `AppState::dispatch`(obsidian `src/ui/app.rs:1321`) → `AppState::dispatch_core`(`:1452`, 이미 hub로 잡힘)로 이어져 UI, 오버레이, 편집기, 이미지 함수 300~350개가 커맨드 하나 아래에 모임(추정)
- obsidian 검토에 따르면 앱 7개가 모두 `Action` enum + `AppState::dispatch_core(&mut self, action: Action, ui: &mut UiState)` 모양(Elm/TEA 꼴)
- HTTP API(15)와 MCP(17)는 기능별로 나뉘어 있어 "노트 검색은 어디서 처리하나"를 바로 찾지만, TUI의 사용자 동작(Quick Switcher, 인라인 편집, 그래프 보기, HTML 미리보기, 이미지 미리보기, 맥락 메뉴 등)은 따로 볼 수 없음

**고칠 방향**

1. 먼저 `atlas.toml`의 `[[commands]]`로 손으로 적어 봄(이미 지원함). StackBite 하위 명령 몇 개(T2), obsidian TUI 진입점과 허브(T1). 커맨드별 지도가 쓸모 있는지 봄
2. 쓸모 있으면 어댑터를 만듦
   - 문자열 `match` 어댑터(StackBite): C++ C2-3(argv 문자열 비교 사슬, `{"이름", 함수}` 표)과 같은 생각. `&str`을 `match`하고 arm 패턴이 문자열 리터럴인 곳에서 핸들러를 이렇게 찾음
     - arm이 저장소 함수를 부르면 그 함수
     - enum variant를 만들면 그 variant로 나뉘는 다음 `match` arm. clap derive 어댑터의 enum 추적을 다시 씀
     - 정적 값을 가리키면 그 값의 함수 필드
     - 아무 문자열 `match`나 커맨드로 만들지 않도록, 그 `match`가 실행 파일 `main`에서 닿고 값이 `std::env::args`나 `args_os`에서 왔을 때만 커맨드로 봄. 이름이 겹치면 `commandCollisions`
   - Action 분배 함수(obsidian): 값이 argv가 아니라 키 입력에서 오므로 저절로 찾기 어려움. `atlas.toml`에 `[[dispatchers]]`를 둠

     ```toml
     [[dispatchers]]
     function = "obsidian_cli::ui::app::AppState::dispatch_core"
     enum_name = "Action"
     group = "TUI 액션"
     verb = "ACT"
     ```

     그 함수의 `Action::Variant => …` arm을 커맨드로 펼침. 핸들러는 clap `Subcommand`와 같은 규칙(E2를 정하면 그 결과 포함). variant가 많으면(obsidian 검토는 50개 넘을 때로 봄) 커서 이동 같은 것까지 펼치지 않도록, 공통 단계를 뺀 호출이 둘 이상이거나 모듈 경계를 넘는 arm만 올리는 선택, 또는 `Overlay` enum(`QuickSwitcher`, `HtmlPreview`, `ImagePreview`, `NoteForm`, `FilePicker`, `VaultSwitcher`, `Settings`, `Confirm`, `ContextMenu`, `Links`) 단위로 묶는 선택을 둠
   - `[[dispatchers]]`는 `atlas.toml`의 새 표다. `config.rs`가 `deny_unknown_fields`라서 설정 구조체와 맨 위 주석, BUILD-GUIDE를 함께 고침
- 정답 목록: StackBite의 `agent_cli/command_pages.json`에 하위 명령 목록이 있음. 공개 저장소 정답 목록처럼 대조에 씀
- 큰 커맨드를 보는 다른 길은 U1의 crate 요약 화면

## 6. 프로덕션이 아닌 코드와 보고서

obsidian에서 examples와 시험 헬퍼가 그래프에 섞인 것은 W1 때문이라 여기서 다루지 않는다.

### N1. 어느 프로그램에도 링크되지 않는 crate

- 잰 것(StackBite): workspace 36개 중 어느 실행 파일(bin, cdylib, staticlib)의 일반 의존에도 들지 않는 crate 6개. 함수 508개이고, 그중 375개가 라이브러리 trait 구현이 아닌데 닿지 않음
  - dev 의존으로만 쓰임: `stackbite-test-support`, `stackbite-connect-testkit`, `stackbite-provider-hooks-testkit`, `stackbite-terminal-pty-windows-testkit`, `stackbite-terminal-runtime-testkit`
  - workspace 안에서는 아무도 의존하지 않음: `stackbite-workbite-terminal-view`(workspace 밖 WorkBite 코드가 씀)
- 원인: `TestOnly`는 `#[cfg(test)]`와 시험 파일로 정함(`lib.rs`의 `Role`). dev 의존으로만 쓰는 crate의 함수는 그래프 함수로 들어감
- 고칠 방향: `Workspace`가 이미 dev 의존을 뺀 의존을 읽고 `linkable()`을 만든다(`workspace.rs`). 같은 정보로 어느 실행 파일에도 링크되지 않는 crate를 구함
  - dev 의존으로만 쓰이는 crate의 함수는 시험 지원 코드(`TestOnly`)로 둠
  - 아무도 의존하지 않는 crate는 보고서 `unreached`에 "workspace 밖에서 쓰는 라이브러리" 칸으로 둠. RESULT-rust-11 9장의 닫힌 세계 규칙 문제(라이브러리 공개 API로만 넘어오는 구현)와 같은 뿌리이므로 함께 다룸
- 확인: StackBite 수치, 고정 사례 정답 파일 변화

### N2. 시험용 실행 파일이 외부 커맨드로 잡힘

- 잰 것(StackBite): 커맨드 12개 중 `stackbite-outer-host-test-fixture`(`crates/terminal-host/src/bin/outer-host-test-fixture.rs`), `stackbite-pty-test-fixture`(`crates/pty-windows/src/bin/pty-test-fixture.rs`) 둘은 시험만 부르는 실행 파일. 시험이 `env!("CARGO_BIN_EXE_stackbite-pty-test-fixture")`처럼 부름(`crates/pty-windows/tests/native.rs:19`, `crates/terminal-host/tests/redirected.rs:7`)
- 고칠 방향: 시험 코드에서만 `CARGO_BIN_EXE_<이름>`으로 부르는 bin은 "시험 도구" 그룹으로 옮기고 커맨드 목록에서 기본으로 숨김. 지금도 `exclude`로 경로를 뺄 수 있지만 함수까지 빠짐

### N3. 바깥 HTTP 요청이 `unmatchedRequests`로

- 잰 것(obsidian): `unmatchedRequests` 4. `GET /repos/{repo}/releases/latest`(obsidian `src/updater.rs:100`)와 경로가 빈 `GET` 셋(`:274`, `:294`, `:318`). 모두 GitHub Releases API 요청(obsidian 검토)
- 고칠 방향(`adapters.rs:1908-1934`): URL이 바깥 호스트 리터럴이면 `unmatchedRequests` 대신 `externalRequests` 칸으로 나눔. 또는 `atlas.toml`에 바깥 요청을 무시하는 설정
- C/C++ C2에서 남은 "호스트를 보지 않는 클라이언트 요청 대조"(RESULT-cpp-2 6장)와 같은 문제라 함께 다룸

### N4. 상수만 보는 시험

- 잰 것(obsidian): `testsWithoutEntry` 1. obsidian의 `test_windows_mouse_capture_mode_bits`(`src/tui.rs:1163-1168`)는 함수를 부르지 않고 `win_console::TUI_MOUSE_CAPTURE_MODE` 비트만 `assert_eq!`로 봄
- 고칠 방향(`lib.rs:640` 근처): 시험이 저장소 함수는 부르지 않지만 저장소의 `const`, `static`, 타입을 참조하면 따로 셈(`testsConstOnly`)
- StackBite의 138개는 나누어 보지 않음

### N5. 풀지 못한 호출의 분류

- 심볼 없음: 대부분 꺼진 `cfg` 코드(`lib.rs:123` 주석). StackBite 502, obsidian 19. A3에서 다룸
- 정의 없음: obsidian 87 가운데 대부분이 `clone()`, `default()`(보고서 `unresolvedCallSites`). `#[derive(Clone, Default)]`가 만든 구현이라 정의 자리가 없음. StackBite 1,926은 나누어 보지 않음
- 고칠 방향(`lib.rs:760-776`): SCIP 심볼이 `core::clone::Clone#clone().`, `core::default::Default#default().`의 derive 구현이면 `derived`로 따로 셈. 그러면 진짜 못 푼 호출만 남음

## 7. 아직 재지 않은 것

### M1. `diff`의 시험 선택

- 이번에 가장 기대한 쓰임이다. StackBite는 지금 `scripts/qa/select_tests.py`로 crate 단위로 시험을 고르고, 실제로는 매번 두 플랫폼에서 9천여 개를 다 돌린다. 함수 단위로 맞게 고르면 효과가 큼(추정)
- A1을 고치기 전에 재면 override를 고친 커밋에서 덜 고른 결과가 나오므로 A1 뒤에 잼
- 방법
  - next080 정리 작업의 lane 커밋 5~10개를 씀(WorkBite의 `work/next080-20261125/IM-*`, `W2-*` 브랜치가 남아 있음). 바꾼 범위가 좁은 것과 넓은 것을 섞음
  - 커밋마다 셋을 비교: (a) `repo-atlas diff`가 고른 시험, (b) `select_tests.py`가 고른 crate의 시험 수, (c) 일부러 회귀를 넣었을 때 실패하는 시험 중 (a)가 놓친 것
  - 기준: 놓친 것 0이 먼저이고, 그다음이 고른 수
- 비용: 히스토리는 커밋마다 다시 색인한다(`--scip`은 스냅샷 하나에만 쓸 수 있음). StackBite에서 커밋당 약 3.5분, 7.4GB이므로 커밋 10개면 `--jobs 1`로 35분 안팎(추정). 결과 시간을 적음
- Windows에서 재려면 W5의 `diff` 스모크가 먼저

### U1. 큰 커맨드 화면

- 잰 것(StackBite): `stackbite-phone-state`(함수 55개) 화면은 그래프, 촌수, 코드 패널이 정상(Aside 캡처). `stackbite-launcher`(함수 14,077개) 화면은 페이지 스크립트 응답이 2ms였지만 캡처가 두 번 다 시간 초과. 원인 모름
- 할 것: RESULT-rust-11 11-1처럼 Chromium에서 첫 그리기와 클릭 지연을 잼. 400개를 넘으면 hub를 접고 깊이로 자르는 규칙이 이 크기에서 어떻게 보이는지 봄. obsidian의 TUI 커맨드(E1 뒤 300~350개, 추정)도 같은 규칙에 걸림
- 제안: crate 단위 요약 화면. StackBite 데이터에서 crate 35개, crate 사이 호출 10,745개(20.6%), 156쌍. 가장 굵은 줄은 `stackbite-launcher → stackbite-management` 1,704개. 반대 방향 `management → launcher` 501개, `launcher-kit → launcher` 293개는 모두 inferred dyn이라 점선으로 그림. 이 크기 저장소에서는 함수 그래프보다 이 화면을 먼저 보게 됨

### Q1. 에이전트용 질의 명령

- 두 분석 모두 데이터 JSON을 스크립트로 직접 읽어서 했다
  - StackBite(44MB): 많이 불리는 함수(`Error::new` 635곳, `support::invalid` 265곳, `Error::coded` 253곳), 많이 부르는 함수(`Services::open` 78개, `RoomPlacedAuthority::create_on` 52개, `NativeLifecycle::recovering_user_stop` 51개), crate 경계 호출, 반대 방향 엣지가 inferred인지, 닿지 않는 원인
  - obsidian: 파일별 도달률(1장 표)
- CLI는 `build`, `validate`, `diff`, `tui`, `pack`뿐이라 이런 질문마다 JSON을 새로 읽어야 함
- 제안: `repo-atlas query`(JSON 출력). 엔진에 있는 계산을 내보내는 정도로 시작함
  - `fanin`, `fanout`
  - `crates`: crate 사이 호출을 call과 dyn, inferred로 나눔
  - `reach --by file`: 파일이나 모듈별 닿는 함수 수
  - `path <from> <to>`
  - `unreached --why`: A1, A3, N1 원인별
  - `impact <함수>`
- 사용 소감에서 나온 제안이라 기준 수치는 없음

## 8. 의미 보강 (S1)

- `build`는 함수의 문서 주석에서 `summary`와 `doc`을 만든다(DATA-SCHEMA). 나머지는 BUILD-GUIDE 4단계(LLM, `enrich.json`)에서 채움
- 잰 것(obsidian): `summaryMissing` 630/891(70.7%). 문서 주석에서 얻은 요약은 261개. 검색어(`keywords`), 사람 말로 바꾼 조건 라벨(`cond`는 지금 조건식 원문), 예시 질문(`ui.samples`)이 없음. StackBite는 이 수를 적지 않음
- 채울 것(`docs/AGENT-PROMPT.md`)
  1. `summary`: 요약 없는 함수, 특히 obsidian의 `src/ui/*`, `img_preview.rs`, `vault/fs.rs`, `storage/db.rs`
  2. `keywords`: 코드 이름과 도메인 말을 잇는 검색어. 예: `wikilink`, `backlink`, `FTS5`, `WAL`, `halfblock`, `kitty`, `sixel`, `WYSIWYG`, `debounce`, `DNS rebinding`
  3. `cond`: 조건식 원문을 사람 말로
  4. `ui.samples`: 새로 온 사람이 물을 질문 5~7개
- 순서(obsidian 검토의 안): hub와 커맨드 핸들러(150~200개)를 먼저 하고, 나머지는 모듈별로 나눠 병렬로 함. 다시 빌드해도 보강이 남도록 본문 해시로 맞춤. 지금 `build`가 앞서 만든 보강을 다시 넣는 길이 있는지는 확인하지 않음

## 9. 대상 저장소 쪽에서 바로 할 수 있는 것

### T1. obsidian `atlas.toml` 초안

엔진을 고치기 전에도 쓸 수 있다. 다만 W1을 고치기 전에는 Windows에서 `exclude`가 맞지 않으므로 W1 뒤에 둔다. 키는 `config.rs`(`deny_unknown_fields`)와, 함수 id는 W1 전 `obsidian.json`과 대조해 모두 있음을 확인했다.

```toml
[repo]
name = "bitefoundry-obsidian"
badge = "4-in-1 Terminal Obsidian (TUI · CLI · HTTP · MCP)"

exclude = ["examples/", "benches/"]

[policy]
full_run_paths = ['(^|/)(Cargo\.lock|Cargo\.toml|build\.rs)$', '^src/models\.rs$', '^src/config\.rs$']
full_run_label = "Cargo.toml, Cargo.lock, models.rs, config.rs"

# 1. TUI 진입점. E1을 고치면 저절로 생기므로 그때 지움
[[commands]]
id = "tui:obsidian"
group = "TUI"
verb = "TUI"
label = "bitefoundry-obsidian (Interactive TUI)"
root = "obsidian_cli::tui::run_tui"
desc = "Launch the interactive Ratatui note browser, inline WYSIWYG editor, graph view, and HD media previewer"

# 2. TUI 안의 허브. E3 전에 TUI 안을 나눠 보려는 임시 수단
[[commands]]
id = "tui:dispatch"
group = "TUI"
verb = "TUI"
label = "TUI Action Dispatcher"
root = "obsidian_cli::ui::app::AppState::dispatch"
desc = "Central TEA action dispatcher handling navigation, inline editing, overlays, graph physics, and vault reload"

[[commands]]
id = "tui:draw"
group = "TUI"
verb = "TUI"
label = "TUI Frame Renderer"
root = "obsidian_cli::ui::draw"
desc = "Ratatui 3-pane layout renderer (sidebar, markdown canvas / graph, inspector, overlays, pixel graphics)"

[[commands]]
id = "tui:watcher"
group = "내부 트리거"
verb = "WATCH"
label = "Background Vault Watcher"
root = "obsidian_cli::sync::spawn_vault_watcher"
desc = "Incremental notify filesystem watcher with bounded debounce, symlink guard, and path-scoped SQLite FTS5 indexing"

# 3. 호출 그래프에 보이지 않는 채널, IPC, 공유 저장소. A2를 고치면 채널 둘은 엣지로 대신함
[[couplings]]
id = "channel-core-event"
label = "CoreEvent 비동기 채널 (Watcher → TUI)"
functions = [
  "obsidian_cli::sync::spawn_vault_watcher",
  "obsidian_cli::tui::run_tui"
]
note = "mpsc::unbounded_channel::<CoreEvent>로 백그라운드 인덱싱 완료 및 동기화 상태를 TUI 이벤트 루프에 전달"

[[couplings]]
id = "channel-sync-command"
label = "SyncCommand 제어 채널 (TUI → Watcher)"
functions = [
  "obsidian_cli::sync::SyncController::reindex_now",
  "obsidian_cli::sync::SyncController::switch_vault",
  "obsidian_cli::sync::spawn_vault_watcher"
]
note = "사용자의 수동 리인덱스/볼트 전환 요청을 워처 태스크로 전송"

[[couplings]]
id = "daemon-ipc"
label = "로컬 Loopback TCP 데몬 IPC (CLI/TUI ↔ Daemon)"
functions = [
  "obsidian_cli::daemon::start_daemon",
  "obsidian_cli::daemon::stop_daemon",
  "obsidian_cli::daemon::daemon_status",
  "obsidian_cli::daemon::run_daemon_foreground"
]
note = "obsidian-daemon.json + 시크릿 토큰 기반 loopback TCP JSON-Lines RPC (Status, Reindex, Shutdown)"

[[couplings]]
id = "shared-sqlite-wal"
label = "공유 SQLite WAL + FTS5 인덱스"
functions = [
  "obsidian_cli::storage::db::Storage::open_default",
  "obsidian_cli::storage::db::Storage::sync_vault",
  "obsidian_cli::storage::db::Storage::sync_paths"
]
note = "TUI, CLI, HTTP API, MCP 서버, 백그라운드 데몬이 단일 SQLite WAL 인덱스를 공유"

[ui]
start = { command = "tui:obsidian" }
search_placeholder = "예: 위키링크 파싱, 백그라운드 파일 감시, MCP read_note, 인라인 편집 저장…"
samples = [
  "TUI를 실행하면 키 입력과 파일 변경이 화면에 반영되는 흐름은?",
  "MCP 도구 read_note / search_notes는 어떤 경로로 볼트를 읽나?",
  "로컬 파일이 수정될 때 전체 스캔 없이 SQLite FTS5가 갱신되는 과정은?",
  "HTTP API 서버의 Host/Origin 보안 가드는 어디서 검사하나?",
  "이미지/HTML 미리보기가 Kitty·Sixel·Halfblock으로 분기되는 위치는?"
]
```

- `tui:dispatch`, `tui:draw`는 프로세스 밖에서 부르는 진입점이 아니라 TUI 안의 허브다. AGENT-PROMPT의 "외부 커맨드" 정의와 다르므로 E3이 들어오면 뺀다

### T2. StackBite `[[commands]]` 시험

E3 1단계다. StackBite workspace에 `atlas.toml`을 두고 `agent_cli/command_pages.json`의 하위 명령 몇 개를 `[[commands]]`로 적어, 커맨드별 지도가 launcher 하나보다 쓸모 있는지 본다.

### T3. obsidian 코드 정리 (선택)

E2를 엔진에서 푸는 것과 따로, obsidian 코드 쪽에서 정리할 만한 것:

1. obsidian `src/mcp.rs`의 인라인 도구 셋(`read_note`, `append_note`, `daily_note`)을 `handle_read_note`, `handle_append_note`, `handle_daily_note` 메서드로 뺌. 나머지 17개 도구는 이미 핸들러 하나씩이라 모양이 같아지고 단위 시험에서 바로 부를 수 있음
2. obsidian `src/serve.rs:325`의 `run_http_server`는 `run_http_server_with_options`(`:340`)를 감싼 호환용 `pub async fn`인데, CLI는 뒤의 것만 부름(`src/cli.rs:1367`). 그래서 보고서 `handlerCandidates`에 나옴. 바깥이나 시험에서 쓰는 것이면 문서로 적고, 아니면 정리

### T4. 앱 7개 일괄 지도와 품질 기준

- W1~W4, E1, E2, A2를 고친 뒤 앱 7개를 한 번에 `build → validate → pack` 하는 묶음 스크립트를 둠. obsidian 검토는 `scripts/build-bitefoundry-atlases.ps1`을 제안함. repo-atlas 저장소에는 특정 대상용 묶음 스크립트가 아직 없으므로 둘 곳을 정함(`watch/targets.json`은 공개 저장소 감시용)
- 품질 기준(각 앱 보고서에서 자동으로 봄)
  - 닿는 함수 비율 80% 이상. 보고서에 이 칸이 없으므로 `1 - unreached.total / functions`로 계산하거나 칸을 더함
  - `inlineHandlers` 0
  - `unresolvedCallRatio` 0.02 미만
  - `validate` 종료 코드 0
- 공개: obsidian 검토는 HTML(obsidian 약 1.5MB)을 `bitefoundry.dev/atlas/obsidian` 같은 곳에 올려 4-in-1 구조 설명에 쓰자고 함. pack HTML에는 함수 본문 코드가 들어가므로 저장소를 공개한 범위 안에서만 올림

## 10. 순서

| 순서 | 할 것 | 까닭 | obsidian 목표(추정) |
|---|---|---|---|
| 1 | W1, W2, W3, W4 (시험 포함). 고친 뒤 obsidian을 다시 재서 기준으로 삼음 | 작고 확실함. obsidian 수치가 W1 전 것임 | 실행 파일 커맨드 생김, examples와 시험 헬퍼 0, 도달률 84% 안팎 |
| 2 | A1. 고정 사례, StackBite 재측정, 다른 데이터의 정답 파일 변화 | StackBite에서 가장 큰 정확도 구멍. M1보다 먼저여야 함 | dyn 0의 까닭 확인 |
| 3 | E1 | 작고 앱 7개에 같은 모양 | TUI 커맨드 자동 생성 |
| 4 | N1~N5 | 보고서 칸과 커맨드 그룹 | `unmatchedRequests` 4 → 0, `testsWithoutEntry` 1 → 0 |
| 5 | E2 결정, E3 1단계(T1, T2) → 효과를 보고 E3 2단계(어댑터) | E2는 기존 규칙을 바꾸므로 먼저 정함 | `inlineHandlers` 10 → 0, MCP 20, CLI 35, 도달률 90% 이상 |
| 6 | A2 | | `chan` 0 → 채널 5개, `unknownMessages` 3 → 0~1 |
| 7 | M1 측정 | A1 뒤에 재야 함 | |
| 8 | A3, U1, Q1, S1, T4 | | `summaryMissing` 630 → 0 |

obsidian 검토는 W1, W3, W4, E1을 1단계, E2와 A2를 2단계, E3과 N3~N5와 `atlas.toml`을 3단계, S1을 4단계로 두었다. 이 문서는 StackBite에서 잰 영향 때문에 A1을 앞으로 당기고, E2는 기존 결정을 바꾸는 것이라 정할 것으로 두었다.

## 11. 자료와 다시 만드는 법

데이터와 스크립트는 남의 코드가 들어 있어 이 저장소에 넣지 않았다.

StackBite: 작업 폴더 `repo-atlas-20261127/out/`

- `stackbite.scip`, `stackbite.json`, `stackbite.report.json`, `stackbite.html`, `build.log`, `scip.log`
- `cargo-metadata.json`: StackBite workspace의 `cargo metadata --format-version 1 --offline --no-deps`
- `node analyze-stackbite.mjs stackbite.json cargo-metadata.json`: A1, N1, 닿지 않는 함수 수와 고친 뒤 흉내
- `python -I scipkind.py stackbite.scip <심볼>…`: 심볼의 SCIP kind(A1 표)
- 2장의 엣지 표본 대조는 대화 중에 손으로 하고 스크립트로 남기지 않음

obsidian: `C:\Users\user\source\repo-atlas\out\obsidian\`

- `obsidian.json`, `obsidian.report.json`, `obsidian-atlas.html`
- 대상: `C:\Users\user\source\obsidian` v0.4.8, 변경 없음
- 파일별 도달률을 센 스크립트는 obsidian 검토에 적혀 있지 않음

로컬 수정이 두 clone에 나뉘어 있다.

- W1: StackBite 작업 폴더의 `crates/atlas-extract/src/index.rs`
- W3: `C:\Users\user\source\repo-atlas`의 `crates/atlas-pack/src/lib.rs`

## 부록 A. 원래 번호

| 이 문서 | StackBite 검토 | obsidian 검토 |
|---|---|---|
| W1 | W1 | 결함 1, A1 |
| W2 | W2 | |
| W3 | W3 | 결함 1 끝(별도 Windows 버그), A1의 3 |
| W4 | | 결함 6(rust-analyzer), A6 |
| W5 | W4 | |
| A1 | A1 | |
| A2 | | 결함 4, A4, A7의 3 |
| A3 | A4 | 결함 6 일부 |
| E1 | | 결함 2, A2 |
| E2 | | 결함 3, A3 |
| E3 | E1 | 결함 5, A5 |
| N1 | A2 | |
| N2 | A3 | |
| N3 | | 결함 6, A7의 1 |
| N4 | | 결함 6, A7의 2 |
| N5 | | A7의 4 |
| M1 | M1 | |
| U1 | U1 | |
| Q1 | Q1 | |
| S1 | | 결함 6, Track C1 |
| T1 | | Track B1 |
| T2 | E1의 1단계 | |
| T3 | | Track B2, 결함 6(`handlerCandidates`) |
| T4 | | Track C2 |

## 부록 B. 합치면서 확인한 것과 바꾼 것

확인한 것(repo-atlas `1aa2d8d`와 W1 전 `obsidian.json`):

- T1 초안의 키가 `config.rs`의 설정 구조체에 모두 있음(`badge`, `full_run_paths`, `full_run_label`, `desc`, `note`, `search_placeholder`)
- T1 초안의 함수 id 13개, `AppState::dispatch_core`, `run_http_server`, `run_http_server_with_options`가 `obsidian.json`에 모두 있음
- `--rust-analyzer`가 인자를 붙인 명령을 받음(`crates/atlas-cli/src/main.rs:56`)
- 보고서에 닿는 함수 비율 칸이 없음(T4)
- 여러 문장 분기의 지금 규칙(BUILD-GUIDE 2.2, RESULT-rust-13)

바꾼 것:

- obsidian 검토의 소요 시간 추정(반나절~1.5일)은 잰 값이 아니라 뺐음. 기대 수치는 남기고 "추정"을 붙임
- obsidian 검토의 그림(mermaid)은 W1 표와 각 항목 본문으로 풀어 씀
- 파일 링크(`file:///`)는 저장소 상대 경로와 줄 번호로 바꿈
- E2의 합성 함수 id 예시는 감싼 함수 이름을 확인하지 못해 `{감싼 함수 id}`로 둠
