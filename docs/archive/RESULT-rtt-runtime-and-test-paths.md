# RTT 실행 경로와 테스트 영향 분석 개선 결과

고정한 RTT 입력에서 여섯 결함의 인수 조건을 충족했다. 바이너리 실행 테스트 9개가 `main`과 CLI 파서 변경에서 모두 선택되고, 제품이 테스트 드라이버로 넘어가던 경로가 사라졌다. 제품 명령에서 도달하는 함수는 2,102개에서 2,100개로 바뀌었다. 테스트 전용 경로의 함수 8개가 빠지고 시작 로그에서 파일 기록까지 이어지는 함수 6개가 들어온 결과다. [작업계획서](PLAN-rtt-runtime-and-test-paths.md) · [원인 분석](RCA-rtt-runtime-and-test-paths.md)

## 여섯 결함의 결과

| 결함 | 수정 전 | 수정 후 |
|---|---|---|
| 1. 같은 메시지 타입의 별도 채널 | `PipelineHandle`의 송신 경로 5개가 드라이버의 `drain_inbox`로 연결됐다. | 오탐 0개. 공용 `dispatch_action`과 `dispatch_notes_action`에서 드라이버로 가는 두 연결은 호출자가 전달한 채널에 따라 허용된다. 드라이버의 `drain_inbox` 또는 `process_one`을 변경하면 각각 드라이버를 사용하는 테스트 104개가 선택된다. |
| 2. 주입한 trait 구현 | 제품에서 `InlineSpawner::spawn`, `ManualSpawner`의 세 메서드와 `WorkerSpawner` 기본 메서드 두 개까지 도달했다. | 여섯 함수 모두 제품 경로에서 제외됐다. 제품의 `ThreadSpawner`와 드라이버의 구현·상속 기본 메서드는 각 경로에 남는다. |
| 3. 자막 게이트의 스레드 경계 | `AssembledRuntime::start_gated_inner → run_caption_gate_loop`가 일반 호출이었다. | 해당 연결은 `spawn` 한 개다. 이름이나 작업 객체를 생성하기 위해 먼저 실행하는 함수는 `call`로 유지된다. |
| 4. 전역 로거 | 제품에서 로거 설치까지 도달했다. | `rtt_tui::main → RttLogger::log → RotatingFileWriter::write_line`이 이어진다. 첫 연결은 `log::info!`에서 발생한 추론 `dyn`이고 둘째는 일반 호출이다. 로거 등록만 하는 예제, 일반 발행에서의 `flush`, 별도 테스트 로거도 확인했다. |
| 5. 자식 프로세스 테스트 | `main` 변경 시 0개, `parse_cli_args` 변경 시 6개를 선택했다. 양쪽 모두 바이너리 실행 테스트 9개를 놓쳤다. | 각각 9개와 15개를 선택했다. 두 경우 모두 대상 9개 전부를 포함한다. 도움말 테스트의 `help_text` 직접 진입점도 보존했다. |
| 6. Serde 구조체 기본값 | `Config::default` 변경 시 423개를 선택하면서 빈 JSON과 알 수 없는 키를 검증하는 테스트를 건너뛰었다. | 431개를 선택했고 `config::tests::config_deserializes_empty_and_unknown_keys`가 포함됐다. 추가 8개 중 나머지 7개는 바이너리 진입점을 복구하면서 선택된 CLI 테스트다. |

RTT 소스에서 채널·trait의 공용 호출은 `crates/rtt-pipeline/src/runtime.rs`의 `dispatch_action`(842행)과 `dispatch_notes_action`(1016행)에 있다. 시작 로그는 `crates/rtt-tui/src/main.rs`, 로거와 기록 함수는 `crates/rtt-runtime/src/logging.rs` 158행과 47행이다. 각 단독 변경의 함수 ID, 선택·건너뜀 목록과 명령별 경로는 보관한 `after-diff-*.json`에서 확인할 수 있다.

## 같은 입력에서의 비교

| 지표 | 수정 전 | 수정 후 |
|---|---:|---:|
| 제품 함수 / 명령 / 테스트 | 2,418 / 3 / 865 | 2,418 / 3 / 865 |
| 전체 연결 / 추론 연결 | 4,645 / 411 | 4,760 / 526 |
| 일반 호출 / 동적 호출 / 스레드 / 채널 | 4,236 / 373 / 13 / 23 | 4,235 / 493 / 14 / 18 |
| 진입점을 찾지 못한 테스트 | 15 | 10 |
| 제품이 도달하는 클립보드 함수 / 제외 대상 두 fake 파일의 함수 | 4 / 0 | 4 / 0 |

기준 CLI는 repo-atlas `6eac97d`, RTT는 `bb079a633703e45bee5aeedd0efa9ae8db3bf300`이다. Windows x86-64 MSVC, Rust 1.99.1, 기본 Cargo feature 환경에서 이전 RCA의 SCIP를 두 CLI에 똑같이 전달했다. SCIP의 SHA-256은 `be8c15a02d16f1a767a72d6897ba27ba9b57871f2cf5af1b796ae338bc807b80`이다. 기준 atlas는 이전 RCA의 JSON과 바이트까지 일치했다. 외부 SCIP 자체에는 생성 시점의 target·feature를 확정할 메타데이터가 없어 report에도 이 조건이 추정값으로 표시된다.

## 검증 방법과 해석 범위

- StackBite의 대화형 agy 세션 세 개에서 Gemini 4 Neon High로 테스트 영향, 채널·trait, 스레드·로거를 병렬 구현했다. 통합 후 동일한 SCIP로 atlas를 재생성하고, 함수 하나의 본문과 해시만 바꾼 합성 커밋을 사용해 공개 CLI의 `diff` 결과를 비교했다.
- RTT의 CLI 테스트 9개와 설정 역직렬화 테스트 1개를 실제로 실행했다. 다른 함수 이름을 쓰는 독립 Rust 예제에서는 실행 테스트 8개와 그래프 검사 20개를 통과했다. 실행하지 않은 `Command`, 동기 래퍼, 필드 수준 Serde 기본값, 서로 다른 수신자와 채널을 포함한다.
- 새 뷰어로 이전 JSON과 packed v3, 변경 JSON과 packed v4를 읽었다. 명령 세 개 각각에 대해 2,418개 함수의 도달 여부를 대조했다. 주요 단독 변경 7건에서 뷰어와 CLI의 선택 테스트 목록이 일치했다. 브라우저에서 묶음 HTML을 열어 RTT 명령의 호출 트리에서 `RttLogger::log`를 펼치면 `RotatingFileWriter::write_line`이 표시되는 것도 확인했다.
- 테스트 선택은 가능한 영향 범위다. 예를 들어 자막 루프를 바꾸면 선택 수가 24개에서 33개로 늘고 CLI 테스트 9개가 포함된다. 각 CLI 인자가 실제로 자막 루프에 들어갔다는 의미로 해석할 수 없다. 드라이버 104개도 단독 변경에서 같은 후보로 남는 경우가 있다. 구체 수신자·채널을 식별할 수 없는 진입점은 가능한 구현을 보존한다.
- 수정 후에도 미해결 호출 위치가 251개이고 테스트 10개의 진입점이 비어 있다. 동적 로거 등록의 성공 여부와 로그 레벨은 실행 시 결정된다. 정확도에 대한 결론은 여기서 대조한 RTT 경로와 회귀 사례에 한정한다.
- 뷰어에서 특정 커맨드의 실행 경로를 확인할 때는 호출 트리나 커맨드 지도를 사용한다. 함수 상세의 ‘호출하는 곳’과 ‘호출하는 대상’은 해당 함수의 모든 호출 문맥을 합쳐 보여 준다.

## 테스트와 처리 비용

Windows에서 `cargo test --locked -p atlas-extract -p atlas-engine -p atlas-cli -p atlas-model`의 테스트 196개가 통과했다. Ubuntu WSL에서는 `bash scripts/check.sh`가 전체 workspace 테스트 266개, Clippy, 포맷 검사, 뷰어 재빌드와 golden 비교를 통과했다. 실제 rust-analyzer 색인이 들어 있는 회귀 fixture에서 같은 함수로 들어온 제품·드라이버·외부 주입 호출을 각각 검사한다. [추출 회귀 테스트](../crates/atlas-extract/tests/context.rs) · [재귀·역방향 탐색·호환성 테스트](../crates/atlas-engine/tests/context.rs)

별도로 실행한 Windows `atlas-cpp` 라이브러리 테스트에서는 20개가 통과하고 기존 경로 처리 테스트 2개가 실패했다. 이전 RTT 보고서와 동일한 `compdb::tests::windows_commands_keep_backslashes`, `paths::tests::scope_gives_one_relative_path_for_every_windows_form`이다. Windows 뷰어 빌드를 위해 로컬 Rust 1.99.1에 `wasm32-unknown-unknown` 타깃을 추가했다. [Windows C++ 테스트 로그](../../rtt-runtime-paths-evidence-2026-11-29/windows-cpp.log)

| 같은 PC에서 측정한 값 | 수정 전 | 수정 후 |
|---|---:|---:|
| 고정 SCIP로 release CLI가 RTT atlas와 report를 생성한 시간 | 811 ms | 1,222 ms |
| atlas JSON 크기 | 4,116,239 B | 4,147,361 B |
| 뷰어 엔진에서 명령 3개의 도달 여부를 조회한 시간 | 12.6 ms | 12.7 ms |

두 release CLI를 번갈아 네 번씩 실행하고 첫 실행을 제외한 세 번의 중앙값을 구했다. 색인 생성 시간은 제외했다. 이 입력에서 추출 비용은 약 0.41초, JSON 크기는 31,122바이트 증가했다. 뷰어 수치는 각 버전에서 동일한 세 명령을 순회한 세 번의 중앙값이다. 변경본에서 호출 문맥을 기록한 엣지는 37개다.

## 로컬 산출물

검증한 소스 커밋은 `c045a14`다. 배포용 Windows 실행 파일로 고정 입력을 두 번 추출했을 때 두 atlas의 SHA-256은 모두 `141df7820c681eb63cdb2039d42af60b6c4ffc846f524e0725abc7906e835d3a`였다. 전후 atlas 모두 `validate` 오류는 0개다.

| 확인할 내용 | 파일 |
|---|---|
| 웹 브라우저에서 열 수 있는 RTT 호출 그래프 | [RTT.html](../../rtt-runtime-paths-evidence-2026-11-29/RTT.html) |
| 동일 버전으로 직접 분석할 Windows CLI | [repo-atlas.exe](../../rtt-runtime-paths-evidence-2026-11-29/repo-atlas.exe) |
| 고정 RTT의 추출 결과 | [이전 atlas](../../rtt-runtime-paths-evidence-2026-11-29/before-atlas.json) · [변경 atlas](../../rtt-runtime-paths-evidence-2026-11-29/after-atlas.json) · [이전 report](../../rtt-runtime-paths-evidence-2026-11-29/before-report.json) · [변경 report](../../rtt-runtime-paths-evidence-2026-11-29/after-report.json) |
| 선택된 테스트 수와 명령별 영향 | [이전 CLI 결과 요약](../../rtt-runtime-paths-evidence-2026-11-29/before-summary.json) · [변경 CLI 결과 요약](../../rtt-runtime-paths-evidence-2026-11-29/after-summary.json) · [제품 경로에서 추가·제외한 함수 ID](../../rtt-runtime-paths-evidence-2026-11-29/command-delta.json) · [RTT 경로 인수 검사](../../rtt-runtime-paths-evidence-2026-11-29/after-accept.json) |
| 독립 예제, 이전 파일 호환성, 성능 원자료 | [독립 예제 검사](../../rtt-runtime-paths-evidence-2026-11-29/probe-after-checks.json) · [packed 호환성](../../rtt-runtime-paths-evidence-2026-11-29/packed-compat.json) · [측정 반복값](../../rtt-runtime-paths-evidence-2026-11-29/timing.json) · [파일별 SHA-256](../../rtt-runtime-paths-evidence-2026-11-29/sha256.json) |
