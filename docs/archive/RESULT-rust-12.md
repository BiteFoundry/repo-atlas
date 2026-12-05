# Rust 전환 12단계 결과: 라이브러리가 부르는 구현 분류, feature를 켠 색인

계획: `docs/PLAN-rust-12.md`. 측정은 2026-11-26, 이 저장소의 개발 VM(8코어, 31GB)에서 함.

## 진행

- 두 묶음을 하위 에이전트 둘이 각자 git worktree에서 나란히 진행함(37분, 1시간 17분). 12-1, 12-2 차례로 main에 옮김(cherry-pick)
- 충돌은 `viewer/dist/atlas.wasm` 하나. 두 묶음이 각자 wasm을 다시 만들었으므로 합친 소스로 `scripts/build-viewer.sh`를 돌려 새로 만듦(1,712,239바이트). 12-1의 `libTrait`와 12-2의 `index` 항목을 모두 읽음
- 같은 때 저장소를 GitHub의 private 저장소로 올리고, 감시 CI(`.github/workflows/watch.yml`)를 손으로 돌릴 때만 돌게 바꿈(정기 실행 뺌)

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 12-1 라이브러리가 부르는 구현 | 저장소 밖 trait의 구현을 표시하고 닿지 않는 함수와 따로 셈, uv와 qdrant 표, 무작위 30개 대조, 표시 없는 데이터는 그대로 | 지킴. 선택 항목 `libTrait`(trait의 실제 정의 경로, 예 `core::fmt::Display`). 엣지는 더하지 않음. uv 1,889개 중 라이브러리가 부르는 구현 1,076, 그 구현에서만 닿는 함수 262, 그 밖 551. qdrant 4,359개 중 1,256, 307, 2,796. 두 저장소에서 30개씩 60개 모두 맞음 |
| 12-2 feature를 켠 색인 | `--features`, `--all-features`, `--no-default-features`와 `atlas.toml`, uv의 `uv self update` 핸들러, qdrant 차이, 옵션 없이는 바이트 단위로 같음 | 지킴. uv `--features self-update,render`에서 `uv self update`와 `uv-dev render-benchmarks`가 핸들러를 찾음(커맨드 85에서 87, 정답 90 중 90). qdrant `--features staging,service_debug`에서 HTTP 라우트 셋이 더해짐(정답 228 중 228). 옵션이 없으면 mdBook, 감시 넷, uv, qdrant의 데이터와 보고서가 12단계 시작 커밋의 것과 바이트 단위로 같음 |

## 합친 뒤 확인

- `scripts/check.sh` PASS, `scripts/check-desktop.sh` PASS(두 묶음을 합친 main)
- 웹 화면: 고정 사례 다섯의 화면 비교 항목 1,060개가 11단계 기준(`base11-*.json`)과 모두 같음
- 실제 저장소 감시: 네 저장소 모두 기준 안(종료 0), 진입점 누락 0. rustypaste의 기준 항목은 12-1이 고친 대로 하나 줄어 39개
- uv(`uv.scip`, 합친 바이너리): 정답 90 중 90. 닿지 않는 함수 1,889 = 라이브러리가 부르는 구현 1,076 + 그 구현에서만 닿음 262 + 그 밖 551
- qdrant(`qdrant.scip`, 합친 바이너리): 정답 224 중 224. 4,359 = 1,256 + 307 + 2,796
- feature를 켠 색인은 합친 바이너리로 다시 돌리지 않음(색인 한 번에 10분쯤 걸려 12-2의 측정으로 갈음). 12-2의 SCIP 파일은 남아 있지 않음
- 잠금 파일: 루트 146개, desktop 416개, npm 110개 모두 2026-11-11 이전 판. 루트 Cargo.lock의 바뀐 곳은 atlas-extract가 같은 workspace의 atlas-engine을 쓰게 된 줄뿐
- 한국어 문서: `slop_scan.py --info` WARN 0

## 12-1 라이브러리가 부르는 구현 결과

계획: `docs/PLAN-rust-12.md`의 12-1. 측정은 2026-11-26, 개발 VM(8코어, 31GB)에서 함. 다른 에이전트가 같은 VM에서 빌드하던 때라 부하 평균이 2.8~5.6이었고, 표마다 잰 때의 부하를 적음.

### 기준

| 기준 | 결과 |
|---|---|
| uv와 qdrant 표(닿지 않는 함수 전, 라이브러리가 부름, 나머지, 많은 trait) | 지킴. 아래 측정 표 |
| 표시한 함수 30개를 코드와 대조 | 지킴. uv 30개, qdrant 30개 모두 맞음 |
| 새 필드가 없는 데이터의 정답 파일, 화면 비교, 터미널 화면 그대로 | 지킴. `golden.mjs --check` PASS, 화면 비교 1,060개 중 다름 0, 터미널 화면 파일 바뀐 것 없음. 바뀐 정답 파일은 validate 사례에 셋을 더한 것뿐 |
| `watch.mjs` 통과, 수치가 바뀌면 기준을 고치고 이유 | 지킴. 네 저장소 모두 통과(종료 0). rustypaste의 `fn_unreachable` 경고가 1에서 0(허용 범위 안)이 되어 rustypaste 기준만 고침 |

### 바뀐 것

#### 추출 (`crates/atlas-extract`)

- 함수에 선택 필드 `libTrait`을 둠(`crates/atlas-model/src/schema.rs`의 `Function.lib_trait`). 함수 심볼이 `impl#[타입][Trait]메서드().` 꼴이고, 그 함수를 품은 syn의 `impl Trait for 타입` 블록에서 trait 이름 자리의 SCIP 심볼이 workspace 밖 패키지의 것이면 넣음(`Ctx::lib_trait`). 심볼에 적힌 trait 이름과 syn이 본 이름이 다르면 넣지 않음
- 이름은 trait 심볼의 정의 경로(`Symbol::path`). 코드에 쓴 이름이 아니라 정의된 곳이라서, `fmt::Display`와 `std::fmt::Display`는 모두 `core::fmt::Display`, `serde::Serialize`는 `serde_core::ser::Serialize`, `FromStr`은 `core::str::traits::FromStr`이 됨. 같은 trait이 늘 같은 이름으로 모임
- 덮는 범위
  - 직접 쓴 `impl 밖Trait for 타입`의 메서드: 덮음. 커맨드에서 닿는 함수에도 넣음
  - derive가 만든 구현(`#[derive(Debug, Serialize)]`): 덮지 않음. SCIP에 정의가 없어 처음부터 그래프 함수가 아님
  - `macro_rules!`가 만든 구현: 덮지 않음. syn이 impl 블록을 보지 못함. uv와 qdrant에서 trait 구현 심볼인데 syn의 impl 블록이나 trait 심볼을 찾지 못한 함수는 0개
  - 저장소 안 trait의 구현: 넣지 않음. 그래프의 dyn 엣지로 닿음
  - workspace 밖이지만 같은 git 저장소인 crate의 trait: 넣음. rust-playground는 `ui` workspace만 색인하고 `compiler/base/orchestrator`는 경로 의존성이라, `orchestrator::coordinator::limits::Lifecycle`의 구현 6개가 표시됨. 그 trait을 부르는 코드가 그래프에 없으니 뜻은 같음
- 엣지는 더하지 않음
- 보고서(`build --report`)에 `libTraitFunctions`(표시한 함수 수)와 `unreached`(base 스냅샷의 닿지 않는 함수를 나눈 것: `total`, `library`, `underLibrary`, `nowhere`, trait마다 센 `libraryTraits`)를 더함. 엔진의 같은 계산을 씀. 그래서 `atlas-extract`가 workspace crate `atlas-engine`에 의존하게 됨(외부 의존성은 그대로)

#### 엔진과 검사 (`crates/atlas-engine`, `crates/atlas-model`)

- `View::reached(id)`가 함수를 넷으로 나눔: 커맨드에서 닿음(`command`), 닿지 않는 라이브러리가 부르는 구현(`library`), 그런 구현에서 엣지로 닿음(`underLibrary`), 나머지(`nowhere`). `View::unreached()`는 목록과 trait별 수, `View::library_callers(id)`는 `underLibrary` 함수에 닿는 구현을 가까운 순으로. 스냅샷마다 한 번 계산해 둠
- validate: `fn_unreachable`은 `nowhere`만 셈. `library`와 `underLibrary`가 있으면 새 알림 `fn_library_called`(경고로 세지 않음)가 둘의 수와 많은 trait 다섯을 보이고, `fn_unreachable` 문장 끝에 따로 셌다는 말이 붙음. 둘이 없으면 `fn_unreachable`은 전과 같음
- `validate --format json`에 `infos` 키(알림 목록, 없으면 키도 없음). `repo-atlas validate`의 글 출력은 경고 줄 다음에 `INFO` 줄
- `libTrait`이 문자열이 아니면 `field_type_invalid`
- 패킹 형식 판 번호 2에서 3. 함수 열에 `libTrait`을 더함
- 촌수, 검색 순위, 영향 범위, 상태 차트의 계산은 그대로

#### 웹 화면 (`viewer/`)

- 함수 상세: 위치 아래 "라이브러리가 부르는 구현: core::fmt::Display". 촌수 칸의 "어느 외부 커맨드에서도 호출 경로가 없습니다." 뒤에 "저장소 밖 trait의 구현이라 라이브러리 코드가 부릅니다." 또는 "라이브러리가 부르는 구현에서 닿습니다: " 뒤에 그 구현 셋까지(누르면 그 함수로). 호출하는 곳이 0이면 "없음. 라이브러리 코드가 부릅니다."
- 검색 결과: 닿지 않는 함수의 설명이 "외부 커맨드와 연결 없음" 하나에서 셋으로 나뉨(라이브러리가 부르는 구현과 trait 이름, 라이브러리가 부르는 구현에서 닿음, 외부 커맨드와 연결 없음)
- 상태 차트: 어느 커맨드에서도 닿지 않는 함수 단추 중 라이브러리가 부르는 것은 "라이브러리가 부름"이 붙고 다른 모양. action 목록 아래 "어느 커맨드에서도 닿지 않는 함수가 있는 action"과 따로 "라이브러리 코드가 부르는 함수가 있는 action" 줄
- 그래프 지도: 라이브러리가 부르는 구현 노드는 테두리가 점선(`.gn.lib`). SVG와 canvas 모두. 노드 제목(마우스를 올리면 보이는 글)에 trait 이름
- wasm 함수 행 16번째 칸이 `libTrait`, 세션에 `reachedOf`, `libraryCallers`

#### 터미널 (`crates/atlas-tui`)

- 함수 칸: 위치 아래 "라이브러리가 부르는 구현: <trait>". 촌수, 호출하는 곳 0의 문장은 웹과 같음
- 검색 결과의 닿지 않는 함수 설명도 웹과 같이 셋으로
- 상태 차트(`s`): 닿지 않는 함수 중 라이브러리가 부르는 것은 "라이브러리가 부름"을 붙여 따로 두고, 그런 action 줄을 따로 보임

#### 그 밖

- `docs/DATA-SCHEMA.md` 3장(`libTrait`과 이름 짓기, 덮는 범위), 8장(`fn_library_called`, `fn_unreachable`의 바뀐 셈, `infos` 키), 9장(판 번호 3)
- `docs/BUILD-GUIDE.md` 2.1(추출의 표시)과 6장(보고서 `libTraitFunctions`, `unreached` 키)
- `README.md`에 한 줄
- `watch/baseline.json`의 rustypaste 항목

### 확인한 방법

- 시험
  - `atlas-extract`: `a_method_of_a_trait_from_outside_the_workspace_names_the_trait`. 고정 사례 `extract-generic`에서 `<AppError as From<ParseError>>::from` 하나만 `core::convert::From`으로 표시되고 저장소 안 trait 구현은 표시되지 않음
  - `atlas-engine` `tests/library.rs`: strata에 `Display::fmt` 구현과 그 아래 함수, 고아 함수를 더해 넷으로 나뉘는지와 `library_callers`. `libTrait`이 없는 데이터는 `command`나 `nowhere`뿐이고 촌수 계산과 맞음
  - validate 사례 셋(아래 정답 파일), 알림도 사례와 맞춤. 모든 코드에 사례가 있는지 보는 시험이 `info`도 셈
  - 터미널 `library_called_functions`: strata에 같은 세 함수를 더해 함수 칸의 문장을 봄
- 고정 사례 `extract-mini`, `extract-svc`는 trait 구현이 모두 저장소 안 trait의 것이라 다시 추출한 데이터가 커밋된 것과 바이트 단위로 같음. `extract-generic`은 커밋된 데이터가 없고 위 시험이 직접 추출함(표준 `From` 구현 하나가 표시됨)
- 화면 비교: 고정 사례 다섯을 새 실행 파일로 패킹해 `base11-*.json`과 비교. strata 234, synth-small 230, extract-mini 171, extract-svc 220, statechart-strata 205, 합계 1,060개 중 다름 0
- 웹 화면 직접 확인(Chromium, 네트워크 차단, 콘솔 로그 0, 외부 요청 0)
  - uv 데이터: `MissingHeaderCause::fmt`의 상세에 "라이브러리가 부르는 구현: core::fmt::Display"와 위 문장들, 그 아래 함수 `hint_build_dependency`의 상세에 "라이브러리가 부르는 구현에서 닿습니다: MissingHeaderCause::fmt"
  - strata에 세 함수를 더한 데이터의 전체 저장소 지도: `ObjectKey::fmt` 노드에 `lib` 클래스, 테두리 `stroke-dasharray` 1.5px 2.5px, 제목에 trait 이름
- `scripts/check.sh` PASS(fmt, clippy, 시험 전부, 뷰어 dist 다시 만들어 비교, `golden.mjs --check`)
- 잠금 파일: `Cargo.lock`은 `atlas-extract`의 의존성 목록에 `atlas-engine`이 더해진 것뿐. 루트 146개 모두 2026-11-11 이전 판. `viewer/package-lock.json`은 그대로(110개 모두 이전 판)

### 측정

같은 색인(uv는 10-5의 SCIP, qdrant는 11-3의 SCIP)을 이번 실행 파일로 다시 추출함. "전"은 엣지를 더하지 않았으므로 지금의 `total`과 같고, 11단계 결과의 값(uv 1,889, qdrant 4,359)과도 같음.

| 저장소 | 함수 | 표시한 함수(그중 커맨드에서 닿음) | 닿지 않는 함수(전) | 라이브러리가 부르는 구현 | 그 구현에서 닿음 | 나머지(`fn_unreachable`) | trait 수 | 표준 라이브러리 trait 몫 |
|---|---|---|---|---|---|---|---|---|
| uv | 7,608 | 1,434 (358) | 1,889 | 1,076 | 262 | 551 | 57 | 756 |
| qdrant | 16,192 | 1,688 (432) | 4,359 | 1,256 | 307 | 2,796 | 52 | 904 |

- 표준 라이브러리 trait 몫: `core::`, `alloc::`, `std::`로 시작하는 trait의 구현 수
- 추출 시간: uv 5.08초, 최대 RSS 520,840KB(부하 평균 4.21~4.11). qdrant 14.81초, 최대 RSS 847,596KB(부하 평균 2.80~4.34, `watch.mjs`가 함께 돌던 때). 이 변경 전 실행 파일로 같은 조건에서 재지는 않아 차이는 모름

많은 trait(라이브러리가 부르는 구현 중)

| 순위 | uv | 수 | qdrant | 수 |
|---|---|---|---|---|
| 1 | `core::fmt::Display` | 321 | `core::convert::From` | 450 |
| 2 | `core::convert::From` | 124 | `core::convert::TryFrom` | 124 |
| 3 | `serde_core::de::Visitor` | 91 | `tonic::server::service::UnaryService` | 100 |
| 4 | `serde_core::de::Deserialize` | 66 | `validator::traits::Validate` | 80 |
| 5 | `schemars::JsonSchema` | 45 | `pyo3::conversion::IntoPyObject` | 55 |
| 6 | `core::str::traits::FromStr` | 43 | `core::fmt::Debug` | 51 |
| 7 | `serde_core::ser::Serialize` | 42 | `core::iter::traits::iterator::Iterator` | 42 |
| 8 | `core::ops::deref::Deref` | 34 | `core::default::Default` | 40 |
| 9 | `core::fmt::Debug` | 30 | `core::ops::drop::Drop` | 39 |
| 10 | `core::cmp::PartialOrd` | 26 | `tower_service::Service` | 28 |

- qdrant의 `UnaryService` 100개는 저장소에 넣어 둔 tonic 생성 코드(`lib/api/src/grpc/`)의 서버 구현. tonic이 부름
- 11-2의 원인별 표(uv)는 "밖의 trait 구현" 뿌리 952, 아래 275였음. 11-2는 들어오는 엣지가 없는 함수만 뿌리로 세고 다른 원인 아래 있는 구현은 그 원인에 넣었고, 여기서는 닿지 않는 함수 중 `libTrait`이 있으면 들어오는 엣지가 있어도(다른 닿지 않는 함수가 부르는 `fmt`, 시험 도우미가 `?`로 부르는 `from` 등) 라이브러리가 부르는 구현으로 셈. 그래서 1,076과 262가 됨

감시 대상 넷(`watch.mjs`가 만든 보고서)

| 저장소 | 표시한 함수 | 닿지 않는 함수 | 라이브러리가 부르는 구현 | 그 구현에서 닿음 | 나머지 |
|---|---|---|---|---|---|
| mdbook | 30 | 54 | 23 | 9 | 22 |
| rust-playground | 48 | 55 | 44 | 10 | 1 |
| tokio-console | 130 | 365 | 122 | 87 | 156 |
| rustypaste | 5 | 2 | 2 | 0 | 0 |

### 표시한 함수 대조

표시한 함수 중 고정 seed(20261127, mulberry32, Fisher-Yates)로 uv 30개와 qdrant 30개를 뽑음. 함수마다 그 함수를 품은 impl 줄을 원본에서 읽고, trait 이름이 그 저장소에 `trait 이름`으로 정의되어 있는지 rg로 찾음. 판정은 둘. impl 줄의 trait이 표시한 trait과 같은 것(`use`를 따라 확인)이고 함수가 그 impl의 메서드인지, trait이 저장소 밖인지. 60개 모두 둘 다 맞음. 저장소 안에 같은 이름으로 정의된 trait은 하나도 없었음.

- 위치가 속성 줄인 것(qdrant 11, 17)은 바로 아래가 `try_from`, `from`이라 맞음
- `core::io::write::Write`(uv 18)와 `alloc::io::read::Read`(qdrant 22)는 각 파일이 `use std::io::{… Write}`, `use std::io::{… Read …}`로 쓴 표준 trait. 툴체인 1.99.1의 정의 경로가 이렇게 나옴

uv

| 번호 | 위치 | trait | impl 줄 | 판정 |
|---|---|---|---|---|
| 1 | `crates/uv-cache/src/lib.rs:147` | `core::convert::AsRef` | `impl AsRef<Path> for CacheShard` | 맞음 |
| 2 | `crates/uv-configuration/src/exclude_newer.rs:301` | `core::ops::deref::Deref` | `impl Deref for ExcludeNewerPackage` | 맞음 |
| 3 | `crates/uv-environment-operations/src/error.rs:183` | `core::convert::From` | `impl From<uv_python_discovery::PythonSelectionError> for EnvironmentError` | 맞음 |
| 4 | `crates/uv-python-discovery/src/lib.rs:189` | `core::convert::From` | `impl From<uv_python_types::PythonDownloadRequestError> for Error` | 맞음 |
| 5 | `crates/uv-command-support/src/progress.rs:53` | `core::ops::deref::Deref` | `impl Deref for ProgressBarKind` | 맞음 |
| 6 | `crates/uv-distribution-types/src/lib.rs:155` | `core::fmt::Display` | `impl std::fmt::Display for VersionOrUrlRef<'_>` | 맞음 |
| 7 | `crates/uv-pypi-types/src/simple_json.rs:783` | `core::convert::From` | `impl From<HashDigest> for Hashes` | 맞음 |
| 8 | `crates/uv-pypi-types/src/supported_environments.rs:48` | `serde_core::ser::Serialize` | `impl serde::Serialize for SupportedEnvironments` | 맞음 |
| 9 | `crates/uv-pypi-types/src/simple_json.rs:332` | `core::default::Default` | `impl Default for Yanked` | 맞음 |
| 10 | `crates/uv-project-commands/src/sync.rs:759` | `core::convert::From` | `impl From<&VirtualProject> for ProjectReport` | 맞음 |
| 11 | `crates/uv-lock/src/lock/mod.rs:8267` | `core::fmt::Display` | `impl Display for RegistrySource` | 맞음 |
| 12 | `crates/uv-client/src/base_client.rs:213` | `core::default::Default` | `impl Default for BaseClientBuilder<'_>` | 맞음 |
| 13 | `crates/uv-project-commands/src/run.rs:1809` | `core::fmt::Display` | `impl std::fmt::Display for RunCommand` | 맞음 |
| 14 | `crates/uv-resolver-types/src/output.rs:87` | `core::fmt::Display` | `impl Display for ResolutionGraphNode` | 맞음 |
| 15 | `crates/uv-configuration/src/fork_strategy.rs:17` | `core::fmt::Display` | `impl std::fmt::Display for ForkStrategy` | 맞음 |
| 16 | `crates/uv-resolver/src/pubgrub/package.rs:413` | `core::convert::From` | `impl From<&Self> for PubGrubPackage` | 맞음 |
| 17 | `crates/uv-command-support/src/printer.rs:127` | `core::fmt::Write` | `impl std::fmt::Write for Stderr` | 맞음 |
| 18 | `crates/uv-build-backend/src/wheel.rs:870` | `core::io::write::Write` | `impl<W: AsyncWrite + AsyncSeek + Unpin> Write for EntryWriter<'_, W>` | 맞음 |
| 19 | `crates/uv-pep508/src/lib.rs:390` | `schemars::JsonSchema` | `impl<T: Pep508Url> schemars::JsonSchema for Requirement<T>` | 맞음 |
| 20 | `crates/uv-pypi-types/src/direct_url.rs:95` | `core::convert::From` | `impl From<&GitUrl> for VcsUrl` | 맞음 |
| 21 | `crates/uv-python-types/src/installation_key.rs:184` | `core::str::traits::FromStr` | `impl FromStr for PythonInstallationKey` | 맞음 |
| 22 | `crates/uv-redacted/src/lib.rs:624` | `core::str::traits::FromStr` | `impl FromStr for SafeUrl` | 맞음 |
| 23 | `crates/uv-environment-operations/src/error.rs:171` | `core::convert::From` | `impl From<uv_python_discovery::Error> for EnvironmentError` | 맞음 |
| 24 | `crates/uv-audit-operations/src/reporter.rs:12` | `core::convert::From` | `impl From<Printer> for AuditReporter` | 맞음 |
| 25 | `crates/uv-platform/src/host.rs:86` | `core::fmt::Display` | `impl fmt::Display for OsRelease` | 맞음 |
| 26 | `crates/uv-small-str/src/lib.rs:109` | `serde_core::de::Visitor` | `impl serde::de::Visitor<'_> for Visitor` | 맞음 |
| 27 | `crates/uv-python-discovery/src/lib.rs:183` | `core::convert::From` | `impl From<PythonNotFound> for Error` | 맞음 |
| 28 | `crates/uv-pep440/src/version.rs:895` | `serde_core::de::Visitor` | `impl de::Visitor<'_> for Visitor` | 맞음 |
| 29 | `crates/uv-distribution-types/src/requires_python.rs:514` | `serde_core::ser::Serialize` | `impl serde::Serialize for RequiresPython` | 맞음 |
| 30 | `crates/uv-distribution-types/src/exclude_newer.rs:45` | `serde_core::ser::Serialize` | `impl serde::Serialize for ExcludeNewerSpan` | 맞음 |

qdrant

| 번호 | 위치 | trait | impl 줄 | 판정 |
|---|---|---|---|---|
| 1 | `lib/segment/src/types.rs:3554` | `serde_core::de::Deserialize` | `impl<'de> serde::Deserialize<'de> for RangeInterface` | 맞음 |
| 2 | `lib/collection/src/shards/queue_proxy_shard.rs:447` | `core::ops::drop::Drop` | `impl Drop for QueueProxyShard` | 맞음 |
| 3 | `lib/storage/src/content_manager/mod.rs:76` | `core::convert::TryFrom` | `impl TryFrom<&RaftEntry> for ConsensusOperations` | 맞음 |
| 4 | `lib/edge/ffi/src/payload_index.rs:487` | `core::convert::From` | `impl From<segment_index::StemmingAlgorithm> for Stemmer` | 맞음 |
| 5 | `lib/api/src/grpc/conversions.rs:2635` | `core::convert::From` | `impl From<StrictModeConfig> for segment::types::StrictModeConfig` | 맞음 |
| 6 | `lib/collection/src/operations/consistency_params.rs:107` | `core::convert::From` | `impl From<ReadConsistency> for ReadConsistencyGrpc` | 맞음 |
| 7 | `lib/api/src/grpc/conversions.rs:2392` | `core::convert::From` | `impl From<segment::types::Match> for Match` | 맞음 |
| 8 | `lib/api/src/grpc/conversions.rs:2323` | `core::convert::From` | `impl From<segment::types::Range<DateTimePayloadType>> for DatetimeRange` | 맞음 |
| 9 | `lib/edge/src/builders/scroll_request.rs:97` | `core::default::Default` | `impl Default for ScrollRequestBuilder` | 맞음 |
| 10 | `lib/segment/src/data_types/named_vectors.rs:191` | `core::convert::TryFrom` | `impl<'a> TryFrom<CowVector<'a>> for SparseVector` | 맞음 |
| 11 | `lib/api/src/conversions/vectors.rs:313` | `core::convert::TryFrom` | `impl TryFrom<grpc::VectorOutput> for VectorInternal` | 맞음 |
| 12 | `lib/edge/ffi/src/config.rs:106` | `core::convert::From` | `impl From<SegmentVectorStorageDatatype> for VectorStorageDatatype` | 맞음 |
| 13 | `lib/collection/src/operations/types.rs:1418` | `core::convert::From` | `impl From<Datatype> for VectorStorageDatatype` | 맞음 |
| 14 | `lib/segment/src/data_types/facets.rs:145` | `core::convert::From` | `impl From<FacetValue> for ValueVariants` | 맞음 |
| 15 | `lib/collection/src/shards/update_tracker.rs:62` | `core::ops::drop::Drop` | `impl Drop for UpdateGuard` | 맞음 |
| 16 | `lib/edge/python/src/query.rs:612` | `core::convert::From` | `impl From<PySample> for SampleInternal` | 맞음 |
| 17 | `lib/segment/src/index/field_index/bool_index/mod.rs:30` | `core::convert::From` | `impl From<MutableBoolIndex> for BoolIndex` | 맞음 |
| 18 | `lib/sparse/src/common/sparse_vector.rs:26` | `core::hash::Hash` | `impl Hash for SparseVector` | 맞음 |
| 19 | `lib/segment/src/payload_storage/payload_storage_enum.rs:42` | `core::convert::From` | `impl From<PayloadStorageImpl<IoUringFile>> for PayloadStorageEnum` | 맞음 |
| 20 | `lib/collection/src/shards/local_shard/clock_map.rs:439` | `core::convert::From` | `impl From<ClockMapHelper> for ClockMap` | 맞음 |
| 21 | `src/common/inference/batch_processing_grpc.rs:39` | `core::convert::From` | `impl From<&BatchAccumGrpc> for InferenceRequest` | 맞음 |
| 22 | `lib/common/common/src/fs/fadvise.rs:86` | `alloc::io::read::Read` | `impl Read for OneshotFile` | 맞음 |
| 23 | `lib/segment/src/common/operation_error.rs:286` | `core::convert::From` | `impl<E> From<AtomicIoError<E>> for OperationError` | 맞음 |
| 24 | `lib/segment/src/utils/scored_point_ties.rs:32` | `core::cmp::PartialEq` | `impl PartialEq for ScoredPointTies<'_>` | 맞음 |
| 25 | `lib/segment/src/index/field_index/geo_hash.rs:202` | `core::convert::From` | `impl From<GeoPoint> for Coord<f64>` | 맞음 |
| 26 | `lib/collection/src/common/snapshots_manager.rs:200` | `core::convert::From` | `impl<'a> From<&'a AzureConfig> for ClientSettings<'a>` | 맞음 |
| 27 | `lib/shard/src/query/conversions.rs:322` | `core::convert::TryFrom` | `impl TryFrom<i32> for SampleInternal` | 맞음 |
| 28 | `lib/shard/src/query/conversions.rs:620` | `core::convert::From` | `impl From<rest::FormulaQuery> for FormulaInternal` | 맞음 |
| 29 | `src/actix/actix_telemetry.rs:38` | `actix_service::Service` | `impl<S, B> Service<ServiceRequest> for ActixTelemetryService<S> where S: Service<ServiceRe` | 맞음 |
| 30 | `lib/collection/src/grouping/types.rs:8` | `core::convert::From` | `impl From<Group> for PointGroup` | 맞음 |

### 정답 파일과 기준이 바뀐 것

- `fixtures/validate/cases.json`: 사례 셋을 끝에 더함(기존 사례는 그대로, 지운 줄 0). `fn_library_called`(라이브러리가 부르는 구현과 그 아래 함수만 닿지 않음, 경고 없이 알림 하나), `fn_unreachable beside fn_library_called`(고아 함수가 함께 있어 경고와 알림이 둘 다), `field_type_invalid (libTrait)`(`libTrait`이 숫자). `scripts/make-validate-cases.mjs`가 만듦
- `golden/`의 정답 파일, 터미널 화면 파일(`crates/atlas-tui/tests/screens/`), 고정 사례 데이터: 바뀐 것 없음. 고정 사례에 저장소 밖 trait 구현이 없음
- `watch/baseline.json`: rustypaste의 `validate.warnings.fn_unreachable`이 1에서 0. rustypaste에서 닿지 않는 함수는 actix-web 미들웨어의 `Transform::new_transform`과 `Service::call` 구현 둘뿐이고, 둘 다 라이브러리가 부르는 구현이라 `fn_unreachable`이 나오지 않음. 허용 범위 안이었지만 수치가 바뀌었으므로 `--only rustypaste --reuse --update`로 rustypaste 항목만 고침. 나머지 셋은 모든 항목이 기준과 같음(mdbook 43, rust-playground 41, tokio-console 44). 진입점 놓침 0

### 남은 것

- `repo-atlas chart`의 글 출력과 엔진의 `ChartReport`는 그대로라, 라이브러리가 부르는 함수도 "닿지 않음" 목록에 함께 나옴. 화면과 터미널만 나눔
- 검색은 닿지 않는 함수의 점수를 0.75배로 낮추는 규칙을 그대로 둠. 라이브러리가 부르는 구현도 낮춤(계산 규칙이라 바꾸지 않음)
- 그래프 지도의 다른 모양은 라이브러리가 부르는 구현(`library`)에만 줌. 그 아래 함수(`underLibrary`)는 지도에서 전처럼 보임
- derive와 `macro_rules!`가 만든 구현은 덮지 않음(위). `.into()`나 `?`로 불리는 `From` 구현은 11-2가 저장소 안 `?`만 엣지로 이었고, 나머지는 여전히 라이브러리가 부르는 구현으로 셈
- 데스크톱 앱(`check-desktop.sh`)은 돌리지 않음. `desktop/`은 고치지 않았고 같은 `viewer/dist`를 씀
- 터미널은 시험 화면으로만 봄. 실제 터미널에서 uv 데이터를 열어 보지는 않음
- qdrant 데이터를 웹 화면으로 열어 보지는 않음(uv만)

## 12-2 feature를 켠 색인 결과

계획: `docs/PLAN-rust-12.md`의 12-2. 작업 폴더는 worktree `agent-a3fccbd44c378bac4`(시작 커밋 `261431e`). 코드, 문서, 정답 목록, `viewer/dist`는 `f98f731`에, 이 문서는 그다음 커밋에 있다. 측정은 2026-11-26 08:18부터 09:33까지 개발 VM(8코어, 메모리 31GB)에서 했다. 12-1이 같은 VM에서 빌드와 색인을 하던 때라 잴 때의 부하(`uptime`의 1분 값)를 함께 적는다. `<scratch>`는 이 세션의 scratchpad 폴더이고, 이 묶음의 파일은 `<scratch>/w12-2`에 있다.

### 1. 기준 판정

| 기준 | 결과 |
|---|---|
| uv에서 feature를 켜고 색인하면 `uv self update`의 핸들러를 찾음 | 맞춤. `build --features self-update,render`에서 `uv self update`가 `uv::commands::self_update::self_update`를 핸들러로 하는 커맨드(닿는 함수 259개), `uv-dev render-benchmarks`가 `uv_dev::render_benchmarks::render_benchmarks`를 핸들러로 하는 커맨드(4개)가 됨. 커맨드 85에서 87, 인라인 핸들러 5에서 3 |
| 정답 목록을 그 경우에 맞게 나누거나 표시하고, 기본 기능 결과는 그대로 | 맞춤. `watch/large/uv-expected.json`에 `featureCases`를 더함(`entries`와 `outOfScope`는 그대로). 기본 기능 데이터는 정답 90 중 찾음 90(새 비교 함수와 10-5의 `cmp-expected.mjs` 둘 다). feature 데이터는 `featureCases`를 넣어 90 중 90, 놓침 0, 핸들러 다름 0, 더 찾음 0 |
| qdrant에서 feature를 켠 색인의 함수, 엣지, 커맨드 수 차이 | `--features staging,service_debug`: 함수 16,192에서 16,212(새 함수 20, id만 바뀐 함수 13), 엣지 34,149에서 34,193, 커맨드 218에서 221(staging 라우트 셋), 인라인 6에서 7(service_debug의 교착 검사 스레드). `qdrant-expected.json`에도 `featureCases`를 더해 228 중 228. 4.2 |
| 옵션 없이 돌린 결과는 바이트 단위로 지금과 같음 | 맞춤. mdBook, 감시 대상 넷, uv(`uv.scip`), qdrant(`qdrant.scip`)의 데이터와 보고서가 main(`261431e`) 바이너리의 것과 바이트 단위로 같음(3.2) |
| 히스토리와 `--append`도 같은 설정, 설정이 다르면 거부 | 맞춤. 모든 커밋을 같은 feature로 색인하고, `--append`는 데이터의 설정과 다르면 종료 코드 2로 거부함(실제 rust-analyzer로 도는 시험, 3.1) |
| `scripts/check.sh` PASS | 맞춤. 코드 커밋 전 09:06:40에 끝(부하 3.67), `scale-real.mjs`와 BUILD-GUIDE를 고친 뒤 09:33:13에 다시 끝(부하 3.09) |
| 2026-11-11 이전 판, 일반 User-Agent | 새 의존성 없음. `Cargo.lock`, `desktop/Cargo.lock`, `viewer/package-lock.json`은 그대로이고 `lockage2.mjs`, `npmlockage.mjs`로 2026-11-11 뒤 판 0 |

### 2. 바꾼 것

#### 2.1 옵션과 설정 (`crates/atlas-cli`, `crates/atlas-extract/src/config.rs`)

| 옵션 | 뜻 |
|---|---|
| `--features a,b` | 이 feature를 켜고 색인. 쉼표나 빈칸으로 나누고 여러 번 줘도 됨. 정렬하고 겹친 것을 뺌 |
| `--all-features` | 모든 feature. `--features`, `--no-default-features`와 함께 쓸 수 없음 |
| `--no-default-features` | 기본 feature를 끔 |
| `atlas.toml`의 `[index]` | `features = [...]`, `all_features`, `no_default_features`. 명령줄에 셋 중 하나라도 있으면 `[index]`는 통째로 보지 않음 |

- 이름은 cargo가 workspace 루트에서 받는 것과 같다. 그냥 이름은 그 feature가 있는 workspace 패키지마다 켜고, `패키지/feature`는 그 패키지에서만 켠다. 작은 workspace 둘(가상 루트, 루트 패키지가 있는 것)에서 `cargo check`, `cargo metadata`, rust-analyzer로 확인했다. 루트 패키지가 있는 workspace에서 `cargo check --features fm`은 루트 패키지에 `fm`이 없어 실패하지만 `cargo metadata`와 rust-analyzer는 workspace 전체를 골라 멤버의 `fm`을 켰다. 그래서 검사도 workspace 전체 기준
- `--scip`과 함께 주면 색인하지 않으므로 이름만 검사하고 데이터에 적는다(그 SCIP을 같은 설정으로 만들었다고 봄)
- `--data`(상태 차트만 넣기)와는 함께 쓸 수 없음

#### 2.2 rust-analyzer와 `cargo check`에 넘기기

- 기본이 아닌 설정이면 `rust-analyzer scip . --output <임시> --config-path <임시 JSON>`으로 돌린다. JSON은 `{"cargo": {"features": [이름] 또는 "all", "noDefaultFeatures": true|false}}`. 11-3의 `scale-real.mjs` index 단계와 같은 방법
- rust-analyzer는 이 설정을 자기 `cargo metadata`와 빌드 스크립트, proc-macro를 빌드하는 `cargo check`에 넘긴다. 작은 workspace에서 build.rs가 `CARGO_FEATURE_FA`가 있을 때만 다른 함수를 OUT_DIR에 쓰게 하고 돌려 보니, 설정을 주면 `target/debug/build/a-*/out/gen.rs`에 그 함수가 들어 있었다. 그래서 OUT_DIR을 채우는 `cargo check`도 같은 feature로 돈다. repo-atlas가 따로 `cargo check`를 돌리지는 않는다(전과 같음)
- 기본 설정이면 `--config-path`를 주지 않아 rust-analyzer 명령줄이 전과 같다

#### 2.3 이름 검사와 의존성 없는 색인 막기

rust-analyzer 1.99.1은 cargo가 받지 않는 feature 이름을 받으면 `cargo metadata`가 실패한 뒤 `--no-deps`로 다시 읽어 의존성 없이 색인하고 종료 코드 0을 돌려준다(작은 workspace에 `cargo.features: ["nope"]`를 줘서 확인. 로그에 `` `cargo metadata` failed and returning succeeded result with `--no-deps` `` 경고). 그대로 두면 오타 하나로 의존성 심볼이 빠진 데이터가 조용히 나온다.

- 색인 전에 `cargo metadata --no-deps --offline`의 패키지와 feature로 이름을 본다. 그냥 이름은 어느 멤버에든 있어야 하고, `멤버/이름`은 그 멤버에 있어야 하고, 멤버가 아닌 `이름/feature`는 어느 멤버가 그 이름의 의존성을 가져야 한다. 틀리면 종료 코드 2로 멈추고 이유를 보인다(`패키지 shop-api에 feature fast가 없음 (있는 것: …)`)
- 의존성의 feature는 이 출력에 없어 볼 수 없다. 그래서 feature 옵션이 있을 때 rust-analyzer 로그에 위 경고가 있으면 build를 멈춘다. 옵션이 없을 때는 로그를 보지 않는다(전과 같은 동작)
- 히스토리에서는 커밋마다 그 checkout으로 이름을 본다. 어느 커밋에 그 feature가 없으면 그 커밋에서 멈춘다

#### 2.4 데이터, 보고서, 요약 (`crates/atlas-model`)

- 데이터 최상위에 선택 항목 `index`: `{features?: [이름], allFeatures?: true, noDefaultFeatures?: true}`. 옵션이 없으면 넣지 않는다. 자리는 `repo` 바로 뒤
- `schema.rs`의 `IndexSettings`, `validate.rs`의 필드 표(`features`는 문자열 배열, 나머지는 true 또는 false). 틀린 형식은 `field_type_invalid`, 모르는 키는 `field_unknown`, `where`는 `root`
- `--report`의 JSON에 같은 `index`, 요약에 "색인한 cargo feature: --features render,self-update" 줄
- 화면과 엔진은 이 항목을 쓰지 않는다. 다만 웹 화면의 엔진(`viewer/dist/atlas.wasm`)이 데이터를 타입 있는 레코드로 읽고 모르는 필드를 거부하므로, 새 항목을 읽도록 wasm을 다시 만들었다(5장)

#### 2.5 히스토리와 `--append`

- `--commits`, `--last`는 모든 스냅샷을 같은 설정으로 색인하고 결과 데이터에 `index`를 하나 적는다
- `--append`는 데이터의 `index`와 이번 설정(명령줄이나 `atlas.toml`)을 견줘 다르면 거부한다. 경고만 하지 않고 거부한 이유: feature가 다른 스냅샷이 섞이면 feature 때문에 생기고 없어진 함수가 그 커밋의 변경처럼 보인다. qdrant에서는 feature를 켜자 함수 13개가 같은 파일, 같은 줄인데 id가 바뀌었다(4.2). 섞이면 이것도 지우고 더한 함수로 보인다
- 거부는 git 검사와 색인보다 먼저 하고 파일을 고치지 않는다. 설정을 바꾸려면 `--commits`로 다시 만든다

#### 2.6 정답 목록 형식과 `scripts/scale-real.mjs`

정답 목록에 선택 항목 `featureCases`를 더했다(`docs/BUILD-GUIDE.md` 7.5). 항목마다 `features`, `why`, `read`, `replaces`(빠지는 항목의 `id`나 `inline` 값), `entries`(더하는 항목). 데이터의 `index.features`에 `features`가 모두 있거나 `index.allFeatures`이면 그 경우를 써서 `replaces`의 항목을 빼고 `entries`를 더해 맞춘다.

- `entries`와 `outOfScope`는 바이트 단위로 그대로다. `featureCases`를 모르는 도구(`watch.mjs`의 `checkEntries`, 10-5의 `cmp-expected.mjs`, 11-3의 `cmp.mjs`)도 기본 기능 데이터에는 전과 같은 결과를 낸다. feature 데이터에 옛 도구를 쓰면 바뀐 두 항목이 놓침과 더 찾음으로 나온다(uv에서 확인)
- `scale-real.mjs`: `--features`, `--all-features`, `--no-default-features`를 build, history, jobs 단계의 `repo-atlas build`에 넘기고, index 단계는 rust-analyzer 설정에 `cargo.features`와 `cargo.noDefaultFeatures`를 더하고 `build --scip`에 같은 옵션을 준다. 결과는 `<work>/out/<대상>-features-<이름들>`에 따로 쓴다. 진입점 비교는 `featureCases`를 넣는 `entriesFor`를 거침
- `watch.mjs`는 고치지 않았다. 네 대상의 목록에 `featureCases`가 없고 감시는 기본 기능으로만 돈다

| 목록 | 경우 | 바꾸는 것 |
|---|---|---|
| uv | `self-update` | 인라인 `uv self update crates/uv/src/lib.rs:1475` 대신 커맨드 `uv self update`, 핸들러 `uv::commands::self_update::self_update` |
| uv | `render` | 인라인 `uv-dev render-benchmarks crates/uv-dev/src/lib.rs:103` 대신 커맨드, 핸들러 `uv_dev::render_benchmarks::render_benchmarks` |
| qdrant | `staging` | HTTP 셋을 더함: `GET /collections/{collection_name}/shards/{shard}/wal`, `…/recovery_point`(`debug_api::staging`), `POST /collections/{collection_name}/debug`(`update_api::staging_operation`) |
| qdrant | `service_debug` | 인라인 `TIMER src/main.rs:343`을 더함(`spawn_deadlock_checker`가 스레드에 넘긴 클로저의 10초 loop) |

핸들러와 등록 줄은 추출 결과를 보기 전에 소스에서 읽어 적고, 뒤에 데이터와 맞췄다. qdrant의 `at`은 11-3처럼 `fn`이 있는 줄이다. qdrant의 넷은 11-3 목록의 `outOfScope`에 이유와 함께 있던 것이고 `outOfScope`는 그대로 뒀다.

#### 2.7 문서

- `docs/BUILD-GUIDE.md`: 2.1에 기본 feature로 색인한다는 것과 OUT_DIR의 `cargo check`, 2.7에 옵션, rust-analyzer 설정, 이름 검사, 데이터와 보고서, `atlas.toml`, `--scip`, 히스토리와 `--append`, `--append` 거부 목록, 7.5에 `featureCases`, 7.6에 `scale-real.mjs`의 feature 옵션
- `docs/DATA-SCHEMA.md` 2장에 `index`
- `README.md`의 `build` 옵션 줄과 `scale-real.mjs` 줄
- `crates/atlas-extract/src/config.rs` 맨 위 주석의 `[index]`

### 3. 확인한 방법

#### 3.1 시험

| 시험 | 내용 |
|---|---|
| `build::tests` 셋(새로) | 이름 나누기와 정렬, 데이터 항목과 옵션 글로 오가기, rust-analyzer 설정 JSON. 손으로 쓴 `cargo metadata`로 이름 검사(그냥 이름, 멤버/이름, 의존성/이름, rename한 의존성, 틀린 다섯). 로그에서 `--no-deps` 경고 찾기 |
| `feature_options_go_to_rust_analyzer_and_into_the_data`(새로) | `fixtures/extract-mini`를 복사하고 `shop-core`에 feature `fast`를 더함. rust-analyzer 대신 받은 설정을 적고 고정 색인을 내는 셸 스크립트를 `--rust-analyzer`로 줌. 옵션 없음(설정 없음, 데이터는 정답 파일과 같음), `--features` 두 번, `--all-features`, `--scip`과 함께(색인하지 않음), `atlas.toml`의 `[index]`, 명령줄이 `[index]`를 이김, 이름 셋과 clap 충돌의 거부(색인 전), 경고가 있으면 거부, 옵션이 없으면 같은 경고로도 통과 |
| `history_and_append_keep_the_feature_options`(새로) | 실제 rust-analyzer. `#[cfg(feature = "extra")]` 함수가 있는 커밋 셋. `--features extra`로 만든 히스토리에만 그 함수와 변경분이 있고 옵션 없이 만든 것에는 없음. `--append`를 옵션 없이, `--all-features`로, `--features extra --no-default-features`로 주면 거부하고 파일은 그대로. 같은 옵션이면 한 번에 만든 것과 바이트 단위로 같음 |
| `atlas-model` `index_settings_are_optional_and_checked`(새로) | `index`가 있는 데이터가 검사를 통과하고 읽고 쓴 JSON이 같음. 형식 오류 넷과 모르는 키 하나가 `where: root`의 오류 하나씩 |
| `config::tests` | `[index]` 읽기와 오타 거부 |

#### 3.2 옵션 없이 돌린 결과

시작 커밋 `261431e`을 `git archive`로 `<scratch>/w12-2/main-src`에 풀어 따로 빌드한 바이너리와 이 묶음의 바이너리를 같은 입력에 돌렸다.

| 입력 | 데이터 | 보고서 |
|---|---|---|
| mdBook(`<scratch>/mdbook`, `mdbook.scip`) | 같음(586,913바이트) | 같음 |
| uv(`w10-5/uv.scip`) | 같음(14,949,619바이트) | 같음 |
| qdrant(`w11-3/qdrant.scip`) | 같음(28,561,850바이트) | 같음 |
| 감시 넷(`watch.mjs`, 새로 색인, 08:46~08:49, 부하 1.2~4.9) | 넷 모두 같음(583,834, 165,899, 648,743, 119,586바이트) | 넷 모두 같음 |

- 감시는 이 묶음의 바이너리로 "기준 안"(종료 0), 네 대상 모두 기준 수치와 같음(43, 41, 44, 40개 항목), 진입점 놓침 0. `watch/baseline.json`은 다시 만들지 않음
- `build`의 요약 글은 출력 경로와 추출 시간만 다름(옵션이 없으면 새 줄이 없음)

#### 3.3 그 밖

- `scripts/check.sh` PASS(fmt, clippy `-D warnings`, 시험 전부, `viewer/dist` 다시 만들어 견주기, `golden.mjs --check`)
- 고정 사례 다섯의 pack HTML을 화면 비교(`screencmp.mjs`, 1440x900): 234, 230, 171, 220, 205개 항목 모두 main과 같음(다름 0). pack HTML은 `atlas-wasm` 태그만 다르고 나머지는 main 바이너리의 것과 바이트 단위로 같음
- feature로 만든 uv 데이터를 pack해 headless Chromium에서 열었다. 커맨드 87개, `uv self update`(함수 259개, 최대 10촌)와 `uv-dev render-benchmarks`(함수 4개)가 목록에 보이고 콘솔 오류와 외부 요청은 0. 기본 데이터의 페이지는 커맨드 85개
- 한국어 문서(이 문서, BUILD-GUIDE, DATA-SCHEMA, README) `slop_scan.py --info` WARN 0
- scratch(`<scratch>/w12-2`)는 uv의 `--all-features` 검사 뒤 11GB로 가장 컸고, 끝나고 대상 저장소의 target, 감시 저장소 사본, main 바이너리의 빌드 폴더를 지워 3.3GB. 남긴 것은 데이터와 보고서, 로그, 받은 소스와 의존성

### 4. 측정

시간은 벽시계 시간이다. 최대 메모리는 `/usr/bin/time -v`의 최대 RSS로, 가장 큰 프로세스 하나(rust-analyzer)의 값이다. 기본 기능의 수치는 10-5, 11-3이 만든 SCIP(target이 있을 때 색인)에 이 묶음의 바이너리를 돌린 것이고, main 바이너리의 결과와 바이트 단위로 같다. feature 쪽은 이 묶음에서 복사한 저장소를 새로 색인했다. 두 쪽에 다 있는 함수는 uv와 qdrant 모두 본문 해시와 줄이 하나도 다르지 않아, 아래 차이는 feature에서 온 것이다.

#### 4.1 uv (`cb44dfa2757f`, `--features self-update,render`)

| 단계 | 시간 | 최대 메모리 | 부하(시작, 끝) | 비고 |
|---|---|---|---|---|
| `build --features self-update,render` | 649.3초(색인 644.4초, 추출 4.5초) | 7.20GB(7,203,520KB) | 9.32, 4.11 | 복사한 저장소에 target이 없어 빌드 스크립트와 proc-macro를 이 feature로 빌드하는 시간이 들어 있음. 10-5의 기본 기능 색인(target 있음, 597.8초)과는 조건이 달라 견주지 않음 |

| 항목 | 기본 기능 | `self-update,render` | 차이 |
|---|---|---|---|
| 함수 | 7,608 | 7,629 | 새로 26(`crates/uv/src/commands/self_update.rs` 22, `crates/uv-dev/src/render_benchmarks.rs` 4), 빠짐 5 |
| 엣지 | 18,274 (call 17,116, dyn 1,102, spawn 56) | 18,328 (call 17,167, dyn 1,105, spawn 56) | 이쪽에만 60, 기본에만 6 |
| 커맨드 | 85 | 87 | `uv self update`, `uv-dev render-benchmarks` |
| 인라인 핸들러 | 5 | 3 | 위 둘이 빠짐 |
| 테스트 | 5,594 | 5,619 | 새로 27(단위 시험 `commands::self_update::tests` 16, 통합 시험 `self_update` 11), 빠짐 2 |
| 어느 커맨드에서도 닿지 않는 함수 | 1,889 | 1,885 | |
| 정답 목록 | 90 중 90 | 90 중 90(`featureCases` 둘) | |
| JSON | 14,949,619바이트 | 15,002,346바이트 | |

- 빠진 함수 5개(`uv::install_source`의 넷, `<ExternallyInstalledError as Hinted>::hints`)와 테스트 2개(`install_source::tests`)는 `crates/uv/src/lib.rs`의 `#[cfg(not(feature = "self-update"))]` 아래 코드다. 기본에만 있는 엣지 6개는 모두 이 함수들의 것
- 새 함수 26개 중 어느 커맨드에서도 닿지 않는 것은 `self_update::default_modify_path` 하나다. serde 속성 `#[serde(default = "default_modify_path")]`의 문자열로만 불려 엣지가 없다
- 같은 SCIP에서 바이너리 둘의 기본 데이터가 같으므로(3.2) 기본 기능 쪽 수치는 main과 같다

#### 4.2 qdrant (`09bb4ca`, `--features staging,service_debug`)

qdrant 루트 패키지의 기본이 아닌 feature 15개 중 11-3 목록이 범위 밖으로 둔 둘을 골랐다. `staging`은 그냥 이름이라 이것이 있는 workspace 패키지 여섯(루트, collection, shard, storage, edge, edge-ffi)에서 켜진다.

| 단계 | 시간 | 최대 메모리 | 부하(시작, 끝) | 비고 |
|---|---|---|---|---|
| `build --features staging,service_debug` | 690.9초(색인 683.5초, 추출 6.8초) | 8.63GB(8,634,516KB) | 4.59, 1.60 | target이 빈 상태에서 시작(11-3의 빈 target 기본 기능 614.5초와 조건은 비슷하지만 이번에는 다른 묶음의 rust-analyzer가 함께 돌았음). `PROTOC`은 11-3의 protoc 34.1 |

| 항목 | 기본 기능 | `staging,service_debug` | 차이 |
|---|---|---|---|
| 함수 | 16,192 | 16,212 | 새로 20, 빠짐 0, id만 바뀜 13 |
| 엣지 | 34,149 (call 26,000, dyn 7,932, spawn 167, net 46, chan 4) | 34,193 (call 26,046, dyn 7,930, spawn 167, net 46, chan 4) | id가 바뀐 13개를 맞춰 보면 이쪽에만 46, 기본에만 2 |
| 커맨드 | 218 | 221 | staging HTTP 라우트 셋 |
| 인라인 핸들러 | 6 | 7 | `TIMER src/main.rs:343` |
| 테스트 | 3,149 | 3,157 | 새로 8(storage의 단위 시험 4와 통합 시험 3, collection의 통합 시험 1). 기본 기능 데이터에는 없던 것 |
| 어느 커맨드에서도 닿지 않는 함수 | 4,359 | 4,361 | |
| 정답 목록 | 224 중 224 | 228 중 228(`featureCases` 둘) | |
| JSON | 28,561,850바이트 | 28,594,215바이트 | |

- 새 함수 20개: `lib/storage/src/content_manager/staging.rs` 8, `lib/shard/src/operations/staging.rs` 4, `src/actix/api/debug_api.rs` 3(`mod staging`), `lib/collection/src/operations/staging.rs` 2, `shard::update::process_staging_operation`, `update_api::staging_operation`, `qdrant::spawn_deadlock_checker`. 모두 `#[cfg(feature = "staging")]`이나 `#[cfg(feature = "service_debug")]` 아래
- id만 바뀐 13개: 같은 파일, 같은 줄의 trait 구현인데 self 타입의 경로가 `edge` crate의 재내보내기로 바뀜(`<shard::operations::point_ops::PointOperations as EstimateOperationEffectArea>::estimate_effect_area`가 `<edge::PointOperations as …>::estimate_effect_area`). `lib/collection/src/operations/verification/update.rs`의 7, `operation_effect.rs`의 3, `lookup/types.rs`의 2, `operations/types.rs`의 1. feature가 켜는 패키지 중 `collection`에 `edge` 의존성을 넣는 것(`edge-verify`)은 없어서, rust-analyzer가 왜 이 경로를 쓰는지는 가리지 않았다. 2.5의 `--append` 거부가 이런 차이를 한 데이터에 섞지 않게 한다
- 기본에만 있는 엣지 2개는 `storage::rbac::ops_checks::Access::check_point_op`에서 `SearchRequestInternal`의 구현 둘로 가는 dyn 엣지. feature가 켠 코드가 그 자리의 타입 집합을 바꿔 일반화 코드 좁히기(`generic.rs`)의 결과가 달라진 것으로 보이나 하나씩 따라가지는 않음

#### 4.3 `--all-features`

scale-real.mjs의 index 단계(`--steps index --index default --all-features`)로 돌렸다. rust-analyzer 설정은 `{"cargo": {"features": "all", "noDefaultFeatures": false}}`이고, 그 SCIP에 `build --scip --all-features`를 돌린다. 앞의 feature 색인이 남긴 target을 그대로 써서 빌드 스크립트 대부분은 다시 빌드하지 않았다. 최대 메모리는 `scale-real.mjs`가 잰 프로세스 트리의 합이다.

| 대상 | 시간 | 최대 메모리 | 부하 | 함수 | 엣지 | 커맨드 | 테스트 | 정답 목록 |
|---|---|---|---|---|---|---|---|---|
| uv | 466.2초 | 7.10GB | 3.67 | 7,635 | 18,334 | 87 | 5,670 | 맞추지 않음(아래) |
| qdrant | 426.5초 | 8.95GB | 3.73 | 16,448 | 35,174 | 221 | 3,172 | 228 중 228(`featureCases` 둘이 `allFeatures`로 들어감) |

- uv: `self-update,render`와 견줘 함수 6개(`uv-pep508` 5, `uv::logging::setup_durations`)와 테스트 51개가 더해지고 빠진 것은 없다. 커맨드 87개는 id와 루트가 모두 같다. 이 실행 때는 index 단계가 보고서를 쓰지 않아 인라인 목록이 없어서 정답 목록은 맞추지 않았다(그 뒤 index 단계가 `--report`도 쓰게 고침). `cargo check --workspace --all-targets --all-features`(오프라인)가 오류 없이 끝났다(181.7초, 부하 1.2에서 6.7). 더 깔 것이 없었다
- qdrant: `staging,service_debug`와 견줘 함수 236개(`lib/segment` 134, `lib/gpu` 89, `lib/storage` 7, `lib/bm25` 4, `lib/collection` 3, `src/main.rs` 1), 엣지 981개, 테스트 15개가 더해지고 빠진 것은 없다. 커맨드는 같다
- qdrant의 `cargo check --workspace --all-targets --all-features --keep-going`은 빌드 스크립트 둘에서 실패했다(191.4초): `shaderc-sys`(`gpu` feature, `cmake` 없음), `unwind-sys`(`stacktrace` feature, 시스템 라이브러리 `libunwind-ptrace` 없음). 그 밖의 오류는 나오지 않았지만 두 crate에 기대는 crate는 검사되지 않았다. cmake와 libunwind는 깔지 않았다
- rust-analyzer는 빌드 스크립트가 실패해도 종료 코드 0으로 색인을 끝내고 `repo-atlas build`도 데이터를 만든다. 실패한 빌드 스크립트의 OUT_DIR(여기서는 의존성 crate의 것)만 빠지고 workspace 소스(`lib/gpu` 등)는 색인된다. `scale.log`에 남은 rust-analyzer 출력에는 `shaderc`라는 말이 없었다
- 시간은 target을 다시 쓴 것이라 앞 두 표의 시간(빈 target)과 견주지 않음

### 5. 정답 파일과 화면 파일

- `fixtures/`의 정답 파일, 화면 비교 항목, 터미널 화면 파일은 바뀌지 않았다. `check.sh`의 정답 비교 통과, 화면 비교 다섯 모두 다름 0(3.3)
- 바뀐 산출물은 `viewer/dist/atlas.wasm` 하나(1,690,138바이트에서 1,694,084바이트). `atlas-model`의 `Atlas`에 선택 항목 `index`가 생겨 wasm의 역직렬화 코드가 바뀐 것이다. 다시 만들지 않으면 `index`가 있는 데이터를 페이지가 모르는 필드로 거부한다. `engine.js`와 `app.js`는 그대로
- `watch/large/uv-expected.json`, `qdrant-expected.json`: `about`에 한 문장, `featureCases`를 더함. 나머지는 그대로
- `watch/baseline.json`, `watch/expected/`는 그대로

### 6. 하지 않은 것과 재지 못한 것

- 큰 저장소에서 feature를 켠 히스토리(`--commits`, `--append`)는 돌리지 않았다. 같은 설정으로 모든 커밋을 색인하는 것과 `--append` 거부는 작은 저장소 시험(실제 rust-analyzer)으로만 봤다
- 기본 기능과 feature 쪽의 색인 시간은 조건이 달라(기본은 target이 있을 때 만든 SCIP, feature 쪽은 빈 target에서 시작) 견주지 않았다. 같은 조건에서 기본 기능을 다시 색인하지 않았고, 두 쪽에 다 있는 함수의 해시와 줄이 같은 것으로 차이가 feature에서 온 것임을 봤다
- `--no-default-features`는 작은 workspace와 시험에서만 돌렸다. uv와 qdrant에서는 돌리지 않음
- 의존성의 feature(`tokio/tracing` 같은 `의존성/이름`)는 미리 검사하지 못하고 rust-analyzer의 `--no-deps` 경고로만 잡는다. 이 경고는 rust-analyzer 1.99.1의 로그 문구에 기대므로 판이 바뀌면 다시 확인해야 함. 경고로 멈추는 것은 가짜 rust-analyzer 시험으로만 봤다
- qdrant에서 id가 바뀐 함수 13개(4.2)가 왜 `edge` crate의 경로로 나오는지 가리지 않았다
- 화면은 `index`를 보이지 않는다. 어떤 feature로 만든 지도인지 화면에서는 알 수 없음(`viewer/src`는 이 묶음의 범위 밖). feature 데이터로 웹 화면은 열어 커맨드 목록만 봤고, 첫 화면과 클릭 시간, 데스크톱, 터미널은 재지 않음
- `watch.mjs`는 `featureCases`를 읽지 않는다. 감시 대상 넷은 기본 기능으로만 돈다
- `repo-atlas build`는 rust-analyzer가 돌린 빌드 스크립트의 실패를 알리지 않는다(4.3의 qdrant). 기본 feature에서도 같지만, `--all-features`처럼 시스템 라이브러리가 더 드는 설정에서 잘 생긴다
- `scale-real.mjs`의 feature 옵션은 `--steps validate`(빈 결과)와 index 단계(4.3)로만 돌렸다. build, history, jobs 단계에 옵션이 넘어가는 것은 코드로만 확인함

### 7. 이 묶음의 범위 밖에서 고친 파일

이 묶음의 범위는 `crates/atlas-cli`, `crates/atlas-extract`의 색인과 설정 부분, `docs/BUILD-GUIDE.md`, `docs/DATA-SCHEMA.md`, README의 이 기능 줄, `watch/large/`, `scripts/scale-real.mjs`, 시험이다. 그 밖에서 고친 것:

- `crates/atlas-model/src/schema.rs`(`Atlas.index`, `IndexSettings`), `crates/atlas-model/src/validate.rs`(필드 표에 `index`, `child_where`에 `index`), `crates/atlas-model/tests/schema.rs`(시험 하나). 데이터에 설정을 남기려면 타입 있는 레코드와 검사가 새 항목을 알아야 함. 12-1도 이 crate를 고치므로 합칠 때 `Atlas`와 필드 표가 겹칠 수 있음
- `viewer/dist/atlas.wasm`: 위 때문에 다시 만든 것(5장). `viewer/src`는 고치지 않았고 `viewer/src/schema.ts`의 타입에도 `index`를 더하지 않음(화면이 읽지 않음)
- `crates/atlas-extract/src/lib.rs`: `Atlas`를 만드는 곳에 `index: None` 한 줄

## 남은 것 (모아 둠)

- 12-1: derive가 만든 구현은 그래프에 함수가 없어 표시할 것이 없음. `macro_rules!`가 만든 구현은 보지 않음(uv와 qdrant에는 0개). 라이브러리가 부르는 구현에서만 닿는 함수(uv 262, qdrant 307)는 지도에서 보통 모양. CLI의 상태 차트 글과 엔진의 차트 보고는 아직 나누지 않음. 검색 순위 보정은 닿지 않는 함수를 모두 같은 값으로 낮춤
- 12-2: 화면(웹, 데스크톱, 터미널)은 데이터의 `index`(색인한 feature)를 보이지 않음. uv와 qdrant에서 feature를 켠 히스토리와 `--append`, `--no-default-features`는 돌려 보지 않음. qdrant `--all-features`는 시스템 도구(cmake, libunwind)가 없어 빌드 스크립트 둘이 실패하는데 rust-analyzer와 repo-atlas는 그것을 알리지 않음. `watch.mjs`는 정답 목록의 `featureCases`를 읽지 않음
- 11단계의 남은 것(데스크톱 첫 클릭, 첫 화면 직후의 검색, 큰 저장소 색인 시간, 실제 statechart 산출물)은 그대로
