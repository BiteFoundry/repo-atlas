# RTT 잔여 결함 원인 분석

[후속 인과 검증](RCA-rtt-causal-verification-2026-11-30.md)에는 같은 RTT 커밋에서 누락된 정보를 복구한 결과, 실제 실행에서 관측한 드라이버 호출, 실제 CMake 생성기 비교를 기록했다.

가장 먼저 고칠 문제는 **실제로 실패하는 테스트를 변경 영향 분석이 한 개도 선택하지 않는 경우**다. 고정 RTT의 빈 진입점 테스트 10개는 원본에서 모두 통과했다. 별도 복제본에서 직렬화 속성, 상수, 테스트 지원 코드, 포맷터를 바꾼 여섯 건은 각각 테스트 실패를 일으켰지만 CLI는 여섯 번 모두 865개 중 0개를 선택했다. 일반 함수 본문을 바꾼 대조군에서는 431개를 선택했다.

기준은 repo-atlas `c53cc4b`, RTT `bb079a633703e45bee5aeedd0efa9ae8db3bf300`, Windows x86-64 기본 Cargo feature다. StackBite에서 Gemini 4 Neon High 대화형 agy 세션 세 개가 호출 해석, 테스트 진입점, Windows C++를 병렬 조사했다. 아래 RTT 실험은 분리된 로컬 복제본에서 수행했다. [직전 검증 보고서](RESULT-rtt-runtime-and-test-paths.md)

## 1. 변경 파일은 보이지만 실패할 테스트를 선택하지 못한다

각 행은 바로 앞 커밋과 비교했다. `repo-atlas build --commits`와 `--append`를 사용해 커밋별 색인을 새로 만들고 `repo-atlas diff --format json`을 실행했다. 네 행 모두 변경 파일 1개를 기록했고, 함수 변경은 0개였다.

| RTT에 넣은 변경 | 실제로 실패한 테스트와 관측값 | CLI 선택 |
|---|---|---:|
| `TranscriptLine.sentence`에 Serde 필드 이름 `sentence_v2` 지정 | 기존 JSON 호환 테스트가 필수 필드 `sentence_v2` 누락으로 실패 | 0 / 865 |
| 테스트 지원 crate의 `parse_jsonl` 오류 줄 번호를 한 줄 더 올림 | 오류 줄 번호 테스트의 기대값 2, 실제값 3 | 0 / 865 |
| `DEFAULT_REVEAL_STRATEGY`를 `Offscreen`에서 `Restore`로 변경 | 자막창 기본 동작 테스트의 기대값 `Offscreen`, 실제값 `Restore` | 0 / 865 |
| 통합 테스트 전용 마크다운 파서가 빈 제목을 반환하도록 변경 | 제목 추출 테스트의 기대값 `Probe 1600`, 실제값은 빈 문자열 | 0 / 865 |

대조군에서는 `Config::default` 함수 본문 한 곳만 바꿨다. 이 변경을 함수 ID 하나로 인식하고 관련 설정 테스트를 포함한 431개를 선택했다. 원본 RTT의 제품 코드와 테스트 파일은 그대로 보존했다. [실험 커밋과 입력](../../rtt-residual-rca-evidence-2026-11-30/rtt-probes) · [히스토리 atlas](../../rtt-residual-rca-evidence-2026-11-30/parent-final-history.json) · [Serde 변경의 CLI 결과](../../rtt-residual-rca-evidence-2026-11-30/parent-schema-diff.json) · [대조군](../../rtt-residual-rca-evidence-2026-11-30/parent-control-diff.json)

**원인은 변경 검출과 테스트 표현 두 곳에 있다.** 현재 히스토리는 추출된 함수와 연결을 중심으로 변경분을 만들고, 테스트는 제품 함수 ID 목록을 진입점으로 저장한다. 구조체 필드의 직렬화 속성과 상수값은 그 자체로 비교할 함수 ID가 없다. 테스트 전용 함수는 제품 그래프에서 제외되고, 그 함수를 지나 도달한 제품 함수만 테스트 진입점에 남는다. 테스트 전용 함수의 본문만 바뀌면 경유했다는 정보가 영향 선택까지 전달되지 않는다. [히스토리 변경분](../crates/atlas-extract/src/history.rs) · [테스트 진입점 수집](../crates/atlas-extract/src/lib.rs) · [변경 테스트 선택](../crates/atlas-engine/src/diff.rs)

| 빈 진입점 10개의 성격 | 건수 | 해당 테스트 |
|---|---:|---|
| 제품 상수·타입·생성된 Serde/Default 계약 검사 | 5 | 자막 기본 표시 전략, `LogEntry`와 `TranscriptLine`의 이전 JSON 호환, kebab-case·태그 직렬화, 세션 기본값 |
| Serde 계약과 직접 작성한 제품 포맷터를 함께 검사 | 1 | `nt1_session_notes_settings_contract_roundtrip`은 노트 설정 직렬화를 검사하고, 이어지는 일곱 개의 `format!` 표현으로 `SettingsCommand::fmt`를 호출한다. 이 함수가 진입점에서 누락됐다. |
| 통합 테스트 전용 헬퍼 또는 dev 전용 crate 동작 | 3 | 노트 제목 파서, JSONL 오류 줄 번호, 여러 스레드에서 쓰는 `RecordingUiSink` |
| 컴파일 시 trait 객체 호환성 검사 | 1 | `traits_are_object_safe`의 로컬 함수 인자 선언. 검증의 핵심은 타입 검사 단계에 있다. |

리포트의 `testsConstOnly=7`은 위 10개 중 제품의 비함수 심볼을 참조하는 테스트 수다. 표의 처음 두 그룹 6개와 `UiUpdate`를 참조하는 `RecordingUiSink` 테스트 1개가 해당한다. 이 지표만으로 테스트가 실제로 함수를 호출하는지 판정할 수 없다. [10개 테스트의 실제 실행 로그](../../rtt-residual-rca-evidence-2026-11-30/parent-ten-tests.log) · [테스트별 위치·SCIP 분류](../../rtt-residual-rca-evidence-2026-11-30/tests.csv)

**변경 함수를 정확히 찾아도 실패하는 테스트가 빠진다.** 제품의 `<SettingsCommand as Debug>::fmt`에서 마스킹 표시 문자열만 바꾸자 `k2_settings_command_debug_never_prints_secret`이 실패했다. 이 테스트에는 이미 `SecretText::new`라는 진입점이 있다. 같은 포맷터의 다른 분기에서 `CheckReviews` 출력 철자만 바꾸자 진입점이 빈 `nt1_session_notes_settings_contract_roundtrip`도 실패했다. 두 커밋 모두 히스토리가 변경 함수 하나를 정확히 식별했지만 두 번 모두 테스트를 0개 선택했다. 공통 원인은 테스트의 `format!`에서 직접 작성한 `Debug::fmt` 구현으로 이어지는 호출이 기록되지 않는다는 것이다. 빈 진입점 수만으로는 이 누락을 감지할 수 없다. [첫 번째 변경과 테스트 선택](../../rtt-residual-rca-evidence-2026-11-30/parent-format-diff.json) · [두 번째 변경과 테스트 선택](../../rtt-residual-rca-evidence-2026-11-30/parent-format2-diff.json) · [포맷터 계약 실패 로그](../../rtt-residual-rca-evidence-2026-11-30/parent-format2-after.log)

같은 노트 설정 타입에는 필드 전용 `#[serde(default = "default_notes_review")]`도 있다. 현재 추출기의 기본값 분석은 컨테이너에 붙은 속성을 처리한다. 이 테스트의 JSON은 해당 필드를 포함해 런타임에 기본값 함수를 사용하지 않는다. 이 경로는 위 여섯 건의 실측 실패에서 제외했다. [Serde 기본값 분석 범위](../crates/atlas-extract/src/serde_default.rs)

## 2. 미해결 호출 251건의 실제 구성

| SCIP 및 원문 대조 결과 | 건수 | 해석 |
|---|---:|---|
| 생성된 메서드이며 필드 분석 완료 | 168 | `clone` 129, `default` 33, `cmp` 5, `hash` 1. 별도로 연결한 작업공간 함수는 0개다. |
| 생성된 메서드이며 래퍼 타입에서 분석 중단 | 82 | `clone` 43, `default` 39. 추가 조사 없이 실제 누락 엣지 수로 환산할 수 없다. |
| 활성 Windows 색인에 심볼 없음 | 1 | RTT `explorer.rs:626`의 `PathBuf::from("/")`. `#[cfg(not(windows))]` 분기다. |

`count_calls`는 원래 SCIP에 본문 정의가 있는지로 `unresolvedCalls`를 계산한다. 이후의 `derivedCalls` 필드 분석은 독립적으로 집계한다. 같은 호출이 두 표에 들어가는 이유다. 마지막 1건은 문법 트리에서 비활성 분기도 방문하지만 해당 플랫폼의 색인에는 심볼이 없어 발생했다. [호출 집계](../crates/atlas-extract/src/lib.rs) · [derive 필드 해석](../crates/atlas-extract/src/derive_call.rs)

래퍼에서 멈춘 82곳의 수신 타입 35개를 필드와 trait 구현까지 추적했다. 51곳은 내부 RTT 값까지 연산이 전달되지 않는다. 나머지 31곳은 전달될 수 있지만, 이 RTT 버전에서 그 경로로 호출되는 직접 작성한 제품 메서드는 발견되지 않았다. 따라서 이 251곳에서 확인한 수동 구현으로의 누락은 0개다. 1절의 실제 `Debug::fmt` 누락은 이 지표의 집계 대상 밖에서 발견됐다. [251곳의 위치·타입·판정](../../rtt-residual-rca-evidence-2026-11-30/calls.csv)

동일 CLI를 작은 Rust 예제로도 검증했다. 비어 있지 않은 `Option<Inner>`의 복제는 직접 작성한 `Inner::clone`을 1회, `Box<Inner>`의 기본값은 `Inner::default`를 1회 실행했다. 반대로 `Arc<Inner>` 복제와 `Option<Inner>`·`Vec<Inner>` 기본값은 내부 구현을 호출하지 않았다. 추출기는 네 호출을 모두 `wrapper_type`으로 기록하고 내부 구현으로 연결한 엣지를 0개 출력했다. 앞의 두 건은 실제 누락이고, 뒤의 두 건은 잘못된 엣지를 추가하지 않아야 하는 대조군이다. 이 실험은 추출기 일반의 결함과 RTT에서의 발생 수를 구별하기 위한 것이다. [재현 소스](../../rtt-residual-rca-evidence-2026-11-30/wrapper-probe/src/main.rs) · [실행 결과](../../rtt-residual-rca-evidence-2026-11-30/parent-wrapper-runtime.log) · [추출 결과](../../rtt-residual-rca-evidence-2026-11-30/parent-wrapper-report.json)

## 3. 테스트를 과도하게 선택하는 두 경로

- **바이너리 인자.** 자막 루프 변경으로 선택된 33개 중에 `b2_version_flag_prints_version_and_exits_zero_without_tty`가 있다. 테스트는 `--version`으로만 실행하고 `main`은 버전을 출력한 뒤 TUI 구동 전에 반환한다. 자식 프로세스 실행을 하나의 바이너리 진입점으로 표현하는 단계에서 인자 조건이 사라진다. [자막 루프 변경 결과](../../rtt-runtime-paths-evidence-2026-11-29/after-diff-caption-loop.json)
- **드라이버 주입 타입.** `InlineSpawner::spawn`과 `ManualSpawner::spawn`을 각각 단독 변경해 선택한 104개는 이름까지 같은 집합이다. RTT `brief_tests.rs:216`의 테스트는 `ManualSpawner`, 332행의 테스트는 `InlineSpawner`를 전달한다. 제품 명령 경로는 두 구현을 제외하지만 테스트의 `entry`는 함수 ID만 보존하므로 어떤 수신자를 전달했는지까지 복원하지 못한다. 인자와 수신자 관련 과다 선택은 실패할 테스트를 건너뛰는 문제와 별도로 측정해야 한다. [테스트 스키마](../crates/atlas-model/src/schema.rs) · [Inline 변경](../../rtt-runtime-paths-evidence-2026-11-29/after-diff-inline.json) · [Manual 변경](../../rtt-runtime-paths-evidence-2026-11-29/after-diff-manual-spawn.json)

로깅도 실행 조건을 가진다. RTT의 `rtt-runtime/src/logging.rs:176`은 로거 등록이 성공한 경우에만 최대 로그 레벨을 설정한다. 추출기는 같은 프로그램에서 로그를 남길 수 있는 위치와 등록된 구현을 추론 엣지로 연결한다. 특정 실행에서 해당 레벨의 로그가 기록됐는지는 이 그래프만으로 결정할 수 없다. [로거 연결 구현](../crates/atlas-extract/src/callback.rs)

## 4. C++에서 파일과 호출을 잘못 기록하는 두 원인

`atlas-cpp` 단위 테스트 22개를 실행하면 Windows에서 20개 통과·2개 실패, WSL Linux에서 22개 통과다. 두 실패는 서로 다른 제품 동작에 대응한다. [Windows 테스트 로그](../../rtt-residual-rca-evidence-2026-11-30/cpp-win-test.log) · [Linux 테스트 로그](../../rtt-residual-rca-evidence-2026-11-30/cpp-linux-test.log)

| 원인 | 공개 CLI에서 확인한 영향 | 대조 결과 |
|---|---|---|
| Windows에서는 컴파일러가 `/usr/bin/c++`여도 Windows 인용 규칙을 적용한다. 응답 파일 문법을 고를 때도 같은 호스트 분기를 사용한다. | POSIX 작은따옴표, 역슬래시로 이스케이프한 공백, GNU 응답 파일의 세 입력에서 헤더 검색 경로가 깨졌다. 세 번 모두 `main`만 남고 헤더의 `helper`와 호출 엣지가 사라졌다. `build`와 `validate`는 모두 종료 코드 0이었고 추출 보고서에는 오류가 있는 번역 단위 1개가 기록됐다. | 같은 POSIX 예제는 WSL에서 함수 두 개를 모두 추출했다. Windows도 MSVC 및 Windows 인용 규칙 대조군에서 함수 2개와 엣지 1개를 추출했다. |
| `Scope::relative`는 운영체제의 `strip_prefix`가 성공하면 `..`를 정리하기 전에 반환한다. `paths::within`에도 같은 형태의 접두사 검사가 있다. | 아직 생성되지 않은 파일을 포함한 입력에서는 Windows와 WSL 모두 4개 번역 단위를 처리 대상으로 잡고 0개를 제외했다. 제외 폴더 및 저장소 밖에 해당하는 파일까지 파싱 실패 목록에 실렸으며 내부 파일 경로에도 `../`가 남았다. | Windows에서 파일이 이미 존재하는 대조군은 파일시스템 정규화가 먼저 적용돼 2개를 정상 제외했다. CMake에서 미생성 파일이 최종 그래프에서 빠지는지까지는 이 실험에서 검증하지 않았다. |

명령 문법 문제는 Windows 호스트를 기본값으로 삼는 구현 주석과 GNU 판정을 기대하는 기존 테스트가 충돌한 사례다. 수정 시 지원할 교차 플랫폼 입력을 명시하고, 실제 누락된 함수·엣지의 복구까지 검증해야 한다. 경로 문제는 호스트에 맞는 문자열 접두사가 먼저 일치할 때 발생해 Linux 고유 형식의 경로에서도 재현된다. [문법 선택](../crates/atlas-cpp/src/compdb.rs) · [상대 경로 계산](../crates/atlas-cpp/src/parse.rs) · [경로 포함 판정](../crates/atlas-cpp/src/paths.rs) · [Windows CLI 측정](../../rtt-residual-rca-evidence-2026-11-30/cpp-cli-probe-results.json) · [Linux CLI 측정](../../rtt-residual-rca-evidence-2026-11-30/cpp-cli-probe-linux.txt)

## 5. 전체 Git SHA로 변경 범위를 조회할 수 없다

같은 히스토리에서 유일한 7자리 커밋 SHA로 `diff`가 성공하지만, 그 커밋의 전체 40자리 SHA를 전달하면 종료 코드 2와 함께 데이터에 없다는 오류가 발생한다. 히스토리 생성 시 Git의 축약값 `%h`만 저장하고, 조회 시 저장한 문자열이 입력으로 시작하는지 검사한다. CI가 전체 SHA를 넘길 때 영향을 받는다. 전체 해시를 보존하고, 구버전 자료에 대해서는 확인할 수 있는 접두사 길이와 모호성을 처리해야 한다. [커밋 저장](../crates/atlas-extract/src/git.rs) · [CLI 조회](../crates/atlas-cli/src/diff.rs) · [재현 로그](../../rtt-residual-rca-evidence-2026-11-30/parent-sha40.log)

## 검증 기준과 조사 자료

1. 우선 여섯 RTT 변경 각각에서 Cargo로 확인한 실패 테스트가 CLI 선택 목록에도 들어가는지 확인한다. 포맷터 두 건은 변경 함수가 이미 검출되므로 테스트에서 그 함수로의 연결을 직접 검사할 수 있다. [일곱 실험 커밋을 포함한 히스토리](../../rtt-residual-rca-evidence-2026-11-30/parent-all-history.json)
2. 래퍼 분석은 내부 구현을 호출하는 두 Rust 예제의 엣지를 복구하고, 호출하지 않는 두 대조군의 엣지 수가 0인지 함께 검사한다. 호출 경고 수 감소와 실제 엣지 복구를 따로 측정한다.
3. C++는 두 OS에서 같은 POSIX 입력의 함수·엣지를 비교하고, 존재 여부가 다른 경로의 제외 건수를 검증한다. 테스트 과다 선택은 `--version`과 두 spawner의 이름별 선택 결과로 추적한다.

세 에이전트의 상세 조사에는 개별 호출 위치, 소스 근거, 대조 입력이 있다. [호출 251곳 조사](../../rtt-residual-rca-evidence-2026-11-30/calls-done.md) · [빈 진입점 10개 조사](../../rtt-residual-rca-evidence-2026-11-30/tests-done.md) · [C++ 두 실패 조사](../../rtt-residual-rca-evidence-2026-11-30/cpp-done.md)
