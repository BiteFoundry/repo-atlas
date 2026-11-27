# StackBite에 돌려 본 결과와 고칠 것 (2026-11-27)

StackBite Rust workspace(WorkBite 저장소 `apps/stackbite/rust`, `main` `6091b182a`와 같은 tree)를 Windows에서 처음으로 지도로 만들어 봤다. 이 문서는 그때 잰 것, 원인, 고칠 방향을 적는다. 수치는 모두 이번 데이터에서 잰 것이다. 재지 않고 코드나 규칙에서 미루어 본 것은 "추정"이라고 적었다.

## 0. 한눈에

| 번호 | 무엇 | 이번에 본 영향 | 크기 | 순서 |
|---|---|---|---|---|
| W1 | Windows SCIP 경로의 `\` | 파일 0, 함수 0 | 두 줄 (로컬에서 고침) | 1 |
| W2 | 0개 결과의 오류가 원인을 가리키지 않음 | 색인 209초 뒤 `cmd_none` | 작음 | 1 |
| W3 | CRLF로 받은 템플릿에서 `pack` 실패 | HTML을 만들지 못함 | 작음 | 1 |
| A1 | 기본 구현이 있는 trait 메서드 호출이 override로 이어지지 않음 | override 251개가 닿지 않음, 영향 범위를 덜 잡음(추정) | 중간 | 2 |
| A2 | 어느 프로그램에도 링크되지 않는 crate를 "닿지 않음"에 섞음 | 닿지 않는 함수 375개 | 작음 | 3 |
| A3 | 시험용 실행 파일이 외부 커맨드로 잡힘 | 커맨드 12개 중 2개 | 작음 | 3 |
| E1 | 손으로 짠 CLI 분기를 커맨드로 못 나눔 | 커맨드가 실행 파일 12개뿐, launcher 하나가 함수 63% | 중간~큼 | 4 |
| M1 | `diff`의 시험 선택을 재지 않음 | 효과를 모름 | 측정 | 5 (A1 뒤) |
| A4 | 이번 빌드에서 꺼진 `cfg` 코드 | unix/macOS 전용 파일 35개, 심볼 없는 호출 502개 | 큼 | 6 |
| U1 | 큰 커맨드 화면을 확인하지 못함 | 함수 14,077개 화면 캡처 시간 초과 | 재야 함 | 6 |
| Q1 | 에이전트용 질의 명령이 없음 | 44MB JSON을 직접 읽음 | 중간 | 6 |

정확도에서 가장 큰 것은 A1이다. 지도에 그려진 엣지는 표본에서 모두 맞았다(2장). 문제는 빠진 엣지이고, 그 대부분이 A1이다.

## 1. 돌린 조건과 결과 크기

- repo-atlas: `1aa2d8d`(C3 계획) + W1 로컬 수정. rust-analyzer 1.99.1 (58cf8f9c 2026-10-13, `rust-toolchain.toml`)
- 환경: Windows 11, 기본 feature. 색인과 추출을 따로 돌림(`--scip`으로 색인 재사용)
- 시간: 색인 209.3초(`build.log`), 색인을 다시 쓰면 추출 약 10초. rust-analyzer 작업 집합 최대 7.4GB(PowerShell로 잼)
- 크기: SCIP 251MB, 데이터 JSON 44MB, HTML 8.4MB, 보고서 238KB
- 데이터: 파일 1,906, 함수 22,394, 엣지 52,131(call 48,929, dyn 3,003, spawn 173, chan 26), inferred 3,062(5.87%), 테스트 9,098(진입 함수 없음 138), 커맨드 12
- 호출 지점 180,588 중 workspace 60,026, 외부 114,252, 지역 값 3,882, 풀지 못함 2,428(심볼 없음 502, 정의 없음 1,926)
- 닿지 않는 함수 3,066(라이브러리 trait 구현 527, 그 아래 134, 어디서도 2,405)

## 2. 맞았던 것 (고치지 않아도 되는 것)

- 직접 호출 엣지 무작위 400개를 코드와 대조함. 396개는 호출 이름이 바로 맞고, 나머지 4개는 `use … as`로 별칭을 붙여 부른 호출이라 맞음(400/400). 이름 검색으로는 놓쳤을 엣지임
- dyn 엣지 무작위 150개: 147개가 호출 이름과 맞음. 남은 3개 중 1개(`Prune::pass` → `SystemClock::now`, `self.clock.now()`)를 열어 맞음을 확인함. 2개는 열지 않음
- 함수가 하나도 잡히지 않은 파일은 이유가 있음: 시험 파일 614개(시험으로 따로 셈), examples와 benches 23개, unix/macOS 전용 35개(A4). vendor 45개는 제외 설정
- 닿지 않는 함수에서 `Drop`, `Display`, `From`처럼 라이브러리가 부르는 구현 527개를 따로 빼는 규칙(`libTrait`)이 StackBite에서도 잘 맞음

## 3. Windows

`PLAN-rust-9`, `PLAN-rust-11`은 macOS와 Windows 빌드를 범위 밖으로 둔다. 이번에 Windows에서 돌린 것은 `build`와 `pack`뿐이다. `diff`, 히스토리, `tui`, 데스크톱, 감시는 Windows에서 돌리지 않았다.

### W1. SCIP 경로의 `\`

- 증상: `build` 결과가 파일 0, 함수 0
- 원인: Windows의 rust-analyzer가 SCIP `Document.relative_path`를 `crates\contract\src\lib.rs`처럼 `\`로 씀. 추출기는 workspace 파일 경로(`/`)와 문자열로 맞추므로 하나도 맞지 않음
- 고친 것(로컬, 커밋 안 함): `crates/atlas-extract/src/index.rs:160`, `:218`에서 `relative_path.replace('\\', "/")`
- 더 볼 곳: `atlas-cpp`의 경로(C3-4 계획에 있음), 히스토리 worktree 경로
- 시험: `\` 경로를 넣은 작은 SCIP 고정 사례로 단위 시험. Linux에서도 돎

### W2. 0개 결과의 오류가 원인을 가리키지 않음

- 증상: 색인 209.3초 뒤 `파일 0, 함수 0, 엣지 0 …`, `ERROR cmd_none  외부 커맨드가 하나도 없음`, `FAIL (오류 1, 경고 0)`. 진짜 원인(경로 불일치)과 다른 것을 가리킴
- 고칠 방향: 추출 첫 단계에서 "색인 문서 N개 중 workspace 파일과 맞는 것 M개"를 셈. M이 0이면 그 사실과 맞지 않은 경로 예시 셋을 보이고 바로 실패. 일부만 맞으면 경고와 비율. `cmd_none`은 함수가 있을 때만 냄
- 시험: W1 고정 사례에서 경로를 일부러 틀리게 해 문구 확인

### W3. CRLF로 받은 템플릿

- 증상: `pack`이 `template: style 자리를 찾지 못함`으로 실패(`crates/atlas-pack/src/lib.rs:144`)
- 원인: git 전역 설정 `core.autocrlf=true`라서 viewer 템플릿이 CRLF로 checkout됨. 저장소에 `.gitattributes`가 없음
- 이번 우회: 이 clone에서만 `core.autocrlf=false`로 다시 checkout
- 고칠 방향: 둘 다 함
  1. `.gitattributes`에 `* text=auto eol=lf`(글꼴, wasm 같은 바이너리는 `binary`)
  2. `pack`이 템플릿을 읽은 뒤 CRLF를 LF로 바꾸고 자리를 찾음
- 함수 본문 해시는 줄 끝을 공백처럼 다루므로(DATA-SCHEMA 5장) 영향 없음
- 확인할 것: CRLF checkout에서 정답 파일 비교와 `scripts/check.sh`가 통과하는지(재지 않음)

### W4. Windows를 지원 범위에 넣을지

Windows에서 쓰려면 고정 사례 하나로 `build → validate → pack → diff`를 도는 스모크가 있어야 한다. 이번처럼 한 번 돌려 보기 전에는 깨진 줄 모른다.

## 4. 정확도

### A1. 기본 구현이 있는 trait 메서드 호출이 override로 이어지지 않음

**잰 것**

- 기본 구현이 있는 trait 메서드(선언이 함수로 잡힌 것) 216개 가운데 dyn 엣지가 생긴 것이 0개. 기본 구현이 없는 trait 메서드는 806개에 dyn 엣지가 있음
- 그래서 선언에는 닿는데 override에는 닿지 않는 구현 메서드가 251개: launcher 155, remote-bridge 35, management 31, terminal-daemon 20, launcher-kit 8, provider-hooks-testkit 2
- 예:
  - `CoordinatorHost::owner_archived`의 기본 구현은 `fn owner_archived(&self, _record: &Value) {}`(`stackbite-launcher-kit/src/owner_lifecycle/native_daemon/mod.rs:214`). 지도는 호출이 이 빈 함수로 간다고만 보여 줌. 실제로 도는 `<OwnerHost<'_> as CoordinatorHost>::owner_archived`(launcher)는 닿지 않음
  - `SeatRuntime::observe_status`(`stackbite-management/src/public_execution_host/interface.rs:299`) → `<HostRuntime as SeatRuntime>::observe_status`가 닿지 않음
  - `LaunchContracts::resolve_frontend`의 구현 셋(`Installed`, `NativeDefault`, `Foreground`)이 모두 닿지 않음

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

**고친 뒤 흉내(좁히기와 링크 규칙을 빼고 엣지를 더한 것이라 최대치)**

| | 지금 | 고친 뒤 |
|---|---|---|
| 닿는 함수 | 19,328 | 20,158 |
| 닿지 않는 함수 | 3,066 | 2,236 |
| 그중 라이브러리 trait 구현 제외 | 2,539 | 1,709 |
| 거기서 A2 crate와 시험 파일 제외 | 1,833 | 1,019 |

override 251개는 모두 닿게 된다.

**고칠 방향**

- trait 메서드인지를 SCIP kind가 아니라 소유자로 판정: 심볼에서 메서드 부분을 뗀 `…/CoordinatorHost#`의 kind가 `Kind::Trait`이면 trait 메서드. `Index::is_trait_method` 같은 함수 하나를 두고 세 곳(`lib.rs:400`, `:457`, `:461`)이 함께 씀
- 기본 구현으로 가는 `call` 엣지는 그대로 둠(override하지 않은 구현이 그것을 부름). 거기에 override마다 dyn 엣지(inferred)를 더함. 일반화 코드 좁히기와 링크 규칙도 같은 자리에 그대로 적용
- 연관 함수(`T::m()`, self 없음)도 소유자 판정으로 함께 처리됨. 기본 구현이 있는 연관 함수의 kind는 확인하지 않음
- kind 대신 소유자를 보면 rust-analyzer 판이 바뀌어도 덜 흔들림

**고정 사례와 확인**

- `fixtures/extract-generic`에 추가: 기본 구현이 있는 trait 메서드, override 둘, override하지 않는 구현 하나. 일반화 함수와 `&dyn`으로 각각 부름. 기대 엣지: 기본 구현으로 `call`, override 둘로 `dyn`. 일반화 호출은 넘긴 타입의 override만 남음
- StackBite: override 251개가 닿는지, 새로 생긴 dyn 엣지 무작위 50개의 정확도
- uv, mdBook, qdrant, 감시 대상: 정답 파일과 감시 기준 수치가 바뀌면 바뀐 이유를 하나씩 씀

### A2. 어느 프로그램에도 링크되지 않는 crate

- 잰 것: workspace 36개 중 어느 실행 파일(bin, cdylib, staticlib)의 일반 의존에도 들지 않는 crate 6개. 함수 508개이고, 그중 375개가 라이브러리 trait 구현이 아닌데 닿지 않음
  - dev 의존으로만 쓰임: `stackbite-test-support`, `stackbite-connect-testkit`, `stackbite-provider-hooks-testkit`, `stackbite-terminal-pty-windows-testkit`, `stackbite-terminal-runtime-testkit`
  - workspace 안에서는 아무도 의존하지 않음: `stackbite-workbite-terminal-view`(workspace 밖 WorkBite 코드가 씀)
- 원인: `TestOnly`는 `#[cfg(test)]`와 시험 파일로 정함(`lib.rs`의 `Role`). dev 의존으로만 쓰는 crate의 함수는 그래프 함수로 들어감
- 고칠 방향: `Workspace`가 이미 dev 의존을 뺀 의존을 읽고 `linkable()`을 만든다(`workspace.rs`). 같은 정보로 어느 실행 파일에도 링크되지 않는 crate를 구함
  - dev 의존으로만 쓰이는 crate의 함수는 시험 지원 코드(`TestOnly`)로 둠
  - 아무도 의존하지 않는 crate는 보고서 `unreached`에 "workspace 밖에서 쓰는 라이브러리" 칸으로 둠. RESULT-rust-11 9장의 닫힌 세계 규칙 문제(라이브러리 공개 API로만 넘어오는 구현)와 같은 뿌리이므로 함께 다룸
- 확인: StackBite 수치, 고정 사례 정답 파일 변화

### A3. 시험용 실행 파일이 외부 커맨드로 잡힘

- 잰 것: 커맨드 12개 중 `stackbite-outer-host-test-fixture`(`crates/terminal-host/src/bin/outer-host-test-fixture.rs`), `stackbite-pty-test-fixture`(`crates/pty-windows/src/bin/pty-test-fixture.rs`) 둘은 시험만 부르는 실행 파일. 시험이 `env!("CARGO_BIN_EXE_stackbite-pty-test-fixture")`처럼 부름(`crates/pty-windows/tests/native.rs:19`, `crates/terminal-host/tests/redirected.rs:7`)
- 고칠 방향: 시험 코드에서만 `CARGO_BIN_EXE_<이름>`으로 부르는 bin은 "시험 도구" 그룹으로 옮기고 커맨드 목록에서 기본으로 숨김. 지금도 `exclude`로 경로를 뺄 수 있지만 함수까지 빠짐

### A4. 이번 빌드에서 꺼진 `cfg` 코드

- 잰 것: Windows 색인에서 unix/macOS 전용 파일 35개에 함수가 하나도 없음. 이름 자리에 심볼이 없는 호출 502개(`callSites.noSymbol`. `lib.rs:123` 주석대로 대부분 꺼진 `cfg` 코드)
- 예: `strip_deleted`(`stackbite-launcher-kit/src/lifecycle_control/process.rs:218`)는 `#[cfg(target_os = "linux")]` 블록에서만 불리는데 "어디서도 닿지 않음"으로 나옴
- StackBite는 Windows 전용과 Unix 전용 코드가 많아서 크게 맞음. 한 플랫폼 지도로는 정리 후보를 고를 수 없음
- 고칠 방향(두 단계)
  1. 싼 것: syntax tree에서 꺼진 `cfg` 아래 항목과 블록을 찾아 그 안의 호출 이름을 모음. 닿지 않는 함수 중 이름이 그 목록에 있으면 "다른 빌드에서 불릴 수 있음"으로 따로 셈. 엣지는 만들지 않음(이름만 보고 엣지를 만들지 않는 규칙을 지킴)
  2. 큰 것: 대상 플랫폼마다 색인해서 합침. `[index]`에 `targets`를 두고 rust-analyzer `cargo.target`으로 색인. 함수 id가 같으면 하나로 합치고 함수와 엣지에 `platforms` 선택 항목을 둠(DATA-SCHEMA 변경)
- 확인할 것: Windows에서 Linux target 색인이 되는지(빌드 스크립트와 proc-macro는 호스트에서 돎). 안 되면 플랫폼마다 그 OS에서 색인해 합침

## 5. 진입점

### E1. 손으로 짠 CLI 분기를 커맨드로 못 나눔

- 잰 것: 어댑터 결과가 routes 0, rpcs 0, subcommands 0, exports 0, timers 0. 커맨드 12개가 모두 실행 파일 `main`. `stackbite-launcher` 하나가 함수 14,077개(전체의 63%)에 닿고 최대 35촌
- 지도가 "거미줄"로 보인 큰 이유가 이것이다. repo-atlas의 핵심인 커맨드별 지도가 StackBite에서는 실행 파일 단위로만 나옴
- StackBite의 분기 모양
  - 문자열 → enum: `"start" => Self::Start`(`crates/stackbite-management/src/agent_cli/launch_commands/mod.rs:71`). 그 enum을 다시 `match`
  - 문자열 → 정적 표: `"policy-register" => &POLICY_REGISTER`(`agent_cli/seat_writes.rs:191`)
  - 문자열 arm 안에서 바로 처리: `"inbox" => { … }`(`agent_cli/route.rs:834`)
  - launcher: `native_dispatch::dispatch(&route, &argv, …)`(`crates/stackbite-launcher/src/main.rs:158`)
- 고칠 방향
  1. 먼저 `atlas.toml`의 `[[commands]]`로 StackBite 커맨드를 손으로 적어 봄(이미 지원함). 커맨드별 지도가 쓸모 있는지 봄
  2. 쓸모 있으면 Rust 문자열 분기 어댑터를 만듦. C++ C2-3(argv 문자열 비교 사슬, `{"이름", 함수}` 표)과 같은 생각이다. `&str`을 `match`하고 arm 패턴이 문자열 리터럴인 곳에서 핸들러를 이렇게 찾음
     - arm이 저장소 함수를 부르면 그 함수
     - enum variant를 만들면 그 variant로 나뉘는 다음 `match` arm. clap derive 어댑터의 enum 추적을 다시 씀
     - 정적 값을 가리키면 그 값의 함수 필드
  3. 아무 문자열 `match`나 커맨드로 만들지 않도록, 그 `match`가 실행 파일 `main`에서 닿고 값이 `std::env::args`나 `args_os`에서 왔을 때만 커맨드로 봄. 이름이 겹치면 `commandCollisions`
- 정답 목록: StackBite의 `agent_cli/command_pages.json`에 하위 명령 목록이 있음. 공개 저장소 정답 목록처럼 대조에 씀

## 6. 아직 재지 않은 것

### M1. `diff`의 시험 선택

- 이번에 가장 기대한 쓰임이다. StackBite는 지금 `scripts/qa/select_tests.py`로 crate 단위로 시험을 고르고, 실제로는 매번 두 플랫폼에서 9천여 개를 다 돌린다. 함수 단위로 맞게 고르면 효과가 큼(추정)
- A1을 고치기 전에 재면 override를 고친 커밋에서 덜 고른 결과가 나오므로 A1 뒤에 잼
- 방법
  - next080 정리 작업의 lane 커밋 5~10개를 씀(WorkBite의 `work/next080-20261125/IM-*`, `W2-*` 브랜치가 남아 있음). 바꾼 범위가 좁은 것과 넓은 것을 섞음
  - 커밋마다 셋을 비교: (a) `repo-atlas diff`가 고른 시험, (b) `select_tests.py`가 고른 crate의 시험 수, (c) 일부러 회귀를 넣었을 때 실패하는 시험 중 (a)가 놓친 것
  - 기준: 놓친 것 0이 먼저이고, 그다음이 고른 수
- 비용: 히스토리는 커밋마다 다시 색인한다(`--scip`은 스냅샷 하나에만 쓸 수 있음). StackBite에서 커밋당 약 3.5분, 7.4GB이므로 커밋 10개면 `--jobs 1`로 35분 안팎(추정). 결과 시간을 적음

### U1. 큰 커맨드 화면

- 잰 것: `stackbite-phone-state`(함수 55개) 화면은 그래프, 촌수, 코드 패널이 정상(Aside 캡처). `stackbite-launcher`(함수 14,077개) 화면은 페이지 스크립트 응답이 2ms였지만 캡처가 두 번 다 시간 초과. 원인 모름
- 할 것: RESULT-rust-11 11-1처럼 Chromium에서 첫 그리기와 클릭 지연을 잼. 400개를 넘으면 hub를 접고 깊이로 자르는 규칙이 이 크기에서 어떻게 보이는지 봄
- 제안: crate 단위 요약 화면. 이번 데이터에서 crate 35개, crate 사이 호출 10,745개(20.6%), 156쌍. 가장 굵은 줄은 `stackbite-launcher → stackbite-management` 1,704개. 반대 방향 `management → launcher` 501개, `launcher-kit → launcher` 293개는 모두 inferred dyn이라 점선으로 그림. 이 크기 저장소에서는 함수 그래프보다 이 화면을 먼저 보게 됨

### Q1. 에이전트용 질의 명령

- 이번 분석은 모두 데이터 JSON(44MB)을 스크립트로 직접 읽어서 했다
  - 많이 불리는 함수: `Error::new` 635곳, `support::invalid` 265곳, `Error::coded` 253곳
  - 많이 부르는 함수: `Services::open` 78개, `RoomPlacedAuthority::create_on` 52개, `NativeLifecycle::recovering_user_stop` 51개
  - crate 경계 호출, 반대 방향 엣지가 inferred인지, 닿지 않는 원인
- CLI는 `build`, `validate`, `diff`, `tui`, `pack`뿐이라 이런 질문마다 JSON을 새로 읽어야 함
- 제안: `repo-atlas query`(JSON 출력). 엔진에 있는 계산을 내보내는 정도로 시작함
  - `fanin`, `fanout`
  - `crates`: crate 사이 호출을 call과 dyn, inferred로 나눔
  - `path <from> <to>`
  - `unreached --why`: A1, A2, A4 원인별
  - `impact <함수>`
- 사용 소감에서 나온 제안이라 기준 수치는 없음

## 7. 순서

1. W1, W2, W3: 작고 확실함. 시험 포함
2. A1: 고정 사례, StackBite 재측정, 다른 데이터의 정답 파일 변화
3. A2, A3: 보고서 칸과 커맨드 그룹
4. E1 1단계(`atlas.toml`) → 효과를 보고 2단계(어댑터)
5. M1 측정
6. A4, U1, Q1

## 8. 다시 만드는 법

데이터와 스크립트는 StackBite 코드가 들어 있어 이 저장소에 넣지 않았다. 작업 폴더 `repo-atlas-20261127/out/`에 있다.

- `stackbite.scip`, `stackbite.json`, `stackbite.report.json`, `stackbite.html`, `build.log`, `scip.log`
- `cargo-metadata.json`: StackBite workspace의 `cargo metadata --format-version 1 --offline --no-deps`
- `node analyze-stackbite.mjs stackbite.json cargo-metadata.json`: A1, A2, 닿지 않는 함수 수와 고친 뒤 흉내
- `python -I scipkind.py stackbite.scip <심볼>…`: 심볼의 SCIP kind(A1 표)
- 2장의 엣지 표본 대조는 대화 중에 손으로 하고 스크립트로 남기지 않음
