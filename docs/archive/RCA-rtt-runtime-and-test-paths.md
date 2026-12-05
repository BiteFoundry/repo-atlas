# RTT 실행 경로와 테스트 영향 분석의 잔여 결함 RCA

분석 기준은 Windows의 repo-atlas `6eac97d`와 RTT `bb079a633703e45bee5aeedd0efa9ae8db3bf300`이다. 같은 RTT 커밋의 `rtt.scip`, `release-atlas.json`, `release-report.json`을 대조했다. 완성된 그래프에는 제품 함수 2,418개와 연결 4,645개가 있다. 아래 도달 수는 세 명령 루트에서 모든 종류의 연결을 따라 중복을 제거한 값이다.

## 1. 서로 다른 채널에 같은 수신자를 붙인다

제품 경로는 `spawn_pipeline_with_prices`에서 채널을 하나 만들고 송신 측을 `PipelineHandle`에 보관한다. 테스트용 `PipelineDriver::new_with_prices`는 별도의 채널을 만들어 자기 수신 측을 `drain_inbox`에서 읽는다. [제품 채널](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-pipeline/src/runtime.rs#L608-L615) · [제품 핸들](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-pipeline/src/runtime.rs#L673-L683) · [드라이버 채널](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-pipeline/src/runtime.rs#L735-L742)

`receivers_by_type`은 메시지 타입으로 수신 함수들을 묶고, `channel_edges`는 같은 키의 수신 함수 모두에 추론 연결을 만든다. 타입이 정확히 `PipelineInput`이라고 확인돼도 어느 채널 생성 호출에서 왔는지는 저장하지 않는다. 그 결과 `caption_sink`, `ui_command_sink`, `send_caption`, `send_command`, `stop`에서 드라이버의 `drain_inbox`로 불가능한 연결 5개가 생긴다. [adapters.rs의 receivers_by_type, channel_edges](../crates/atlas-extract/src/adapters.rs)

**영향 검산.** 그래프 복사본에서 해당 5개만 무시하면 도달 수는 2,102개로 유지된다. 공용 함수 `dispatch_action`과 `dispatch_notes_action`에서도 드라이버로 들어가기 때문이다. 진단 목적으로 드라이버로 들어오는 `chan` 7개를 모두 무시하면 2,100개가 남고 `drain_inbox`와 `process_one`만 사라진다. 공용 함수의 두 연결은 드라이버를 실제로 사용한 문맥에서 가능하므로 전역 삭제하면 정상 경로도 잃는다.

**수정과 회귀 기준.** 채널 생성 지점에서 송수신 핸들에 같은 식별자를 부여하고 복제, 필드 보관, 함수 인자 전달을 따라 보존한다. 서로 다른 생성 지점이 확인된 연결은 제외한다. 동일 타입 채널 두 개와 공용 송신 함수를 두고, 각 호출 문맥에서 자기 수신자만 보이는지 검사한다. 출처가 확인되지 않은 핸들은 별도 추론 후보로 유지한다.

## 2. 제품 호출과 테스트 드라이버 호출의 trait 구현 후보가 합쳐진다

제품은 `ThreadSpawner::new()`로 만든 값을 `Arc<dyn WorkerSpawner>`로 변환해 `dispatch_action`에 전달한다. 드라이버도 같은 함수에 자신이 주입받은 구현을 전달한다. 번역 작업의 `spawn` 위치에 대해 그래프는 `ThreadSpawner`, `InlineSpawner`, `ManualSpawner` 세 구현 모두로 `dyn / inferred` 연결을 기록한다. 제품 경로에서 두 후보가 과잉이다. [제품 호출](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-pipeline/src/runtime.rs#L608-L663) · [드라이버 호출](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-pipeline/src/runtime.rs#L825-L850)

`generic.rs`의 수신자 타입 판정에서 `Ty::Dyn`처럼 구체 타입을 한정할 수 없는 경우 `Sel::All`을 반환한다. `reference_sites`에서 구현의 Cargo 링크 가능성과 cfg 조건을 검사해도 같은 제품 crate에 컴파일된 세 구현은 구별되지 않는다. 공용 함수의 연결을 한 집합으로 저장하기 때문에 생성 시점에 확인한 타입을 실제 호출 경로까지 전달해야 후보를 분리할 수 있다. [generic.rs의 수신자 판정](../crates/atlas-extract/src/generic.rs) · [lib.rs의 narrowed_impls와 reference_sites](../crates/atlas-extract/src/lib.rs)

또한 `dispatch_action`에서 trait의 기본 메서드 `spawn_compose`와 `spawn_io`로 가는 일반 `call`도 남는다. 제품의 `ThreadSpawner`는 두 메서드를 모두 재정의한다. 위 채널 경로를 분리한 복사본에서, 제품 호출 문맥에 들어올 수 없는 구현 및 기본 메서드 연결까지 무시하자 명령 도달 수가 2,100개에서 2,094개로 줄었다. 빠진 6개는 `InlineSpawner` 메서드 1개, `ManualSpawner` 메서드 3개, trait 기본 메서드 2개다. 이는 두 원인의 영향을 분리한 모의 계산이다.

**수정과 회귀 기준.** 알려진 생성자에서 trait 객체 변환과 인자 전달까지 구현 후보를 보존한다. 같은 공용 함수에 제품·테스트 구현을 각각 전달해 루트별 결과가 갈리는지, 재정의 여부에 따라 기본 메서드가 올바르게 선택되는지, 외부에서 임의 구현을 주입하는 경우에는 후보가 보존되는지 확인한다.

## 3. 자막 감독 스레드가 일반 호출로 표시된다

`start_gated_inner`는 `spawn_guarded`에 클로저를 넘긴다. 래퍼 내부의 `thread::Builder::spawn`이 새 OS 스레드를 만들고, 그 안에서 `catch_unwind(AssertUnwindSafe(task))`가 전달받은 작업을 실행한다. 그래프에 있는 `start_gated_inner → run_caption_gate_loop`의 종류는 `call`이다. [자막 작업 전달](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-runtime/src/assembly.rs#L302-L312) · [작업 실행](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-runtime/src/panic_guard.rs#L58-L74)

`spawn_call`은 인식한 스레드 생성 API의 인자 소스 범위를 해당 파일에 기록한다. `reference_sites`는 함수 참조의 위치가 그 범위 안에 있을 때 `Spawn`, 바깥이면 `Call`을 부여한다. 스레드 생성 API와 자막 함수 참조는 서로 다른 파일에 있어 이 판정으로는 연결되지 않는다. [adapters.rs의 spawn_call](../crates/atlas-extract/src/adapters.rs) · [lib.rs의 reference_sites](../crates/atlas-extract/src/lib.rs)

**수정과 회귀 기준.** 래퍼의 어느 작업 인자가 새 스레드 안에서 실행되는지 추적한 뒤 호출부의 해당 클로저 본문에 적용한다. 직접 spawn, 한 단계 래퍼, 같은 스레드에서 즉시 실행하는 래퍼를 비교한다. 스레드 이름이나 인자를 호출 전에 계산할 때 실행되는 함수는 일반 호출로 유지한다.

## 4. 전역 파일 로거 등록과 나중의 로그 발행이 이어지지 않는다

`main`은 로거를 설치하고 시작 메시지를 기록한다. 등록이 성공하고 해당 로그 레벨이 활성화되면 `RttLogger::log`가 `RotatingFileWriter::write_line`을 호출한다. 명령 루트에서 로거 설치 함수는 도달하지만 기록 함수 두 개는 도달하지 않는다. 로그 백엔드 본문 안의 호출 연결은 존재한다. [등록과 발행](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-tui/src/main.rs#L79-L89) · [RTT 로그 백엔드](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-runtime/src/logging.rs#L153-L178)

원본 SCIP에서 시작 로그 위치는 외부 `log::info!` 매크로 참조이고, 등록 위치에는 외부 `set_boxed_logger`와 `Box::new`가 기록돼 있다. `callback::edges`는 현재 호출의 수신자나 인자로 식별되는 구현을 대상으로 한다. 전역 등록을 저장해 다른 위치의 매크로 발행과 결합하는 처리는 없다. 리포트에는 `log::Log` 메서드 3개가 라이브러리 콜백으로 집계된다. 이 분류만으로는 제품 명령에서 로그 파일까지의 경로를 복원할 수 없다. [외부 콜백 판정](../crates/atlas-extract/src/callback.rs)

등록 표현식 자체도 현행 일반 콜백 규칙에 걸리지 않는다. 원본 SCIP에서 `Log#`와 `set_boxed_logger().`는 `log` crate의 루트 심볼이라 모듈 구분자 `/`가 없다. `callback.rs` 147행과 181행에서 이 구분자로 모듈을 찾고, 65행의 `value_type`도 `Box::new(logger)` 안의 타입을 복원하지 않는다. 이 제약을 풀어도 등록과 이후 발행을 구별하는 처리가 별도로 필요하다.

**수정과 회귀 기준.** 식별할 수 있는 로거 등록과 발행을 연결하고, 등록 성공 및 레벨에 의존하는 추론임을 표시한다. 등록만 한 경우, 로그를 발행하는 경우, 별도 테스트 로거가 있는 경우를 따로 검증한다. 일반 발행으로 `flush`까지 호출된다고 가정하지 않는다.

## 5. 자식 프로세스로 실행되는 테스트의 제품 진입점이 사라진다

RTT 실행 파일을 호출하는 통합 테스트 9개 모두에서 진입점 집합을 출발해도 `rtt_tui::main`과 `parse_cli_args`에 도달할 수 없다. 4개는 진입점이 비어 있고 5개는 부모 테스트 프로세스가 직접 사용하는 제품 함수만 일부 잡힌다. 예를 들어 도움말 테스트는 기대 문자열을 생성하는 `help_text`만 기록된다. [버전과 도움말 테스트](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-tui/tests/integration_tests.rs#L1455-L1484)

`test_bin_exes`는 `CARGO_BIN_EXE_` 문자열로 바이너리 이름 집합을 만든다. 소비처 `bin_commands`는 이를 선택적 feature가 필요한 바이너리의 명령 그룹 분류에 쓴다. 어느 테스트가 실제로 해당 파일을 실행하는지는 이 집합에서 사라진다. `build_tests`는 기존 함수 연결을 따라 테스트 헬퍼를 통과해 처음 만난 제품 함수를 진입점으로 채운다. 원본 SCIP의 버전 테스트에는 `env!`, `Command::new`, `arg`, `output` 참조만으로 자식의 `main`을 식별할 직접 호출이 없다. [진입점 생성과 바이너리 분류](../crates/atlas-extract/src/lib.rs)

**수정과 회귀 기준.** 테스트 또는 헬퍼에서 Cargo 바이너리 경로가 실제 프로세스 실행까지 전달될 때 해당 패키지의 binary target과 진입점을 연결한다. 경로 문자열만 읽거나 `Command`만 구성한 경우는 제외한다. `--version` 같은 고정 인자도 제품 진입점에 도달하지만, 이를 근거로 대화형 UI의 모든 분기를 실행했다고 표시하면 안 된다.

## 6. Serde의 구조체 기본값 호출이 테스트 진입점에서 빠진다

설정 테스트가 일부 필드만 담긴 JSON을 `Config`로 역직렬화하면 구조체의 `#[serde(default)]`에 의해 수동 `Config::default`의 값이 사용된다. 테스트는 이 구현에서 제공하는 번역 모델 이름을 단언한다. `Config::default` 노드는 다른 제품 경로를 통해 이미 도달 가능하지만, 이 테스트의 `entry`는 비어 있다. [구조체와 기본값](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-core/src/config.rs#L25-L28) · [수동 구현](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-core/src/config.rs#L87-L103) · [단언](https://github.com/Shinick-Han/rtt/blob/bb079a6/crates/rtt-core/src/config.rs#L289-L294)

원본 SCIP에서 테스트 본문은 `serde_json::from_str`, `Config` 타입과 필드를 참조한다. 수동 `default`에 대한 직접 참조는 없다. `serde_fns`와 `serde_called`는 속성 문자열로 명명된 함수를 찾지만, 경로 문자열이 없는 구조체 수준의 `default`와 역직렬화 목적 타입을 호출 지점에서 결합하지 않는다. 기존 표준 trait derive 처리도 이 역직렬화 경로를 만들지 않는다. [Serde 속성 파싱](../crates/atlas-extract/src/syntax.rs) · [Serde 함수 식별](../crates/atlas-extract/src/lib.rs) · [derive 처리 범위](../crates/atlas-extract/src/derive_call.rs)

**수정과 회귀 기준.** 역직렬화 목적 타입을 확정할 수 있고 해당 구조체가 기본값을 요청하면 그 타입의 기본값 구현으로 추론 연결을 만든다. 결과 타입이 주석으로 주어진 RTT 형태를 포함한다. 속성이 없는 타입, 필드 수준 기본값, 별도의 기본값 함수를 지정한 타입에는 각각의 Serde 동작을 적용한다.

## 검증 범위

기존 그래프를 복사하고 제품 함수 한 개의 본문과 해시만 바꾼 합성 커밋을 세 번 따로 구성했다. RTT 소스나 그래프 연결은 바꾸지 않았다. 각 복사본에 release CLI의 `repo-atlas diff --format json`을 실행해 실제 선택 결과를 비교했다. 세 경우 모두 판정은 `select`였다.

| 변경한 함수 | 선택 / 전체 테스트 | 재현된 누락 |
|---|---:|---|
| `rtt_tui::main` | 0 / 865 | 자식 프로세스를 띄우는 9개 전부 `skipped` |
| `rtt_tui::cli::parse_cli_args` | 6 / 865 | 같은 9개 전부 `skipped` |
| `<Config as Default>::default` | 423 / 865 | 부분 JSON의 기본값을 단언하는 테스트가 `skipped` |

- StackBite의 대화형 agy 세션 세 개가 경로 추론, 스레드·로거, 테스트 진입점을 병렬 분석했다. 모델은 Gemini 4 Neon High, effort는 high였다.
- CLI 자식 프로세스를 띄우는 테스트 9개 전부와 Serde 설정 테스트 1개를 해당 RTT 커밋에서 다시 실행해 10개 모두 통과했다. CLI 테스트는 non-TTY, 테마, 모드·파일 오류, 버전, 도움말, 언어 인자, 키 설정, 메모·핀 키, 발화 키를 검사한다.
- `select_tests`는 기존 테스트의 진입점에서 변경 함수나 연관 데이터 그룹에 도달하는지를 사용한다. 빈 진입점이면 이 두 사유로 선택할 수 없다. 신규 테스트 선택과 전체 실행 정책은 별도다. [diff.rs의 select_tests](../crates/atlas-engine/src/diff.rs)
- 위 수치는 고정한 Windows 산출물에서 관측한 값이다. 채널과 trait 호출의 문맥별 결과는 RTT 소스의 생성·전달 경로로 판정했다. 전체 제품의 모든 실행을 추적한 정확도 측정값은 산출하지 않았다.
