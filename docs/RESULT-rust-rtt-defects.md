# RTT 결함 수정 결과

Windows에서 기준 버전 `dff0464`와 변경한 CLI로 RTT `bb079a6`을 분석했다. 기본 feature와 `rustup run 1.99.1 rust-analyzer`를 사용했다. 구현 기준은 [작업계획서](PLAN-rust-rtt-defects.md)에 있다.

| 측정값 | 기준 | 수정 후 |
|---|---:|---:|
| 공개 그래프 함수 / 엣지 | 2,554 / 4,852 | 2,418 / 4,645 |
| 명령 수 / 명령에서 도달하는 함수 | 3 / 2,153 | 3 / 2,102 |
| 클립보드 관련 함수 4개 중 명령에서 도달 | 0 | 4 |
| 두 fake 파일 밖에서 안으로 향하는 dyn 엣지 | 84 | 0 |
| 해당 두 파일에서 명령이 도달하는 fake 함수 | 54 | 0 |
| 테스트 / Cargo 목록과 이름 불일치 | 865 / 0 | 865 / 0 |
| 테스트 고유 진입점 / 명령과 테스트가 도달하는 함수 합집합 | 942 / 2,373 | 868 / 2,261 |
| 명령·외부 trait로 설명되지 않는 함수(`nowhere`) | 308 | 231 |
| `conf == "inferred"`인 엣지 | 481 | 411 |

제품 범위에서 빠진 함수 136개는 `rtt-session/src/testing.rs` 69개, `rtt-tui/src/fake_backend.rs` 50개, `rtt-tui/src/test_support.rs` 16개, `rtt-captions/src/source.rs`의 테스트용 `ReadyBackend::create` 1개다. 수정 후 추정 엣지는 dyn 373개, chan 23개, call 15개다.

## 결함별 검증

- **D1** — 명령 루트에서 독립적으로 그래프를 순회하여 클립보드 복사·읽기 함수와 내부 변환 함수 2개가 모두 도달하는 것을 확인했다. 별도의 실제 Rust workspace에서는 정적 테이블을 별칭 상수를 통해 읽을 때 콜백 경로가 생기고 미사용 테이블의 콜백은 미도달이었다. 함수 내부 상수의 스코프와 중첩 함수 경계도 회귀 테스트에 포함했다.
- **D2·D5** — 기본 제품 범위의 dyn 후보에서 개발 전용 구현을 제외한다. 같은 fixture를 명시적 Cargo feature로 다시 분석하면 제품 impl과 feature 뒤의 impl이 모두 남았다. 분석 조건은 `report.buildConditions`에서 확인한다. 요청 옵션, 컴파일러에서 읽은 target·cfg, workspace 메타데이터에서 계산한 제품·개발용 feature는 출처가 다르다. 외부 SCIP에서는 생성 환경을 확인할 수 없는 항목이 있다.
- **D3** — RTT의 예제 target 3개와 테스트 진입점에서 다시 순회했다. 231개 가운데 테스트 전용 148개, 예제 전용 3개, 양쪽에서 쓰는 함수 1개, 분석한 루트에서 경로를 찾지 못한 함수 79개다. 함수 ID와 개수는 `report.unreached.nowhereBreakdown`에 있다. 79개를 코드 삭제 기준으로 사용하려면 대상 플랫폼과 feature, 외부 호출 가능성을 별도로 확인해야 한다.
- **D4** — 13개 workspace member 중 공개 그래프에 들어간 crate는 12개다. `report.excludedCrates`가 나머지 `rtt-testkit`의 사유를 `devOnly`로 기록한다. 소속 테스트 11개와 그중 제품 함수로 이어지는 기존 9개의 진입점을 ID로 대조했다.
- **D6** — 기초 산출물의 derive 호출 278건 가운데 제품 그래프에 남은 호출은 250건이다. 제외된 28건은 fake 구현 파일 두 곳에서 나온다. 250건 중 168건은 처리 가능한 필드 타입으로 분류됐고 82건은 래퍼 타입 때문에 미해석으로 남았다. 이 RTT 버전에서 새로 연결한 수동 trait 구현은 0건이다. 실제 Rust fixture에서는 바깥 구조체의 `derive(Default)`가 호출하는 수동 `Inner::default`까지 연결됐고 `Option<Inner>::default()`에는 내부 구현 엣지가 생기지 않았다.
- **D7** — 기준 및 변경 산출물 모두 report의 `inferredEdges`가 출력 엣지에서 직접 센 값과 일치했다. 추론된 call과 직접 해석한 spawn의 회귀 검사를 포함한다.

## 실행한 검사

- Windows에서 `cargo test --locked -p atlas-extract -p atlas-engine -p atlas-cli`의 테스트 153개가 통과했다. RTT 산출물은 `repo-atlas validate`로 검사했다. RTT 그래프는 별도 스크립트로 순회했고 `cargo test --workspace -q -- --list`와 테스트 이름을 대조했다.
- 기본 feature, 명시적 feature, 외부 SCIP 세 입력을 같은 소형 workspace에서 검증했다. 기본·명시적 feature 각각에서 SCIP 캐시 미스와 히트의 atlas JSON 해시가 일치했다.
- Ubuntu WSL에서 저장소의 `bash scripts/check.sh`를 실행했다. 이 검사는 포맷, Clippy, 전체 workspace 테스트, 배포용 뷰어 재빌드, golden 비교를 포함한다.
- Windows 전체 workspace에는 Rust 결함 수정 전부터 실패한 C/C++ 테스트가 2개 있다. `compdb::tests::windows_commands_keep_backslashes`는 명령줄 형식 판정, `paths::tests::scope_gives_one_relative_path_for_every_windows_form`는 경로 정규화에서 기대값과 달랐다.

## 처리 시간

같은 Windows PC에서 RTT의 동일한 SCIP 파일(약 28 MB)을 입력으로 기준·변경 release CLI를 번갈아 실행했다. 첫 실행을 제외한 3회의 중앙값은 **390 ms → 785 ms**였다. 이 시간에는 workspace 조회, 추출, 검증, JSON 쓰기가 들어간다. rust-analyzer가 새 색인을 만드는 시간은 제외했다. 이 입력에서 추가 분석 비용은 약 0.40초였다.
