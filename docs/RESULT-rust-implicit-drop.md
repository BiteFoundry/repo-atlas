# RTT의 암시적 소멸 호출 복원 결과

RTT `bb079a6`에서 Rust가 암시적으로 실행할 수 있는 소멸 호출 31쌍을 구조도에 추가했다. 이전에 조사한 실행 가능 관계 28쌍을 모두 복원했고, 기존 목록에 없던 3쌍을 소스와 컴파일러 중간 표현(MIR)에서 확인했다. 대표 경로는 오프라인 뷰어에서 `bin:rtt → main → SingleInstanceGuard::drop`으로 열리며 마지막 연결에 `implicit Drop (추론)`이 표시된다. [오프라인 RTT 지도](../../implicit-drop-results-2026-11-30/RTT.html) · [뷰어에서 확인한 경로](../../implicit-drop-results-2026-11-30/packed-path.json)

## 같은 소스로 비교한 구조도

기준 도구는 `bcd61c3`이다. Windows x86-64 MSVC, Rust 1.99.1, RTT 기본 Cargo feature로 같은 리비전을 각각 일반 `repo-atlas build`로 색인했다.

| 측정 항목 | 변경 전 | 변경 후 |
|---|---:|---:|
| 최초 감사 목록에서 연결된 쌍 | 0/29 | 28/29 |
| 최초 목록 중 실행 가능한 쌍 | 0/28 | 28/28 |
| 검증된 암시적 소멸 호출 전체 | 0 | 31 |
| 감사에서 확인한 제품 함수 | 2,417/2,417 | 2,417/2,417 |
| 일반 직접 호출 | 3,284/3,287 | 3,284/3,287 |
| 구체 trait 호출 | 34/34 | 34/34 |
| 제품 코드에서 테스트용 fake 구현으로 향하는 동적 연결 | 0 | 0 |
| 커맨드에서 도달하는 함수 | 2,102 | 2,115 |

그래프 전체의 함수 레코드 2,418개와 기존 엣지 4,770개가 모두 보존됐다. 새로 생긴 엣지 31개 중 20개는 정상 경로에서 실행 가능하고, 11개는 패닉 언와인드에서만 실행 가능하다. 고정된 입력과 측정 목록에 대한 결과이며, 필드·컨테이너 내부 연쇄 소멸, 클로저·async 상태 머신의 정리까지 합친 재현율은 측정하지 않았다. [기준선](../../implicit-drop-results-2026-11-30/baseline.json) · [호출자·소멸자별 비교](../../implicit-drop-results-2026-11-30/final-acceptance.json)

### 최초 29쌍 중 한 쌍을 제외한 근거

`ReviewQueue::merge_notion_proposal`은 `TempMarkdownFile`을 `create_notion_merged_page`로 넘긴다. 컴파일러는 이 호출 전에 지역 변수의 소멸 플래그 `_45`를 `false`로 내린다. 정리 블록 `bb25`에서 `drop(_8)`이 있는 `bb24`로 가려면 이 플래그가 참이어야 하므로 해당 소멸에는 도달할 수 없다. 최초 감사에서는 MIR에 `drop(_8)`이 등장한 것을 세었다. [해당 함수의 MIR](../../implicit-drop-results-2026-11-30/merge_notion_proposal.mir.txt) · [최초 29쌍](../../source-structure-audit-1796008141044/implicit_drop.json)

| 추가로 확인한 호출자 | 소멸 대상 | 실행 가능한 상황 |
|---|---|---|
| `rtt_runtime::app::new_settings_controller` | `SettingsController::drop` | 컨트롤러를 반환하기 전에 패닉이 발생해 스택을 되감는 경로 |
| `rtt_tui::runner::run_tui_app` | `SettingsController::drop` | 재노출된 타입의 컨트롤러를 소유한 함수가 끝나거나 언와인드하는 경로 |
| `rtt_tui::terminal::LiveTerminal::enter` | `TerminalGuard<CrosstermOps>`의 `Drop::drop` | 구체 타입의 터미널 가드를 보유한 경로에서 정리되는 경우 |

## 회귀 검증

- 소형 Rust 워크스페이스에서 실행 카운터로 소멸을 확인했다. 기본 양성 11쌍을 복원했고, 소유권을 넘기거나 빌리거나 소멸을 억제하는 음성 호출자 12개에서는 오탐이 0개였다. `panic=abort`로 바꾸자 언와인드 전용 2쌍이 사라졌다. 동명 타입과 Cargo feature 전환도 검사했다. [검증 목록](../fixtures/implicit-drop/expected.json)
- 세 커밋에서 가드 소유권을 반환하도록 바꾸자 원래 함수의 소멸 연결이 사라졌고, 다음 커밋에서는 소유권을 받은 함수에 연결이 생겼다. 일괄 색인과 `--append` 결과가 일치했다. 외부 SCIP만 주거나 일부 타깃에서 컴파일이 실패하는 경우에도 CLI가 유효한 그래프와 수집 범위를 출력했다. [CLI 인수 시험](../crates/atlas-cli/tests/implicit_drop.rs)
- Windows에서 공개 CLI 인수 시험 6개가 통과했다. WSL에서 저장소의 전체 검사 `scripts/check.sh`가 통과했다. 여기에는 포맷, Clippy, 워크스페이스 테스트, 뷰어 배포본 재현 및 골든 파일 비교가 포함된다. [전체 검사 로그](../../implicit-drop-results-2026-11-30/wsl-check.log)

## RTT 빌드 비용

Windows에서 release 실행 파일로 측정했다. 첫 실행은 새 Cargo 타깃 디렉터리를 사용했고 이후에는 같은 디렉터리를 재사용했다. 최종 실행 파일로 한 차례 더 색인했고 세 결과의 구조도 JSON은 SHA-256이 같았다.

| 실행 | 전체 경과 시간 | SCIP 색인 | MIR 수집 | 그래프 추출 |
|---|---:|---:|---:|---:|
| 변경 후 첫 빌드 | 250.9초 | 77.1초 | 170.4초 | 2.4초 |
| 변경 후 반복 빌드 | 56.7초 | 0.4초 | 53.7초 | 2.2초 |
| 최종 실행 파일로 한 번 더 반복 | 39.6초 | 0.4초 | 36.9초 | 1.9초 |

비교용 변경 전 실행은 SCIP 캐시 적중 상태에서 약 2초였다. 반복 빌드에서도 13개 제품 타깃의 MIR을 새로 생성하는 단계가 가장 오래 걸렸다. 컴파일러 출력은 총 26,933,052바이트(25.69 MiB)이며 수집 후 임시 파일을 정리한다. 병렬 개발 작업과 부하가 겹친 구간이 있어 시간은 이 장비의 관측값으로 읽어야 한다. [첫 실행](../../implicit-drop-results-2026-11-30/cold.log) · [반복 실행](../../implicit-drop-results-2026-11-30/warm.log) · [최종 실행](../../implicit-drop-results-2026-11-30/final.log) · [타깃별 수집 결과](../../implicit-drop-results-2026-11-30/final-report.json)
