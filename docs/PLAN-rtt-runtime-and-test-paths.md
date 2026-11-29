# RTT 실행 경로와 테스트 영향 분석 개선 계획

**첫 목표는 RTT 바이너리를 실행하는 테스트 9개가 `main`과 CLI 파서 변경에서 모두 선택되도록 하는 것이다.** 이어서 설정 기본값 테스트를 복구하고, 제품의 채널·trait 호출 경로를 테스트 드라이버와 구분하며, 자막 스레드와 파일 로거의 실행 경계를 바로잡는다.

기준은 Windows 기본 Cargo feature, repo-atlas `6eac97d`, RTT `bb079a6`이다. RCA에서 확인한 제품 함수는 2,418개, 연결은 4,645개, 테스트는 865개다. 아래 통과 조건은 이 입력에서 실행할 검증 항목이다. [잔여 결함 RCA](RCA-rtt-runtime-and-test-paths.md) · [이전 수정의 검증 결과](RESULT-rust-rtt-defects.md)

## 실행 순서와 병렬 분담

| 순서 | 담당 | 작업 | 통합할 결과물 |
|---|---|---|---|
| 0 | 통합 담당 | 고정 RTT·SCIP와 기준 CLI로 여섯 증상을 재현한다. | 동일 입력, 테스트 이름, 함수 ID, 연결 종류, 비교 명령을 기록한 기준 결과 |
| 1A | 테스트 영향 분석 담당 | 자식 프로세스 실행과 Serde 기본값을 별도 변경으로 구현한다. CLI 테스트를 먼저 통합한다. | 테스트별 진입점과 실제 `diff` 선택 결과 |
| 1B | 경로 분석 담당 | 같은 공용 함수를 제품과 드라이버에서 호출하는 최소 사례를 만든다. 채널 출처와 trait 수신자 타입을 단계별로 연결한다. | 두 호출 문맥을 구분한 경로와 기존 atlas 호환 검사 |
| 1C | 런타임 담당 | 자막 스레드 래퍼와 로거 콜백을 별도 변경으로 구현한다. | 스레드 경계 및 로그 발행 위치에서 시작하는 그래프 경로 |
| 2 | 통합 담당 | 세 작업을 병합하고 처음과 같은 입력으로 atlas를 다시 생성한다. | 여섯 항목의 전후 비교, 회귀·호환성·성능 결과 |

0단계 이후 1A·1B·1C는 병렬 진행할 수 있다. 세 담당 모두 수정할 가능성이 있는 `lib.rs`에서는 각자 fixture와 추출 로직을 먼저 완성하고, 참조 수집 및 결과 조립부 변경을 작은 단위로 순차 병합한다. 1B의 호출 문맥 표현은 채널과 trait 담당이 공유한다.

## 1A. 변경 시 빠지는 테스트 복구

| 결함 | 구현할 동작 | 통과 조건 |
|---|---|---|
| RCA 5 · CLI 자식 프로세스 | `test_bin_exes`의 Cargo 대상 식별과 `build_tests`의 테스트 헬퍼 순회를 재사용한다. `env!("CARGO_BIN_EXE_…")`가 지역 변수·헬퍼를 거쳐 `Command`의 `output`, `status`, `spawn`에 전달되면 해당 패키지의 바이너리 진입점을 그 테스트에 추가한다. 부모 테스트가 직접 호출한 함수도 유지한다. | RTT 테스트 9개 모두 `main`과 `parse_cli_args`에 도달하고, 각각을 단독 변경한 두 비교에서 9개 모두 선택된다. 도움말 테스트는 기존 `help_text` 진입점도 유지한다. 환경변수만 읽거나 실행 없이 `Command`만 구성하는 fixture, 다른 패키지의 동명 바이너리에는 연결이 생기지 않는다. |
| RCA 6 · Serde 기본값 | `serde_fns`와 `serde_called`를 확장해 경로 문자열이 없는 구조체 수준 `#[serde(default)]`를 식별한다. `serde_json::from_str`의 결과 타입을 타입 주석 또는 명시적 타입 인자로 확인한 후 해당 타입의 기본값 구현으로 추론 연결을 만든다. | `Config::default`만 변경해도 `config::tests::config_deserializes_empty_and_unknown_keys`가 선택된다. 속성이 없는 타입, 필드 수준 기본값, 별도 기본값 함수, 목적 타입이 불명확한 경우를 각각 검사해 엉뚱한 구조체의 `default`로 연결되는 것을 막는다. |

테스트 선택은 변경의 영향을 **받을 가능성**을 판정한다. 예컨대 `--version` 테스트에서 바이너리 진입점을 찾더라도 대화형 UI 분기 전체를 실행한 것으로 표시하지 않는다. 수정 후에는 새로 선택되는 테스트 수와 이유도 기록해 진입점 확장으로 인한 과다 선택을 확인한다. [진입점 수집](../crates/atlas-extract/src/lib.rs) · [Serde fixture](../crates/atlas-extract/tests/serde.rs) · [변경 테스트 선택](../crates/atlas-engine/src/diff.rs)

## 1B. 공용 함수에서 제품 경로와 드라이버 경로 구분

1. **호출 문맥부터 검증한다.** 제품과 드라이버가 서로 다른 채널과 구현을 같은 함수에 전달하는 fixture를 만든다. 같은 함수 안의 같은 호출 위치에 대해, 들어온 호출에 따라 허용되는 수신 함수·구현이 달라지는지 확인한다. 현재 함수별 연결의 합집합만 순회하면 이 검사를 통과할 수 없다. 우선 해당 호출 위치에만 출처 조건을 기록하는 방식을 검증한다. 추출 결과를 다시 읽은 엔진에서도 명령 순회와 테스트 영향 분석이 같은 조건을 적용해야 한다.
2. **RCA 1 · 채널.** 채널 생성 위치에서 송수신 핸들을 짝짓고, `clone`, 구조체 필드 저장·읽기, 함수 인자 전달을 따라 출처를 보존한다. `channel_edges`에서 메시지 타입이 같아도 생성 출처가 서로 다르면 연결을 제외한다. 출처가 불명확하면 기존 타입 기반 후보를 추론으로 유지한다. RTT에서는 `PipelineHandle`의 다섯 송신 경로에서 `PipelineDriver::drain_inbox`로 가는 오탐이 0개여야 한다. 제품에서 공용 `dispatch_action`과 `dispatch_notes_action`을 거쳐도 드라이버로 건너가지 않아야 하며, 드라이버에서 시작한 테스트는 자신의 `drain_inbox`와 `process_one`에 도달해야 한다.
3. **RCA 2 · trait 호출.** 기존 `generic::narrow`에 생성자에서 확인한 구체 타입을 전달한다. `Arc<dyn WorkerSpawner>` 변환과 공용 함수 인자 전달 후에도 제품 호출에서는 `ThreadSpawner` 구현을 선택한다. 이 구현이 재정의한 `spawn_compose`, `spawn_io`에 대해 trait 기본 본문으로 향하는 일반 호출도 함께 검사한다. 드라이버에 `InlineSpawner` 또는 `ManualSpawner`를 주입한 경우는 해당 구현과 실제 상속한 기본 메서드에 도달해야 한다. 외부에서 주입하는 미상 수신자는 가능한 후보를 보수적으로 유지한다.
4. **조회 호환성을 확인한다.** 호출 문맥을 저장하기 위해 atlas 포맷을 확장한다면 필드는 선택적으로 추가하고, 구버전 atlas의 기존 순회 결과를 검사한다. 같은 함수가 서로 다른 문맥으로 재방문되거나 재귀 호출되는 fixture로 종료성과 경로 보존을 검사한다. 문맥을 더 좁힐 수 없는 지점은 추론으로 남긴다.

RCA의 모의 계산에서 이 두 결함에 해당하는 경로만 제외하면 명령 도달 수가 2,102개에서 2,094개로 줄었다. 채널 5개만 제거하면 2,102개 그대로다. 완료 판정에는 제품에서 사라져야 할 함수 8개의 ID와 드라이버에서 보존해야 할 경로를 사용한다. 로거 등 다른 수정도 도달 수를 바꾸므로 최종 합계는 비교값으로 기록한다. [채널 추출](../crates/atlas-extract/src/adapters.rs) · [타입 후보 축소](../crates/atlas-extract/src/generic.rs) · [채널 fixture](../crates/atlas-extract/tests/chan.rs) · [trait fixture](../crates/atlas-extract/tests/generic.rs)

## 1C. 스레드와 외부 콜백 경계 복원

| 결함 | 구현할 동작 | 통과 조건 |
|---|---|---|
| RCA 3 · 자막 스레드 | `spawn_call`이 이미 인식하는 스레드 생성 API에서 시작해, 래퍼의 어느 함수 인자가 새 스레드 안에서 실행되는지 추적한다. RTT의 `catch_unwind(AssertUnwindSafe(task))`를 포함하고, 호출부에서는 해당 클로저 본문에만 경계를 적용한다. | `start_gated_inner → run_caption_gate_loop`가 `spawn`으로 조회되고 같은 실행을 일반 호출로 중복 표시하지 않는다. 직접 spawn은 유지한다. 같은 스레드에서 작업을 실행하는 래퍼, 작업을 전달만 하는 래퍼, 호출 전에 평가하는 인자에는 잘못된 `spawn`이 생기지 않는다. |
| RCA 4 · 전역 파일 로거 | `callback::edges`의 SCIP 심볼 판정에서 crate 루트 심볼을 식별하고 `Box::new(logger)` 안의 구현 타입을 확인한다. 식별된 로거 등록을 같은 제품 실행 범위의 `log` 발행과 연결한다. 등록 성공과 로그 레벨에 의존하는 경로는 추론으로 표현한다. | RTT 시작 로그 발행 위치에서 `RttLogger::log → RotatingFileWriter::write_line` 경로가 보인다. 등록만 하는 fixture에서는 기록 경로가 생기지 않고, 일반 발행에서 `flush`로 연결되지 않는다. 별도 테스트 로거, 다른 crate의 동명 함수도 제품 시작 경로에서 제외된다. |

기존 추출기의 호출 위치·클로저 범위와 외부 콜백 처리에서 시작한다. RTT 함수 이름 자체를 판별 규칙으로 쓰면 이름을 바꾼 회귀 fixture가 깨지므로, fixture에는 다른 이름을 사용한다. [스레드 추출](../crates/atlas-extract/src/adapters.rs) · [외부 콜백 추출](../crates/atlas-extract/src/callback.rs)

## 통합 검증과 인수 기준

1. **입력을 고정한다.** repo-atlas와 RTT의 커밋, Rust 도구 버전, target, feature, SCIP 해시를 기록한다. 기준·변경 CLI로 같은 RTT 체크아웃과 SCIP를 분석해 atlas와 report를 각각 보관한다. 원본 SCIP가 남아 있지 않으면 같은 조건으로 한 번 재생성해 두 CLI에 공통으로 사용하고 기준 수치 차이를 먼저 기록한다.
2. **CLI의 선택 결과를 비교한다.** 각 atlas에 `main`, `parse_cli_args`, `Config::default` 중 하나의 본문과 해시만 바꾼 합성 커밋을 각각 적용한다. `repo-atlas diff --format json`의 `tests`와 `skipped`를 이름으로 대조한다. 기준 결과는 각각 0/865, 6/865, 423/865 선택이며 타깃 테스트가 세 경우 모두 누락됐다. 수정본은 1A의 테스트 포함 조건을 충족해야 한다. 고정 RTT에서 해당 CLI 테스트 9개와 Serde 테스트 1개도 다시 실행한다.
3. **도달 경로를 검증한다.** 1B·1C의 양성·음성 경로를 제품 명령과 드라이버 테스트에서 따로 조회한다. 함수 ID, 호출 위치, 연결 종류, 추론 여부를 전후 표에 남긴다. 저장 후 다시 읽은 atlas에서 CLI·리포트·뷰어가 같은 경로를 설명하는지 확인하고 `repo-atlas validate`를 통과시킨다.
4. **기존 동작과 비용을 확인한다.** Windows에서 `cargo test --locked -p atlas-extract -p atlas-engine -p atlas-cli -p atlas-model`을 실행하고, WSL에서는 저장소의 `bash scripts/check.sh`로 전체 테스트·뷰어·golden을 검증한다. 이전 RTT 수정에서 복구한 클립보드 경로와 기본 feature에서 제외한 fake 구현을 다시 확인한다. 동일 SCIP에서 기준·변경 release 실행을 번갈아 측정해 첫 실행을 제외한 3회 중앙값, atlas 크기, 문맥을 구분한 순회 비용을 기록한다.

**완료 산출물**은 여섯 결함별 수정과 회귀 테스트, 고정 RTT의 수정 전후 atlas·report, CLI 선택 결과 세 쌍, 경로별 통과 여부와 남은 미해석 사례를 담은 결과 보고서다. 정확도 판정 범위는 위 사례와 fixture로 명시한다.
